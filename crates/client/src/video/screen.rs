use std::{
    ffi::{CStr, c_char, c_int, c_void},
    io::{Chain, Cursor, Read},
    ptr,
    sync::{Arc, Mutex},
    thread,
};

use gpui::RenderImage;
use libmpv2_sys as mpv;
use tokio::{
    runtime,
    sync::{mpsc, watch},
};

use super::{Player, check};

const SCREEN: &str = "this screen share";
const FRAME_RATE: u32 = 15;
const MAX_SIDE: u16 = 1920;
const MAX_PIXELS: u32 = 1920 * 1080;
const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;
const STREAM_URL: &CStr = c"voice-screen://vp8";

type ScreenUpdate = Result<Option<Arc<RenderImage>>, String>;
type IvfPacket = Chain<Cursor<[u8; 12]>, Cursor<Vec<u8>>>;

pub(crate) struct ScreenPlayback {
    pub(crate) frames: mpsc::Sender<Vec<u8>>,
    pub(crate) updates: watch::Receiver<ScreenUpdate>,
}

pub(crate) fn decode_screen(width: u16, height: u16) -> Result<ScreenPlayback, String> {
    if width.min(height) == 0
        || width.max(height) > MAX_SIDE
        || u32::from(width) * u32::from(height) > MAX_PIXELS
    {
        return Err("Unsupported screen share dimensions.".into());
    }
    let (frames, input) = mpsc::channel(2);
    let (updates, receiver) = watch::channel(Ok(None));
    thread::Builder::new()
        .name("voice-screen-video".into())
        .spawn(move || {
            if let Err(error) = run((width, height), input, &updates) {
                let _ = updates.send(Err(error));
            }
        })
        .map_err(|error| format!("Could not start screen share playback: {error}"))?;
    Ok(ScreenPlayback {
        frames,
        updates: receiver,
    })
}

struct Stream {
    input: Mutex<Input>,
    runtime: runtime::Handle,
    dimensions: (u16, u16),
    updates: watch::Sender<ScreenUpdate>,
}

struct Input {
    header: Cursor<[u8; 32]>,
    packet: Option<IvfPacket>,
    timestamp: u64,
    frames: mpsc::Receiver<Vec<u8>>,
    cancelled: watch::Receiver<()>,
    rejected: bool,
}

fn run(
    dimensions: (u16, u16),
    frames: mpsc::Receiver<Vec<u8>>,
    updates: &watch::Sender<ScreenUpdate>,
) -> Result<(), String> {
    use mpv::*;

    let runtime = runtime::Builder::new_current_thread()
        .build()
        .map_err(|error| format!("Could not initialize the screen share player: {error}"))?;
    let (interrupt, cancelled) = watch::channel(());
    let stream = Stream {
        input: Mutex::new(Input {
            header: Cursor::new(ivf_header(dimensions)),
            packet: None,
            timestamp: 0,
            frames,
            cancelled,
            rejected: false,
        }),
        runtime: runtime.handle().clone(),
        dimensions,
        updates: updates.clone(),
    };
    let mut player = Player::new(SCREEN)?;
    // Drop order: release a blocked read before freeing mpv, and keep its cookie alive until then.
    let _interrupt = interrupt;
    let handle = player.handle.as_ptr();
    let check = |code| check(code, SCREEN);

    // SAFETY: the player and render context belong to this thread. The stream cookie
    // is shared only through its mutex and lives until mpv has joined its callbacks.
    unsafe {
        for (key, value) in [
            (c"vo", c"libmpv"),
            (c"config", c"no"),
            (c"load-scripts", c"no"),
            (c"ytdl", c"no"),
            (c"osc", c"no"),
            (c"autoload-files", c"no"),
            (c"access-references", c"no"),
            (c"aid", c"no"),
            (c"sid", c"no"),
            (c"osd-level", c"0"),
            (c"hwdec", c"no"),
            (c"demuxer", c"lavf"),
            (c"demuxer-lavf-format", c"ivf"),
            (c"demuxer-lavf-o", c"protocol_whitelist=voice-screen"),
            (c"cache", c"no"),
            (c"cache-pause", c"no"),
            (c"demuxer-seekable-cache", c"no"),
            (c"demuxer-max-back-bytes", c"0"),
            (c"demuxer-readahead-secs", c"0"),
            (c"stream-buffer-size", c"4KiB"),
            // IVF has stream metadata; neither probing nor frame threading should wait for a second packet.
            (c"demuxer-lavf-probe-info", c"no"),
            (c"vd-lavc-threads", c"1"),
            (c"vd-lavc-o", c"max_pixels=2073600"),
            (c"untimed", c"yes"),
        ] {
            check(mpv_set_option_string(handle, key.as_ptr(), value.as_ptr()))?;
        }
        for script in [
            c"load-stats-overlay",
            c"load-osd-console",
            c"load-auto-profiles",
            c"load-commands",
            c"load-context-menu",
            c"load-positioning",
            c"load-select",
        ] {
            let code = mpv_set_option_string(handle, script.as_ptr(), c"no".as_ptr());
            // Older mpv does not have all of the built-in scripts.
            if code != mpv_error_MPV_ERROR_OPTION_NOT_FOUND {
                check(code)?;
            }
        }
        check(mpv_initialize(handle))?;
        check(mpv_stream_cb_add_ro(
            handle,
            c"voice-screen".as_ptr(),
            ptr::from_ref(&stream).cast_mut().cast(),
            Some(open_stream),
        ))?;
        player.init_render()?;
        let mut args = [c"loadfile".as_ptr(), STREAM_URL.as_ptr(), ptr::null()];
        check(mpv_command_async(handle, 0, args.as_mut_ptr()))?;

        while !updates.is_closed() {
            let event = &*mpv_wait_event(handle, 0.008);
            check(event.error)?;
            if event.event_id == mpv_event_id_MPV_EVENT_END_FILE {
                check((*event.data.cast::<mpv_event_end_file>()).error)?;
                return Err("The screen share video stream ended.".into());
            }
            if event.event_id == mpv_event_id_MPV_EVENT_SHUTDOWN {
                return Err("The screen share player closed unexpectedly.".into());
            }
            if mpv_render_context_update(player.render)
                & u64::from(mpv_render_update_flag_MPV_RENDER_UPDATE_FRAME)
                != 0
            {
                let frame = player.frame(u32::from(dimensions.0), u32::from(dimensions.1))?;
                if updates.send(Ok(Some(frame))).is_err() {
                    break;
                }
            }
        }
    }
    Ok(())
}

fn ivf_header((width, height): (u16, u16)) -> [u8; 32] {
    let mut header = [0; 32];
    header[..12].copy_from_slice(b"DKIF\0\0\x20\0VP80");
    header[12..14].copy_from_slice(&width.to_le_bytes());
    header[14..16].copy_from_slice(&height.to_le_bytes());
    header[16..20].copy_from_slice(&FRAME_RATE.to_le_bytes());
    header[20] = 1;
    header
}

unsafe extern "C" fn open_stream(
    user: *mut c_void,
    uri: *mut c_char,
    info: *mut mpv::mpv_stream_cb_info,
) -> c_int {
    // SAFETY: mpv supplies the NUL-terminated URI and a zeroed callback struct.
    // Set only the original fields we need; older libmpv has no cancel_fn field.
    unsafe {
        if CStr::from_ptr(uri) != STREAM_URL {
            return mpv::mpv_error_MPV_ERROR_LOADING_FAILED;
        }
        (*info).cookie = user;
        (*info).read_fn = Some(read_stream);
        (*info).close_fn = Some(close_stream);
    }
    0
}

// The worker, not a stream instance, owns the cookie.
unsafe extern "C" fn close_stream(_cookie: *mut c_void) {}

unsafe extern "C" fn read_stream(cookie: *mut c_void, buffer: *mut c_char, count: u64) -> i64 {
    if count == 0 {
        return 0;
    }
    // SAFETY: the registered cookie stays live until mpv terminates. The buffer is
    // writable for count bytes per the callback contract.
    let stream = unsafe { &*cookie.cast::<Stream>() };
    let output = unsafe { std::slice::from_raw_parts_mut(buffer.cast::<u8>(), count as usize) };
    let Ok(mut input) = stream.input.lock() else {
        return -1;
    };
    if input.rejected || input.cancelled.has_changed().is_err() || stream.updates.is_closed() {
        return 0;
    }
    let read = input.header.read(output).unwrap_or(0);
    if read != 0 {
        return read as i64;
    }
    if let Some(packet) = &mut input.packet {
        let read = packet.read(output).unwrap_or(0);
        if read != 0 {
            return read as i64;
        }
    }
    input.packet = None;
    let Input {
        frames, cancelled, ..
    } = &mut *input;
    let Some(frame) = stream.runtime.block_on(async {
        tokio::select! {
            biased;
            _ = stream.updates.closed() => None,
            _ = cancelled.changed() => None,
            frame = frames.recv() => frame,
        }
    }) else {
        return 0;
    };
    if !valid_frame(&frame, stream.dimensions, input.timestamp == 0) {
        input.rejected = true;
        return -1;
    }
    let mut header = [0; 12];
    header[..4].copy_from_slice(&(frame.len() as u32).to_le_bytes());
    header[4..].copy_from_slice(&input.timestamp.to_le_bytes());
    input.timestamp += 1;
    let mut packet = Cursor::new(header).chain(Cursor::new(frame));
    let read = packet.read(output).unwrap_or(0);
    input.packet = Some(packet);
    read as i64
}

fn valid_frame(frame: &[u8], (width, height): (u16, u16), first_frame: bool) -> bool {
    let [a, b, c, ..] = frame else { return false };
    let tag = u32::from_le_bytes([*a, *b, *c, 0]);
    let keyframe = tag & 1 == 0;
    let header_len = if keyframe { 10 } else { 3 };
    let partition_len = (tag >> 5) as usize;
    if frame.len() > MAX_FRAME_BYTES
        || tag & 8 != 0
        || partition_len == 0
        || frame.len() < header_len + partition_len
    {
        return false;
    }
    if !keyframe {
        return !first_frame;
    }
    frame[3..6] == [0x9d, 0x01, 0x2a]
        && u16::from_le_bytes([frame[6], frame[7]]) & 0x3fff == width
        && u16::from_le_bytes([frame[8], frame[9]]) & 0x3fff == height
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    // A single 32×48 red VP8 keyframe, with the 32-byte IVF and 12-byte packet headers removed.
    const FIXTURE: &[u8] = include_bytes!("../../tests/fixtures/screen-red.ivf");
    const TIMEOUT: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn screen_decoder_renders_one_keyframe_and_cancels_with_sender_open() {
        let ScreenPlayback {
            frames,
            mut updates,
        } = decode_screen(32, 48).unwrap();
        frames.try_send(FIXTURE[44..].to_vec()).unwrap();
        {
            let update = tokio::time::timeout(
                TIMEOUT,
                updates.wait_for(|frame| !matches!(frame, Ok(None))),
            )
            .await
            .expect("the first frame must render without another packet or EOF")
            .unwrap();
            let frame = update.as_ref().unwrap().as_ref().unwrap();
            assert_eq!(frame.size(0), gpui::size(32_u32.into(), 48_u32.into()));
            let center = (24 * 32 + 16) * 4;
            let bgra = &frame.as_bytes(0).unwrap()[center..center + 4];
            assert!(
                bgra[0] < 32 && bgra[1] < 32 && bgra[2] > 220 && bgra[3] == 255,
                "{bgra:?}"
            );
        }
        drop(updates);
        tokio::time::timeout(TIMEOUT, frames.closed())
            .await
            .expect("dropping the viewer must free mpv without waiting for the sender");
    }

    #[tokio::test]
    async fn screen_decoder_rejects_a_mismatched_keyframe_and_oversize_dimensions() {
        assert!(decode_screen(1921, 1).is_err());
        assert!(decode_screen(1920, 1081).is_err());
        let ScreenPlayback {
            frames,
            mut updates,
        } = decode_screen(48, 32).unwrap();
        frames.try_send(FIXTURE[44..].to_vec()).unwrap();
        let update = tokio::time::timeout(
            TIMEOUT,
            updates.wait_for(|frame| !matches!(frame, Ok(None))),
        )
        .await
        .expect("invalid VP8 must not keep the player waiting for more input")
        .unwrap();
        assert!(update.is_err());
    }
}
