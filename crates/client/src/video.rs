use std::{
    collections::VecDeque,
    ffi::{CStr, CString, c_int, c_void},
    mem::discriminant,
    ptr::{self, NonNull},
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

use gpui::RenderImage;
use libmpv2_sys as mpv;
use tokio::sync::watch;

use crate::media::TempVideoFile;

mod screen;
pub(crate) use screen::{ScreenPlayback, decode_screen};

const MP4: &str = "this MP4";

// shortcut: inline clips render at chat size; use a GPU texture if larger inline playback is added.
pub(crate) const WIDTH: u32 = 480;
pub(crate) const HEIGHT: u32 = 272;

#[derive(Clone, Default)]
pub(crate) struct Update {
    pub(crate) frame: Option<Arc<RenderImage>>,
    pub(crate) position: f64,
    pub(crate) duration: Option<f64>,
    pub(crate) volume: f32,
    pub(crate) finished: Option<Result<(), String>>,
}

pub(crate) enum Command {
    Pause(bool),
    Seek(f64),
    Volume(f32),
}

pub(crate) struct Playback {
    pub(crate) commands: mpsc::Sender<Command>,
    pub(crate) updates: watch::Receiver<Update>,
}

pub(crate) fn play(file: Arc<TempVideoFile>, volume: f32) -> Result<Playback, String> {
    let (sender, commands) = mpsc::channel();
    let (updates, receiver) = watch::channel(Update {
        volume,
        ..Update::default()
    });
    thread::Builder::new()
        .name("voice-inline-video".into())
        .spawn(move || {
            let result = run(
                file.path().as_os_str().as_encoded_bytes(),
                commands,
                &updates,
            );
            updates.send_modify(|update| update.finished = Some(result));
        })
        .map_err(|error| format!("Could not start video playback: {error}"))?;
    Ok(Playback {
        commands: sender,
        updates: receiver,
    })
}

struct Player {
    handle: NonNull<mpv::mpv_handle>,
    render: *mut mpv::mpv_render_context,
    media: &'static str,
}

impl Drop for Player {
    fn drop(&mut self) {
        // SAFETY: both handles belong to this worker; libmpv requires this order.
        unsafe {
            if !self.render.is_null() {
                mpv::mpv_render_context_free(self.render);
            }
            mpv::mpv_terminate_destroy(self.handle.as_ptr());
        }
    }
}

fn check(code: c_int, media: &str) -> Result<(), String> {
    if code >= 0 {
        return Ok(());
    }
    // SAFETY: libmpv returns a static, nul-terminated string for every error code.
    let error = unsafe { CStr::from_ptr(mpv::mpv_error_string(code)) };
    Err(format!(
        "Could not play {media}: {}.",
        error.to_string_lossy()
    ))
}

fn run(
    path: &[u8],
    commands: mpsc::Receiver<Command>,
    updates: &watch::Sender<Update>,
) -> Result<(), String> {
    use mpv::*;

    let path = CString::new(path).map_err(|_| "Invalid video file path.".to_owned())?;
    let mut state = updates.borrow().clone();
    let mut player = Player::new(MP4)?;
    let handle = player.handle.as_ptr();
    let check = |code| check(code, MP4);
    // SAFETY: this worker alone owns the handles. Parameter arrays live through each call;
    // the asynchronous functions copy their arguments before returning.
    unsafe {
        for (key, value) in [
            (c"vo", c"libmpv"),
            // The file contains untrusted chat data, not commands or URLs for the player.
            (c"config", c"no"),
            (c"load-scripts", c"no"),
            (c"ytdl", c"no"),
            (c"osc", c"no"),
            (c"sub-auto", c"no"),
            (c"audio-file-auto", c"no"),
            (c"cover-art-auto", c"no"),
            (c"demuxer", c"lavf"),
            (c"demuxer-lavf-format", c"mov"),
            (c"demuxer-lavf-o", c"protocol_whitelist=file,enable_drefs=0"),
            (c"vd-lavc-o", c"max_pixels=16777216"),
        ] {
            check(mpv_set_option_string(handle, key.as_ptr(), value.as_ptr()))?;
        }
        #[cfg(test)]
        check(mpv_set_option_string(
            handle,
            c"ao".as_ptr(),
            c"null".as_ptr(),
        ))?;
        let mut volume = f64::from(state.volume) * 100.0;
        check(mpv_set_option(
            handle,
            c"volume".as_ptr(),
            mpv_format_MPV_FORMAT_DOUBLE,
            ptr::from_mut(&mut volume).cast(),
        ))?;
        check(mpv_initialize(handle))?;
        for (id, name) in [(1, c"time-pos"), (2, c"duration"), (3, c"volume")] {
            check(mpv_observe_property(
                handle,
                id,
                name.as_ptr(),
                mpv_format_MPV_FORMAT_DOUBLE,
            ))?;
        }

        player.init_render()?;
        let mut args = [c"loadfile".as_ptr(), path.as_ptr(), ptr::null()];
        check(mpv_command_async(handle, 0, args.as_mut_ptr()))?;

        let mut pending = VecDeque::new();
        let mut in_flight = false;
        loop {
            match commands.recv_timeout(Duration::from_millis(8)) {
                Ok(command) => {
                    for command in std::iter::once(command).chain(commands.try_iter()) {
                        pending.retain(|old| discriminant(old) != discriminant(&command));
                        pending.push_back(command);
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            let mut dirty = false;
            loop {
                // Polling with a zero timeout is safe on the render thread.
                let event = &*mpv_wait_event(handle, 0.0);
                check(event.error)?;
                match event.event_id {
                    id if id == mpv_event_id_MPV_EVENT_NONE => break,
                    id if id == mpv_event_id_MPV_EVENT_SET_PROPERTY_REPLY => in_flight = false,
                    id if id == mpv_event_id_MPV_EVENT_PROPERTY_CHANGE => {
                        let property = &*event.data.cast::<mpv_event_property>();
                        if property.format == mpv_format_MPV_FORMAT_DOUBLE {
                            // libmpv supplies a pointer to f64 for the observed DOUBLE format.
                            let value = *property.data.cast::<f64>();
                            if value.is_finite() {
                                match event.reply_userdata {
                                    1 => state.position = value.max(0.0),
                                    2 => state.duration = (value > 0.0).then_some(value),
                                    3 => state.volume = (value / 100.0).clamp(0.0, 1.0) as f32,
                                    _ => continue,
                                }
                                dirty = true;
                            }
                        }
                    }
                    id if id == mpv_event_id_MPV_EVENT_END_FILE => {
                        let end = &*event.data.cast::<mpv_event_end_file>();
                        check(end.error)?;
                        return if state.frame.is_some()
                            && end.reason == mpv_end_file_reason_MPV_END_FILE_REASON_EOF
                        {
                            Ok(())
                        } else {
                            Err("This MP4 has no playable video.".into())
                        };
                    }
                    id if id == mpv_event_id_MPV_EVENT_SHUTDOWN => {
                        return Err("The video player closed unexpectedly.".into());
                    }
                    _ => {}
                }
            }
            // libmpv may reorder asynchronous calls; serialize changes and coalesce drags.
            if !in_flight && let Some(command) = pending.pop_front() {
                let mut flag: c_int;
                let mut value: f64;
                let (name, format, data) = match command {
                    Command::Pause(paused) => {
                        flag = c_int::from(paused);
                        (
                            c"pause",
                            mpv_format_MPV_FORMAT_FLAG,
                            ptr::from_mut(&mut flag).cast(),
                        )
                    }
                    Command::Seek(seconds) => {
                        value = seconds;
                        (
                            c"time-pos",
                            mpv_format_MPV_FORMAT_DOUBLE,
                            ptr::from_mut(&mut value).cast(),
                        )
                    }
                    Command::Volume(fraction) => {
                        value = f64::from(fraction) * 100.0;
                        (
                            c"volume",
                            mpv_format_MPV_FORMAT_DOUBLE,
                            ptr::from_mut(&mut value).cast(),
                        )
                    }
                };
                check(mpv_set_property_async(
                    handle,
                    0,
                    name.as_ptr(),
                    format,
                    data,
                ))?;
                in_flight = true;
            }
            if mpv_render_context_update(player.render)
                & u64::from(mpv_render_update_flag_MPV_RENDER_UPDATE_FRAME)
                != 0
            {
                state.frame = Some(player.frame(WIDTH, HEIGHT)?);
                dirty = true;
            }
            if dirty && updates.send(state.clone()).is_err() {
                return Ok(());
            }
        }
    }
}

impl Player {
    fn new(media: &'static str) -> Result<Self, String> {
        // SAFETY: this worker takes ownership of the returned handle.
        let handle = NonNull::new(unsafe { mpv::mpv_create() })
            .ok_or_else(|| "Could not initialize the video player.".to_owned())?;
        Ok(Self {
            handle,
            render: ptr::null_mut(),
            media,
        })
    }

    fn init_render(&mut self) -> Result<(), String> {
        use mpv::*;
        let mut params = [
            param(
                mpv_render_param_type_MPV_RENDER_PARAM_API_TYPE,
                c"sw".as_ptr(),
            ),
            param(
                mpv_render_param_type_MPV_RENDER_PARAM_INVALID,
                ptr::null::<c_void>(),
            ),
        ];
        // SAFETY: the handle is initialized on this worker; params live through the call.
        check(
            unsafe {
                mpv_render_context_create(
                    &mut self.render,
                    self.handle.as_ptr(),
                    params.as_mut_ptr(),
                )
            },
            self.media,
        )
    }

    fn frame(&self, width: u32, height: u32) -> Result<Arc<RenderImage>, String> {
        use mpv::*;
        let stride = width as usize * 4;
        let mut pixels = vec![0u8; stride * height as usize];
        let target: *mut u8 = pixels.as_mut_ptr();
        if target.align_offset(4) != 0 {
            return Err("Could not align the video frame buffer.".into());
        }
        let size = [width as c_int, height as c_int];
        let mut params = [
            param(
                mpv_render_param_type_MPV_RENDER_PARAM_SW_SIZE,
                size.as_ptr(),
            ),
            param(
                mpv_render_param_type_MPV_RENDER_PARAM_SW_FORMAT,
                c"bgr0".as_ptr(),
            ),
            param(mpv_render_param_type_MPV_RENDER_PARAM_SW_STRIDE, &stride),
            param(mpv_render_param_type_MPV_RENDER_PARAM_SW_POINTER, target),
            param(
                mpv_render_param_type_MPV_RENDER_PARAM_INVALID,
                ptr::null::<c_void>(),
            ),
        ];
        // SAFETY: target is a writable, aligned stride × height buffer, and the context
        // is live and used only on this worker. All parameters remain valid for the call.
        check(
            unsafe { mpv_render_context_render(self.render, params.as_mut_ptr()) },
            self.media,
        )?;
        for pixel in pixels.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        let image = image::RgbaImage::from_raw(width, height, pixels).unwrap();
        Ok(Arc::new(RenderImage::new([image::Frame::new(image)])))
    }
}

fn param(type_: mpv::mpv_render_param_type, data: *const impl Sized) -> mpv::mpv_render_param {
    mpv::mpv_render_param {
        type_,
        data: data.cast_mut().cast(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mp4_seeks_and_changes_volume_while_paused() {
        let file = TempVideoFile::create(
            include_bytes!("../tests/fixtures/inline.mp4"),
            "video/mp4",
            &std::env::temp_dir(),
        )
        .unwrap();
        let Playback {
            commands,
            mut updates,
        } = play(Arc::new(file), 0.8).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let center = ((HEIGHT / 2 * WIDTH + WIDTH / 2) * 4) as usize;
        let has_color = |update: &Update, channel: usize| {
            update
                .frame
                .as_ref()
                .is_some_and(|frame| frame.as_bytes(0).unwrap()[center + channel] > 180)
        };
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                let first = updates
                    .wait_for(|update| {
                        update.finished.is_some()
                            || (update.duration.is_some() && has_color(update, 2))
                    })
                    .await
                    .unwrap()
                    .clone();
                assert!(first.finished.is_none());
                assert!((first.duration.unwrap() - 1.2).abs() < 0.05);
                commands.send(Command::Pause(true)).unwrap();
                // Longer than the entire fixture: a player that ignores Pause would finish.
                tokio::time::sleep(Duration::from_millis(1300)).await;
                {
                    let paused = updates.borrow();
                    assert!(paused.finished.is_none() && has_color(&paused, 2));
                }

                commands.send(Command::Seek(0.9)).unwrap();
                commands.send(Command::Volume(0.35)).unwrap();
                let sought = updates
                    .wait_for(|update| {
                        update.finished.is_some()
                            || (update.position >= 0.8
                                && (update.volume - 0.35).abs() < 0.01
                                && has_color(update, 0))
                    })
                    .await
                    .unwrap()
                    .clone();
                assert!(
                    sought.finished.is_none(),
                    "seeking a paused clip must not resume it"
                );
                commands.send(Command::Pause(false)).unwrap();
                updates
                    .wait_for(|update| update.finished.is_some())
                    .await
                    .unwrap()
                    .finished
                    .as_ref()
                    .unwrap()
                    .as_ref()
                    .expect("MP4 decoding failed");
            })
            .await
            .expect("MP4 playback timed out");
        });
    }

    #[test]
    fn corrupt_mp4_reports_a_playback_error() {
        let file = TempVideoFile::create(b"\0\0\0\x18ftypisom", "video/mp4", &std::env::temp_dir())
            .unwrap();
        let Playback {
            commands: _commands,
            mut updates,
        } = play(Arc::new(file), 1.0).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let update = runtime.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(5),
                updates.wait_for(|update| update.finished.is_some()),
            )
            .await
            .unwrap()
            .unwrap()
            .clone()
        });
        assert!(matches!(update.finished, Some(Err(_))));
    }
}
