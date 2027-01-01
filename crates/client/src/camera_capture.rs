//! Platform seam for publishing camera video.
//!
//! macOS uses AVFoundation through nokhwa, Windows uses Media Foundation, and
//! Linux uses the XDG camera portal through PipeWire when available, with V4L2
//! through nokhwa for direct devices. Other platforms compile against the same
//! seam.

#![cfg_attr(
    not(any(target_os = "macos", target_os = "windows", target_os = "linux")),
    allow(dead_code)
)]

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use native as platform;
#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
use other as platform;

use crate::screen_capture::BgraFrame;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CameraInfo {
    pub(crate) id: String,
    pub(crate) name: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CameraQuality {
    #[default]
    P360,
    P720,
}

impl CameraQuality {
    pub(crate) fn width(self) -> u32 {
        match self {
            Self::P360 => 640,
            Self::P720 => 1280,
        }
    }

    pub(crate) fn height(self) -> u32 {
        match self {
            Self::P360 => 360,
            Self::P720 => 720,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::P360 => "360p",
            Self::P720 => "720p",
        }
    }

    pub(crate) fn toggled(self) -> Self {
        match self {
            Self::P360 => Self::P720,
            Self::P720 => Self::P360,
        }
    }
}

pub(crate) enum CameraEvent {
    Frame(BgraFrame),
    Stopped(String),
}

pub(crate) struct CameraCapture {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) events: tokio::sync::mpsc::Receiver<CameraEvent>,
    _platform: platform::CaptureHandle,
}

pub(crate) fn supported() -> bool {
    platform::supported()
}

pub(crate) fn list_devices() -> Result<Vec<CameraInfo>, String> {
    platform::list_devices()
}

pub(crate) async fn start(
    device_id: &str,
    quality: CameraQuality,
) -> Result<CameraCapture, String> {
    let (width, height, events, handle) = platform::start(device_id, quality).await?;
    Ok(CameraCapture {
        width,
        height,
        events,
        _platform: handle,
    })
}

#[cfg(target_os = "linux")]
mod linux;

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
mod native {
    use std::{
        cmp::Reverse,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        thread,
        time::{Duration, Instant},
    };

    use nokhwa::{
        Camera, NokhwaError,
        buffer::Buffer,
        pixel_format::RgbAFormat,
        utils::{
            CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType,
            frame_formats,
        },
    };
    use tokio::sync::{mpsc as tokio_mpsc, oneshot};

    use super::{CameraEvent, CameraInfo, CameraQuality};
    use crate::screen_capture::{BgraFrame, scale_bgra_to_fit};

    const FPS: u32 = 30;

    pub(crate) struct CaptureHandle {
        stop: Arc<AtomicBool>,
    }

    impl Drop for CaptureHandle {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
        }
    }

    pub(crate) fn supported() -> bool {
        true
    }

    pub(crate) fn list_devices() -> Result<Vec<CameraInfo>, String> {
        let api = nokhwa::native_api_backend()
            .ok_or_else(|| "Camera access is not available on this platform yet.".to_string())?;
        let devices =
            nokhwa::query(api).map_err(|error| describe("Could not list cameras", &error))?;
        Ok(devices
            .into_iter()
            .filter_map(|device| {
                let id = device
                    .index()
                    .as_string()
                    .trim_matches('\0')
                    .trim()
                    .to_string();
                if id.is_empty() {
                    return None;
                }
                let name = device.human_name().trim_matches('\0').trim().to_string();
                Some(CameraInfo {
                    id,
                    name: if name.is_empty() {
                        "Camera".to_string()
                    } else {
                        name
                    },
                })
            })
            .collect())
    }

    pub(crate) async fn start(
        device_id: &str,
        quality: CameraQuality,
    ) -> Result<(u32, u32, tokio_mpsc::Receiver<CameraEvent>, CaptureHandle), String> {
        let index = device_id
            .parse::<u32>()
            .map_err(|_| "The selected camera is not available.".to_string())?;
        let devices = list_devices()?;
        if !devices.iter().any(|device| device.id.as_str() == device_id) {
            return Err("The selected camera is not available.".to_string());
        }
        #[cfg(target_os = "macos")]
        ensure_permission().await?;

        let (events, events_rx) = tokio_mpsc::channel(2);
        let (ready_tx, ready_rx) = oneshot::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        thread::Builder::new()
            .name("voice-camera-capture".into())
            .spawn(move || capture(index, quality, events, ready_tx, thread_stop))
            .map_err(|error| format!("Could not start camera capture: {error}"))?;
        match ready_rx.await {
            Ok(Ok(())) => Ok((
                quality.width(),
                quality.height(),
                events_rx,
                CaptureHandle { stop },
            )),
            Ok(Err(message)) => Err(message),
            Err(_) => Err("The camera capture thread stopped unexpectedly.".to_string()),
        }
    }

    fn capture(
        index: u32,
        quality: CameraQuality,
        events: tokio_mpsc::Sender<CameraEvent>,
        ready: oneshot::Sender<Result<(), String>>,
        stop: Arc<AtomicBool>,
    ) {
        let mut camera = match open_camera(index, quality) {
            Ok(camera) => camera,
            Err(message) => {
                let _ = ready.send(Err(message));
                return;
            }
        };
        if ready.send(Ok(())).is_err() {
            let _ = camera.stop_stream();
            return;
        }

        let mut rgba = Vec::new();
        let interval = Duration::from_micros(1_000_000 / u64::from(FPS));
        let mut next = Instant::now();
        let error = loop {
            if stop.load(Ordering::Acquire) {
                break None;
            }
            let buffer = match camera.frame() {
                Ok(buffer) => buffer,
                Err(error) => break Some(format!("The camera stopped: {error}")),
            };
            let frame = match frame_from_buffer(&buffer, quality, &mut rgba) {
                Ok(frame) => frame,
                Err(message) => break Some(message),
            };
            match events.try_send(CameraEvent::Frame(frame)) {
                Ok(()) => {}
                Err(tokio_mpsc::error::TrySendError::Full(_)) => {}
                Err(tokio_mpsc::error::TrySendError::Closed(_)) => break None,
            }
            next += interval;
            let now = Instant::now();
            if next > now {
                thread::sleep(next - now);
            } else if now.duration_since(next) > interval {
                next = now;
            }
        };

        let _ = camera.stop_stream();
        if let Some(message) = error {
            let _ = events.blocking_send(CameraEvent::Stopped(message));
        }
    }

    fn open_camera(index: u32, quality: CameraQuality) -> Result<Camera, String> {
        let mut camera = Camera::new(
            CameraIndex::Index(index),
            RequestedFormat::with_formats(
                RequestedFormatType::AbsoluteHighestFrameRate,
                frame_formats(),
            ),
        )
        .map_err(|error| describe("Could not open the selected camera", &error))?;
        configure_format(&mut camera, quality);
        camera
            .open_stream()
            .map_err(|error| describe("Could not start the selected camera", &error))?;
        Ok(camera)
    }

    fn configure_format(camera: &mut Camera, quality: CameraQuality) {
        let initial = camera.camera_format();
        if let Ok(formats) = available_formats(camera) {
            for format in rank_formats(formats, quality) {
                if camera.set_camera_requset(exact_request(format)).is_ok() {
                    return;
                }
            }
        }
        let _ = camera.set_camera_requset(exact_request(initial));
    }

    fn exact_request(format: CameraFormat) -> RequestedFormat<'static> {
        RequestedFormat::with_formats(RequestedFormatType::Exact(format), frame_formats())
    }

    fn available_formats(camera: &mut Camera) -> Result<Vec<CameraFormat>, NokhwaError> {
        #[cfg(target_os = "macos")]
        {
            let supported = camera.compatible_fourcc()?;
            if let Some(dummy) = frame_formats()
                .iter()
                .copied()
                .find(|format| !supported.contains(format))
            {
                // nokhwa's AVFoundation backend excludes the requested format
                // instead of returning it, so query a format the camera does
                // not advertise to reach every advertised resolution.
                let resolutions = camera.compatible_list_by_resolution(dummy)?;
                let mut formats = Vec::new();
                for format in supported {
                    for (&resolution, fps_list) in &resolutions {
                        for &fps in fps_list {
                            formats.push(CameraFormat::new(resolution, format, fps));
                        }
                    }
                }
                formats.sort();
                formats.dedup();
                return Ok(formats);
            }
        }
        camera.compatible_camera_formats()
    }

    fn rank_formats(mut formats: Vec<CameraFormat>, quality: CameraQuality) -> Vec<CameraFormat> {
        formats.sort();
        formats.dedup();
        let target_width = f64::from(quality.width());
        let target_height = f64::from(quality.height());
        formats.sort_by_key(|format| {
            let width = format.width().max(1);
            let height = format.height().max(1);
            let scale = (target_width / f64::from(width))
                .min(target_height / f64::from(height))
                .min(1.0);
            let out_width = (f64::from(width) * scale).round().clamp(1.0, target_width) as u64;
            let out_height = (f64::from(height) * scale)
                .round()
                .clamp(1.0, target_height) as u64;
            let coverage = out_width * out_height;
            let source_area = u64::from(format.width()) * u64::from(format.height());
            let fps = format.frame_rate();
            // Prefer the native frame rate closest to 30; on AVFoundation only
            // a format's maximum rate is accepted by nokhwa's format setter.
            let fps_rank = if fps >= FPS {
                (0u8, fps)
            } else {
                (1u8, u32::MAX - fps)
            };
            (
                Reverse(coverage),
                source_area,
                format_rank(format.format()),
                fps_rank,
                format.width(),
                format.height(),
            )
        });
        formats
    }

    fn format_rank(format: FrameFormat) -> u8 {
        match format {
            FrameFormat::NV12 => 0,
            FrameFormat::YUYV => 1,
            FrameFormat::RAWRGB => 2,
            FrameFormat::RAWBGR => 3,
            FrameFormat::MJPEG => 4,
            FrameFormat::GRAY => 5,
        }
    }

    fn frame_from_buffer(
        buffer: &Buffer,
        quality: CameraQuality,
        rgba: &mut Vec<u8>,
    ) -> Result<BgraFrame, String> {
        let resolution = buffer.resolution();
        let width = resolution.width();
        let height = resolution.height();
        if width == 0 || height == 0 {
            return Err("The camera produced an empty frame.".to_string());
        }
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| "The camera produced an oversized frame.".to_string())?;
        rgba.resize(len, 0);
        buffer
            .decode_image_to_buffer::<RgbAFormat>(rgba)
            .map_err(|error| format!("The camera produced an invalid frame: {error}"))?;
        rgba_to_bgra(rgba);
        let pixels = scale_bgra_to_fit(
            rgba,
            width,
            height,
            width as usize * 4,
            quality.width(),
            quality.height(),
        )
        .map_err(|_| "The camera frame could not be scaled.".to_string())?;
        Ok(BgraFrame {
            width: quality.width(),
            height: quality.height(),
            pixels,
        })
    }

    fn rgba_to_bgra(rgba: &mut [u8]) {
        for pixel in rgba.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
    }

    fn is_permission_error(message: &str) -> bool {
        let lower = message.to_ascii_lowercase();
        lower.contains("denied")
            || lower.contains("permission")
            || lower.contains("not authorized")
            || lower.contains("unauthorized")
            || lower.contains("access is denied")
    }

    fn permission_message() -> String {
        if cfg!(target_os = "macos") {
            "Camera access is blocked. Allow Voice in System Settings → Privacy & Security → Camera, then try again.".to_string()
        } else if cfg!(target_os = "windows") {
            "Camera access is blocked. Allow Voice in Settings → Privacy & security → Camera, then try again.".to_string()
        } else {
            "Camera access is blocked. Allow Voice to access the camera in your system permissions, then try again.".to_string()
        }
    }

    fn describe(prefix: &str, error: &impl std::fmt::Display) -> String {
        let message = error.to_string();
        if is_permission_error(&message) {
            permission_message()
        } else {
            format!("{prefix}: {message}")
        }
    }

    #[cfg(target_os = "macos")]
    async fn ensure_permission() -> Result<(), String> {
        let Some(receiver) = request_permission()? else {
            return Ok(());
        };
        match tokio::time::timeout(Duration::from_secs(60), receiver).await {
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false)) | Ok(Err(_)) => Err(permission_message()),
            Err(_) => Err(
                "Camera permission was not granted. Allow Voice in System Settings → Privacy & Security → Camera, then try again."
                    .to_string(),
            ),
        }
    }

    #[cfg(target_os = "macos")]
    fn request_permission() -> Result<Option<tokio::sync::oneshot::Receiver<bool>>, String> {
        use block2::RcBlock;
        use objc2::runtime::Bool;
        use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeVideo};

        let media_type = unsafe { AVMediaTypeVideo }
            .ok_or_else(|| "Camera access is not available on this platform yet.".to_string())?;
        let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(media_type) };
        if status == AVAuthorizationStatus::Authorized {
            return Ok(None);
        }
        if status == AVAuthorizationStatus::Denied || status == AVAuthorizationStatus::Restricted {
            return Err(permission_message());
        }
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let sender = std::sync::Mutex::new(Some(sender));
        let completion = RcBlock::new(move |granted: Bool| {
            if let Some(sender) = sender.lock().unwrap().take() {
                let _ = sender.send(granted.as_bool());
            }
        });
        unsafe {
            AVCaptureDevice::requestAccessForMediaType_completionHandler(media_type, &completion);
        }
        Ok(Some(receiver))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn quality_dimensions_match_presets() {
            assert_eq!(CameraQuality::default(), CameraQuality::P360);
            assert_eq!(
                (CameraQuality::P360.width(), CameraQuality::P360.height()),
                (640, 360)
            );
            assert_eq!(
                (CameraQuality::P720.width(), CameraQuality::P720.height()),
                (1280, 720)
            );
        }

        #[test]
        fn rgba_pixels_convert_to_bgra() {
            let mut pixels = [10, 20, 30, 255, 1, 2, 3, 255];
            rgba_to_bgra(&mut pixels);
            assert_eq!(pixels, [30, 20, 10, 255, 3, 2, 1, 255]);
        }

        #[tokio::test]
        #[ignore = "requires a camera device and granted camera permission"]
        async fn live_camera_produces_a_frame() {
            let devices = crate::camera_capture::list_devices().expect("camera devices");
            let device = devices.first().expect("a camera device").clone();
            let mut capture = crate::camera_capture::start(&device.id, CameraQuality::P360)
                .await
                .expect("camera start");
            let frame = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    match capture.events.recv().await {
                        Some(CameraEvent::Frame(frame)) => break frame,
                        Some(CameraEvent::Stopped(reason)) => panic!("capture stopped: {reason}"),
                        None => panic!("capture channel closed before a frame"),
                    }
                }
            })
            .await
            .expect("camera frame in time");
            assert_eq!((frame.width, frame.height), (640, 360));
            assert_eq!(frame.pixels.len(), (640 * 360 * 4) as usize);
            assert!(
                frame
                    .pixels
                    .chunks_exact(4)
                    .any(|pixel| pixel[0] != 0 || pixel[1] != 0 || pixel[2] != 0),
                "captured frame is blank"
            );
        }

        #[test]
        fn ranking_prefers_a_full_frame_at_capture_fps() {
            let formats = vec![
                CameraFormat::new_from(640, 480, FrameFormat::YUYV, 30),
                CameraFormat::new_from(1280, 720, FrameFormat::MJPEG, 30),
                CameraFormat::new_from(3840, 2160, FrameFormat::YUYV, 30),
                CameraFormat::new_from(1280, 720, FrameFormat::YUYV, 30),
            ];
            let ranked = rank_formats(formats, CameraQuality::P360);
            assert_eq!(
                ranked[0],
                CameraFormat::new_from(1280, 720, FrameFormat::YUYV, 30)
            );
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
mod other {
    use super::{CameraEvent, CameraInfo, CameraQuality};
    use tokio::sync::mpsc;

    const UNAVAILABLE: &str = "Camera access is not available on this platform yet.";

    pub(crate) struct CaptureHandle;

    pub(crate) fn supported() -> bool {
        false
    }

    pub(crate) fn list_devices() -> Result<Vec<CameraInfo>, String> {
        Err(UNAVAILABLE.to_string())
    }

    pub(crate) async fn start(
        _device_id: &str,
        _quality: CameraQuality,
    ) -> Result<(u32, u32, mpsc::Receiver<CameraEvent>, CaptureHandle), String> {
        Err(UNAVAILABLE.to_string())
    }
}
