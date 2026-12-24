//! Platform seam for sharing the screen or a window.
//!
//! macOS uses ScreenCaptureKit. Other platforms will plug their own capture
//! implementation into `start`, behind the same bounded frame channel.

// The seam is exercised end to end by macOS capture today; other platforms
// compile against it while their capture/publish tickets are still open.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(target_os = "macos"))]
mod other;

#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(not(target_os = "macos"))]
use other as platform;

/// Upper bound for either captured dimension and the encoder target.
pub(crate) const MAX_WIDTH: u32 = 1920;
pub(crate) const MAX_HEIGHT: u32 = 1080;
pub(crate) const TARGET_FPS: u32 = 15;
pub(crate) const TARGET_BITRATE_KBPS: u32 = 3000;
/// Re-encode the last frame at least this often so a static share stays alive.
pub(crate) const KEEPALIVE: std::time::Duration = std::time::Duration::from_secs(2);
/// Check that a shared window/display still exists at this interval.
pub(crate) const SOURCE_CHECK: std::time::Duration = std::time::Duration::from_secs(2);
/// Bounded frames between the capture callback and the encoder.
pub(crate) const FRAME_QUEUE: usize = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ScreenSourceId {
    Display(u32),
    Window(u32),
}

#[derive(Clone, Debug)]
pub(crate) struct ScreenSource {
    pub(crate) id: ScreenSourceId,
    pub(crate) title: String,
    pub(crate) subtitle: String,
    pub(crate) is_main: bool,
}

impl ScreenSource {
    pub(crate) fn is_window(&self) -> bool {
        matches!(self.id, ScreenSourceId::Window(_))
    }
}

/// A scaled BGRA frame with tightly packed rows.
pub(crate) struct BgraFrame {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) pixels: Vec<u8>,
}

pub(crate) enum CaptureEvent {
    Frame(BgraFrame),
    Stopped(Option<String>),
}

pub(crate) struct Capture {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) events: tokio::sync::mpsc::Receiver<CaptureEvent>,
    _platform: platform::CaptureHandle,
}

pub(crate) fn supported() -> bool {
    platform::SUPPORTED
}

/// Fit a source into the encoder budget without upscaling, with even dimensions.
pub(crate) fn fit_dimensions(width: u32, height: u32) -> (u32, u32) {
    let (mut width, mut height) = (u64::from(width.max(1)), u64::from(height.max(1)));
    if width > u64::from(MAX_WIDTH) || height > u64::from(MAX_HEIGHT) {
        if width * u64::from(MAX_HEIGHT) > height * u64::from(MAX_WIDTH) {
            height = (height * u64::from(MAX_WIDTH) / width).max(1);
            width = u64::from(MAX_WIDTH);
        } else {
            width = (width * u64::from(MAX_HEIGHT) / height).max(1);
            height = u64::from(MAX_HEIGHT);
        }
    }
    let even = |value: u64| (value as u32).max(2) & !1;
    (even(width), even(height))
}

pub(crate) async fn list_sources() -> Result<Vec<ScreenSource>, String> {
    platform::list_sources().await
}

pub(crate) async fn start(source: ScreenSource) -> Result<Capture, String> {
    let (width, height, events, handle) = platform::start(source).await?;
    Ok(Capture {
        width,
        height,
        events,
        _platform: handle,
    })
}

pub(crate) async fn source_exists(id: &ScreenSourceId) -> bool {
    platform::source_exists(id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_dimensions_caps_and_keeps_even_sizes() {
        assert_eq!(fit_dimensions(3024, 1964), (1662, 1080));
        assert_eq!(fit_dimensions(2560, 1440), (1920, 1080));
        assert_eq!(fit_dimensions(800, 601), (800, 600));
        assert_eq!(fit_dimensions(64, 64), (64, 64));
        let (w, h) = fit_dimensions(1920, 1080);
        assert_eq!((w, h), (1920, 1080));
        assert!(w <= MAX_WIDTH && h <= MAX_HEIGHT);
        let (w, h) = fit_dimensions(4000, 100);
        assert!(w <= MAX_WIDTH && h <= MAX_HEIGHT && w % 2 == 0 && h % 2 == 0);
        assert!((f64::from(w) / f64::from(h) - 40.0).abs() < 0.2);
    }
}
