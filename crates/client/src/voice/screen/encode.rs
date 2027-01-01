//! VP8 encoding for the local screen share.
//!
//! macOS, Linux, and Windows link libvpx (compiled alongside the client by `build.rs`).

// Capture and encoding are implemented for macOS, Linux, and Windows.
#![cfg_attr(
    not(any(target_os = "macos", target_os = "linux", target_os = "windows")),
    allow(dead_code)
)]

use bytes::Bytes;

use super::rate::Rate;
use crate::screen_capture::BgraFrame;

pub(crate) const CLOCK_RATE: u32 = 90_000;

// libvpx codec contexts have no thread affinity; access is serialized by the caller.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
unsafe impl Send for Vp8Encoder {}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod ffi {
    use std::ffi::{c_char, c_int, c_void};
    unsafe extern "C" {
        pub fn voice_vpx_create(
            width: c_int,
            height: c_int,
            bitrate_kbps: c_int,
            clock_rate: c_int,
            screen_content: c_int,
            max_keyframe_interval: c_int,
            err: *mut c_char,
            err_cap: usize,
        ) -> *mut c_void;
        pub fn voice_vpx_set_bitrate(
            ctx: *mut c_void,
            bitrate_kbps: c_int,
            err: *mut c_char,
            err_cap: usize,
        ) -> c_int;
        pub fn voice_vpx_encode(
            ctx: *mut c_void,
            i420: *const u8,
            width: c_int,
            height: c_int,
            pts: i64,
            duration: u32,
            force_keyframe: c_int,
            out_data: *mut *const u8,
            out_len: *mut usize,
            err: *mut c_char,
            err_cap: usize,
        ) -> c_int;
        pub fn voice_vpx_destroy(ctx: *mut c_void);
    }
}

pub(crate) struct Vp8Encoder {
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    raw: std::ptr::NonNull<std::ffi::c_void>,
    width: u32,
    height: u32,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    i420: Vec<u8>,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    bitrate_kbps: u32,
}

impl Vp8Encoder {
    pub(crate) fn new(width: u32, height: u32, bitrate_kbps: u32) -> Result<Self, String> {
        Self::configured(width, height, bitrate_kbps, true, 150)
    }

    /// Camera coding: no screen-content tuning, keyframe every two seconds at 30 fps.
    pub(crate) fn new_camera(width: u32, height: u32, bitrate_kbps: u32) -> Result<Self, String> {
        Self::configured(width, height, bitrate_kbps, false, 60)
    }

    fn configured(
        width: u32,
        height: u32,
        bitrate_kbps: u32,
        screen_content: bool,
        max_keyframe_interval: i32,
    ) -> Result<Self, String> {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            use std::ffi::c_char;
            if width == 0 || height == 0 || width % 2 != 0 || height % 2 != 0 {
                return Err("Unsupported screen share size.".into());
            }
            let mut err = [0 as c_char; 256];
            let raw = unsafe {
                ffi::voice_vpx_create(
                    width as i32,
                    height as i32,
                    bitrate_kbps as i32,
                    CLOCK_RATE as i32,
                    i32::from(screen_content),
                    max_keyframe_interval,
                    err.as_mut_ptr(),
                    err.len(),
                )
            };
            let raw = std::ptr::NonNull::new(raw)
                .ok_or_else(|| encoder_error(&err, "Could not start the screen encoder."))?;
            let pixels = (width as usize) * (height as usize);
            let uv = (width as usize / 2) * (height as usize / 2);
            Ok(Self {
                raw,
                width,
                height,
                i420: vec![0; pixels + 2 * uv],
                bitrate_kbps,
            })
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            let _ = (width, height, bitrate_kbps);
            Err("Screen sharing is not available on this platform yet.".into())
        }
    }

    pub(crate) fn encode(
        &mut self,
        frame: &BgraFrame,
        rate: Rate,
        pts: i64,
        force_keyframe: bool,
    ) -> Result<Bytes, String> {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            use std::ffi::c_char;
            let mut err = [0 as c_char; 256];
            if rate.kbps != self.bitrate_kbps {
                let code = unsafe {
                    ffi::voice_vpx_set_bitrate(
                        self.raw.as_ptr(),
                        rate.kbps as i32,
                        err.as_mut_ptr(),
                        err.len(),
                    )
                };
                if code != 0 {
                    return Err(encoder_error(&err, "Could not adjust the screen encoder."));
                }
                self.bitrate_kbps = rate.kbps;
            }
            convert_bgra_to_i420(frame, self.width, self.height, &mut self.i420)?;
            let mut data: *const u8 = std::ptr::null();
            let mut len = 0usize;
            let code = unsafe {
                ffi::voice_vpx_encode(
                    self.raw.as_ptr(),
                    self.i420.as_ptr(),
                    self.width as i32,
                    self.height as i32,
                    pts,
                    CLOCK_RATE / rate.fps,
                    i32::from(force_keyframe),
                    &mut data,
                    &mut len,
                    err.as_mut_ptr(),
                    err.len(),
                )
            };
            if code != 0 {
                return Err(encoder_error(&err, "Could not encode the screen share."));
            }
            if data.is_null() || len == 0 {
                return Ok(Bytes::new());
            }
            Ok(Bytes::copy_from_slice(unsafe {
                std::slice::from_raw_parts(data, len)
            }))
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            let _ = (frame, rate, pts, force_keyframe);
            Err("Screen sharing is not available on this platform yet.".into())
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
impl Drop for Vp8Encoder {
    fn drop(&mut self) {
        unsafe { ffi::voice_vpx_destroy(self.raw.as_ptr()) };
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn encoder_error(err: &[std::ffi::c_char], fallback: &str) -> String {
    let message = unsafe { std::ffi::CStr::from_ptr(err.as_ptr()) }
        .to_string_lossy()
        .trim()
        .to_owned();
    if message.is_empty() {
        fallback.to_owned()
    } else {
        format!("{fallback} ({message})")
    }
}

/// Converts tightly packed BGRA rows to I420 (BT.601 studio range).
pub(crate) fn convert_bgra_to_i420(
    frame: &BgraFrame,
    width: u32,
    height: u32,
    out: &mut [u8],
) -> Result<(), String> {
    let (width, height) = (width as usize, height as usize);
    if frame.width as usize != width
        || frame.height as usize != height
        || frame.pixels.len() != width * height * 4
        || width % 2 != 0
        || height % 2 != 0
    {
        return Err("The shared screen produced an unexpected frame.".into());
    }
    let chroma = (width / 2) * (height / 2);
    if out.len() != width * height + 2 * chroma {
        return Err("Screen encoder buffer size mismatch.".into());
    }
    let (y_plane, chroma_planes) = out.split_at_mut(width * height);
    let (u_plane, v_plane) = chroma_planes.split_at_mut(chroma);
    for y in (0..height).step_by(2) {
        for x in (0..width).step_by(2) {
            let mut sum = (0u32, 0u32, 0u32);
            for (dx, dy) in [(0usize, 0usize), (1, 0), (0, 1), (1, 1)] {
                let offset = ((y + dy) * width + x + dx) * 4;
                let b = u32::from(frame.pixels[offset]);
                let g = u32::from(frame.pixels[offset + 1]);
                let r = u32::from(frame.pixels[offset + 2]);
                sum.0 += r;
                sum.1 += g;
                sum.2 += b;
                y_plane[(y + dy) * width + x + dx] =
                    clamp_u8(((66 * r + 129 * g + 25 * b + 128) >> 8) as i32 + 16);
            }
            let r = (sum.0 / 4) as i32;
            let g = (sum.1 / 4) as i32;
            let b = (sum.2 / 4) as i32;
            let chroma_index = (y / 2) * (width / 2) + x / 2;
            u_plane[chroma_index] = clamp_u8(((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128);
            v_plane[chroma_index] = clamp_u8(((112 * r - 94 * g - 18 * b + 128) >> 8) + 128);
        }
    }
    Ok(())
}

fn clamp_u8(value: i32) -> u8 {
    value.clamp(0, 255) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: u32, height: u32, rgb: [u8; 3]) -> BgraFrame {
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..width * height {
            pixels.extend_from_slice(&[rgb[2], rgb[1], rgb[0], 255]);
        }
        BgraFrame {
            width,
            height,
            pixels,
        }
    }

    #[test]
    fn converts_bgra_to_i420_with_studio_range_luma() {
        let mut out = vec![0; 4 * 2 + 2 * 2];
        convert_bgra_to_i420(&frame(4, 2, [255, 0, 0]), 4, 2, &mut out).unwrap();
        assert!(out[..8].iter().all(|&y| y == 82));
        assert!(out[8] < 110 && out[10] > 220);
        let mut out = vec![0; 4 * 2 + 2 * 2];
        convert_bgra_to_i420(&frame(4, 2, [0, 255, 0]), 4, 2, &mut out).unwrap();
        assert!(out[..8].iter().all(|&y| y == 144));
        assert!(out[8] < 100 && out[10] < 120);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "needs a logged-in macOS GUI session with Screen Recording permission"]
    async fn live_macos_screen_capture_encodes_and_decodes() {
        use crate::screen_capture::{
            CaptureEvent, ScreenFps, ScreenQuality, ScreenResolution, list_sources, start,
        };
        use crate::video::decode_screen;

        let sources = list_sources().await.expect("screen capture sources");
        let source = sources
            .into_iter()
            .find(|source| !source.is_window())
            .expect("display source");
        let quality = ScreenQuality {
            resolution: ScreenResolution::P720,
            fps: ScreenFps::Fps30,
        };
        let mut capture = start(source, quality, false).await.expect("start capture");
        let (width, height) = (capture.width, capture.height);
        let mut encoder =
            Vp8Encoder::new(width, height, quality.bitrate_kbps()).expect("VP8 encoder");
        let playback = decode_screen(width as u16, height as u16).expect("VP8 decoder");
        let mut updates = playback.updates.clone();
        let rate = Rate {
            kbps: quality.bitrate_kbps(),
            fps: quality.fps(),
        };
        let mut encoded_times = Vec::new();
        for index in 0..10 {
            let frame = loop {
                match tokio::time::timeout(std::time::Duration::from_secs(5), capture.events.recv())
                    .await
                    .expect("capture frame in time")
                {
                    Some(CaptureEvent::Frame(frame)) => break frame,
                    Some(CaptureEvent::Stopped(error)) => panic!("capture stopped: {error:?}"),
                    None => panic!("capture ended before frame"),
                }
            };
            let started = std::time::Instant::now();
            let packet = encoder
                .encode(&frame, rate, (index * 3000) as i64, index == 0)
                .expect("encode captured frame");
            encoded_times.push(started.elapsed());
            playback
                .frames
                .try_send(packet.to_vec())
                .expect("queue decoded frame");
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    updates.changed().await.expect("decoder update");
                    if matches!(&*updates.borrow(), Ok(Some(_))) {
                        break;
                    }
                    if matches!(&*updates.borrow(), Err(_)) {
                        panic!("decoder failed: {:?}", *updates.borrow());
                    }
                }
            })
            .await
            .expect("decoded frame in time");
        }
        encoded_times.sort();
        eprintln!(
            "live capture encode: p50={:?} worst={:?}",
            encoded_times[encoded_times.len() / 2],
            encoded_times.last().unwrap()
        );
        assert!(encoded_times.last().unwrap() < &std::time::Duration::from_millis(200));
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    #[test]
    fn camera_encoder_requests_keyframes_about_every_two_seconds() {
        let mut encoder = Vp8Encoder::new_camera(32, 48, 500).expect("libvpx VP8 encoder");
        let frame = frame(32, 48, [80, 90, 100]);
        let rate = Rate { kbps: 500, fps: 30 };
        let mut keyframes = Vec::new();
        for index in 0..=70 {
            let packet = encoder
                .encode(&frame, rate, i64::from(index) * 3000, index == 0)
                .expect("encode");
            let keyframe = packet.first().is_some_and(|b| b & 1 == 0);
            if keyframe {
                keyframes.push(index);
            }
        }
        assert_eq!(
            keyframes.first(),
            Some(&0),
            "first camera frame is a keyframe"
        );
        assert!(
            keyframes.iter().any(|&index| (55..=66).contains(&index)),
            "camera keyframes: {keyframes:?}"
        );
        assert!(
            !keyframes.iter().any(|&index| (2..55).contains(&index)),
            "camera encoder emitted an early keyframe: {keyframes:?}"
        );
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    #[test]
    fn encodes_and_decodes_a_solid_frame() {
        let mut encoder = Vp8Encoder::new(32, 48, 500).expect("libvpx VP8 encoder");
        let red = frame(32, 48, [220, 30, 30]);
        let rate = Rate { kbps: 500, fps: 15 };
        let packet = encoder.encode(&red, rate, 0, true).expect("encode");
        assert_eq!(packet.first().map(|b| b & 1), Some(0));
        let mut playback = crate::video::decode_screen(32, 48).expect("decoder");
        playback.frames.try_send(packet.to_vec()).unwrap();
        let retuned = Rate { kbps: 200, fps: 6 };
        let next = frame(32, 48, [210, 40, 30]);
        let packet = encoder.encode(&next, retuned, 6000, false).unwrap();
        assert_eq!(
            packet.first().map(|b| b & 1),
            Some(1),
            "lowering the rate should preserve the frame references"
        );
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let update = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                playback
                    .updates
                    .wait_for(|frame| !matches!(frame, Ok(None))),
            )
            .await
            .expect("decoded frame in time")
            .unwrap();
            let image = update.as_ref().unwrap().as_ref().unwrap();
            let center = (24 * 32 + 16) * 4;
            let bgra = &image.as_bytes(0).unwrap()[center..center + 4];
            assert!(bgra[0] < 90 && bgra[1] < 90 && bgra[2] > 150, "{bgra:?}");
        });
    }
}
