//! Platform seam for sharing the screen or a window.
//!
//! macOS uses ScreenCaptureKit, Windows uses Windows Graphics Capture, and
//! Linux uses the ScreenCast desktop portal with PipeWire. Other platforms
//! compile against the same seam.

// The seam is exercised end to end by macOS, Windows, and Linux capture; other
// platforms compile against it while their capture/publish tickets are still open.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod other;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
use other as platform;
#[cfg(target_os = "windows")]
use windows as platform;

/// Re-encode the last frame at least this often so a static share stays alive.
pub(crate) const KEEPALIVE: std::time::Duration = std::time::Duration::from_secs(2);
/// Check that a shared window/display still exists at this interval.
pub(crate) const SOURCE_CHECK: std::time::Duration = std::time::Duration::from_secs(2);
/// Bounded frames between the capture callback and the encoder.
pub(crate) const FRAME_QUEUE: usize = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ScreenResolution {
    #[default]
    P1080,
    P720,
    P480,
}

impl ScreenResolution {
    pub(crate) const ALL: [Self; 3] = [Self::P1080, Self::P720, Self::P480];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::P1080 => "1080p",
            Self::P720 => "720p",
            Self::P480 => "480p",
        }
    }

    pub(crate) fn dimensions(self) -> (u32, u32) {
        match self {
            Self::P1080 => (1920, 1080),
            Self::P720 => (1280, 720),
            Self::P480 => (854, 480),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ScreenFps {
    #[default]
    Fps15,
    Fps30,
}

impl ScreenFps {
    pub(crate) const ALL: [Self; 2] = [Self::Fps15, Self::Fps30];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Fps15 => "15 fps",
            Self::Fps30 => "30 fps",
        }
    }

    pub(crate) fn fps(self) -> u32 {
        match self {
            Self::Fps15 => 15,
            Self::Fps30 => 30,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ScreenQuality {
    pub(crate) resolution: ScreenResolution,
    pub(crate) fps: ScreenFps,
}

impl ScreenQuality {
    pub(crate) fn fps(self) -> u32 {
        self.fps.fps()
    }

    pub(crate) fn bitrate_kbps(self) -> u32 {
        match (self.resolution, self.fps) {
            (ScreenResolution::P480, ScreenFps::Fps15) => 500,
            (ScreenResolution::P480, ScreenFps::Fps30) => 750,
            (ScreenResolution::P720, ScreenFps::Fps15) => 900,
            (ScreenResolution::P720, ScreenFps::Fps30) => 1400,
            (ScreenResolution::P1080, ScreenFps::Fps15) => 1600,
            (ScreenResolution::P1080, ScreenFps::Fps30) => 2400,
        }
    }

    pub(crate) fn with_resolution(self, resolution: ScreenResolution) -> Self {
        Self { resolution, ..self }
    }

    pub(crate) fn with_fps(self, fps: ScreenFps) -> Self {
        Self { fps, ..self }
    }
}

pub(crate) fn frame_interval(fps: u32) -> std::time::Duration {
    std::time::Duration::from_micros(1_000_000 / u64::from(fps.max(1)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ScreenSourceId {
    Display(u32),
    Window(u32),
    /// A screen or window chosen in the Windows system picker.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    Native(u64),
}

/// Source pixel layout of a raw RGB video frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) enum RgbLayout {
    Bgrx,
    Bgra,
    Rgbx,
    Rgba,
}

#[derive(Clone, Debug, PartialEq, Eq)]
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

/// System audio captured alongside a screen share.
///
/// `samples` is interleaved stereo (`[L, R, L, R, ...]`) at `sample_rate` and
/// always has an even length.
pub(crate) struct AudioFrame {
    pub(crate) sample_rate: u32,
    pub(crate) samples: Vec<f32>,
}

/// Converts interleaved PCM with `channels` channels per frame into interleaved
/// stereo. Mono is duplicated; two or more channels keep the first two.
/// Incomplete trailing frames are dropped.
#[cfg_attr(any(target_os = "macos", target_os = "windows"), allow(dead_code))]
pub(crate) fn interleave_stereo(samples: &[f32], channels: usize) -> Vec<f32> {
    if channels == 0 {
        return Vec::new();
    }
    let frames = samples.len() / channels;
    let mut stereo = Vec::with_capacity(frames * 2);
    for frame in samples[..frames * channels].chunks_exact(channels) {
        if channels == 1 {
            stereo.extend_from_slice(&[frame[0], frame[0]]);
        } else {
            stereo.extend_from_slice(&frame[..2]);
        }
    }
    stereo
}

pub(crate) enum CaptureEvent {
    Frame(BgraFrame),
    Stopped(Option<String>),
}

pub(crate) struct Capture {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) events: tokio::sync::mpsc::Receiver<CaptureEvent>,
    pub(crate) audio: Option<tokio::sync::mpsc::Receiver<AudioFrame>>,
    _platform: platform::CaptureHandle,
}

pub(crate) fn supported() -> bool {
    platform::supported()
}

pub(crate) fn audio_supported() -> bool {
    platform::audio_supported()
}

/// Whether the platform supplies its own OS picker for choosing a source.
pub(crate) fn uses_native_picker() -> bool {
    platform::USES_NATIVE_PICKER
}

/// Dismisses an open native OS picker, if one is active.
pub(crate) fn cancel_native_picker() {
    platform::cancel_native_picker();
}

/// Releases a source that was selected but will not be started.
pub(crate) fn discard_native_sources() {
    platform::discard_native_sources();
}

/// Fit a source into the selected resolution cap without upscaling, with even dimensions.
pub(crate) fn fit_dimensions(width: u32, height: u32, resolution: ScreenResolution) -> (u32, u32) {
    let (max_width, max_height) = resolution.dimensions();
    let (mut width, mut height) = (u64::from(width.max(1)), u64::from(height.max(1)));
    if width > u64::from(max_width) || height > u64::from(max_height) {
        if width * u64::from(max_height) > height * u64::from(max_width) {
            height = (height * u64::from(max_width) / width).max(1);
            width = u64::from(max_width);
        } else {
            width = (width * u64::from(max_height) / height).max(1);
            height = u64::from(max_height);
        }
    }
    let even = |value: u64| (value as u32).max(2) & !1;
    (even(width), even(height))
}

pub(crate) async fn list_sources() -> Result<Vec<ScreenSource>, String> {
    platform::list_sources().await
}

pub(crate) async fn start(
    source: ScreenSource,
    quality: ScreenQuality,
    capture_audio: bool,
) -> Result<Capture, String> {
    let (width, height, events, audio, handle) =
        platform::start(source, quality, capture_audio).await?;
    Ok(Capture {
        width,
        height,
        events,
        audio,
        _platform: handle,
    })
}

pub(crate) async fn source_exists(id: &ScreenSourceId) -> bool {
    platform::source_exists(id).await
}

/// Converts padded RGBx/RGBA rows into tightly packed BGRA rows.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn rgb_rows_to_bgra(
    src: &[u8],
    width: u32,
    height: u32,
    row_pitch: usize,
) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("The shared screen produced an unexpected frame size.".into());
    }
    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| "The shared screen produced an unexpected frame layout.".to_owned())?;
    let needed = row_pitch
        .checked_mul(height as usize - 1)
        .and_then(|offset| offset.checked_add(row_bytes))
        .ok_or_else(|| "The shared screen produced an unexpected frame layout.".to_owned())?;
    if row_pitch < row_bytes || src.len() < needed {
        return Err("The shared screen produced an unexpected frame layout.".into());
    }
    let mut out = vec![0u8; row_bytes.saturating_mul(height as usize)];
    for y in 0..height as usize {
        let src_row = &src[y * row_pitch..y * row_pitch + row_bytes];
        let dst_row = &mut out[y * row_bytes..(y + 1) * row_bytes];
        for (dst, src) in dst_row.chunks_exact_mut(4).zip(src_row.chunks_exact(4)) {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = 255;
        }
    }
    Ok(out)
}

/// Scales tightly packed or padded BGRA rows into a fixed BGRA target frame,
/// preserving aspect ratio without upscaling and centering any padding.
#[cfg_attr(not(any(target_os = "linux", target_os = "windows")), allow(dead_code))]
pub(crate) fn scale_bgra_to_fit(
    src: &[u8],
    src_width: u32,
    src_height: u32,
    row_pitch: usize,
    dst_width: u32,
    dst_height: u32,
) -> Result<Vec<u8>, String> {
    if src_width == 0 || src_height == 0 || dst_width == 0 || dst_height == 0 {
        return Err("The shared screen produced an unexpected frame size.".into());
    }
    let src_w = src_width as usize;
    let src_h = src_height as usize;
    let dst_w = dst_width as usize;
    let dst_h = dst_height as usize;
    let src_row = src_w * 4;
    let needed = row_pitch
        .checked_mul(src_h - 1)
        .and_then(|offset| offset.checked_add(src_row))
        .ok_or_else(|| "The shared screen produced an unexpected frame layout.".to_owned())?;
    if row_pitch < src_row || src.len() < needed {
        return Err("The shared screen produced an unexpected frame layout.".into());
    }
    let mut out = vec![0u8; dst_w * dst_h * 4];
    for pixel in out.chunks_exact_mut(4) {
        pixel[3] = 255;
    }
    let scale = (dst_w as f64 / src_w as f64)
        .min(dst_h as f64 / src_h as f64)
        .min(1.0);
    let out_w = ((src_w as f64 * scale).round() as usize).clamp(1, dst_w);
    let out_h = ((src_h as f64 * scale).round() as usize).clamp(1, dst_h);
    let x_offset = (dst_w - out_w) / 2;
    let y_offset = (dst_h - out_h) / 2;
    if out_w == src_w && out_h == src_h {
        for y in 0..src_h {
            let src_start = y * row_pitch;
            let dst_start = ((y_offset + y) * dst_w + x_offset) * 4;
            out[dst_start..dst_start + src_row]
                .copy_from_slice(&src[src_start..src_start + src_row]);
            for pixel in out[dst_start..dst_start + src_row].chunks_exact_mut(4) {
                pixel[3] = 255;
            }
        }
        return Ok(out);
    }

    let step_x = src_w as f64 / out_w as f64;
    let step_y = src_h as f64 / out_h as f64;
    for dy in 0..out_h {
        let sy = ((dy as f64 + 0.5) * step_y - 0.5).clamp(0.0, (src_h - 1) as f64);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(src_h - 1);
        let fy = sy - y0 as f64;
        for dx in 0..out_w {
            let sx = ((dx as f64 + 0.5) * step_x - 0.5).clamp(0.0, (src_w - 1) as f64);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(src_w - 1);
            let fx = sx - x0 as f64;
            let sample = |x: usize, y: usize| -> (f64, f64, f64) {
                let offset = y * row_pitch + x * 4;
                (
                    f64::from(src[offset]),
                    f64::from(src[offset + 1]),
                    f64::from(src[offset + 2]),
                )
            };
            let (b00, g00, r00) = sample(x0, y0);
            let (b10, g10, r10) = sample(x1, y0);
            let (b01, g01, r01) = sample(x0, y1);
            let (b11, g11, r11) = sample(x1, y1);
            let w00 = (1.0 - fx) * (1.0 - fy);
            let w10 = fx * (1.0 - fy);
            let w01 = (1.0 - fx) * fy;
            let w11 = fx * fy;
            let b = b00 * w00 + b10 * w10 + b01 * w01 + b11 * w11;
            let g = g00 * w00 + g10 * w10 + g01 * w01 + g11 * w11;
            let r = r00 * w00 + r10 * w10 + r01 * w01 + r11 * w11;
            let dst = ((y_offset + dy) * dst_w + x_offset + dx) * 4;
            out[dst] = b.round().clamp(0.0, 255.0) as u8;
            out[dst + 1] = g.round().clamp(0.0, 255.0) as u8;
            out[dst + 2] = r.round().clamp(0.0, 255.0) as u8;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interleave_stereo_duplicates_mono_and_keeps_left_right() {
        assert_eq!(
            interleave_stereo(&[1.0, 2.0, 3.0], 1),
            [1.0, 1.0, 2.0, 2.0, 3.0, 3.0]
        );
        assert_eq!(
            interleave_stereo(&[1.0, 2.0, 3.0, 4.0], 2),
            [1.0, 2.0, 3.0, 4.0]
        );
        assert_eq!(
            interleave_stereo(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0], 4),
            [1.0, 2.0, 5.0, 6.0]
        );
        assert_eq!(interleave_stereo(&[], 2), Vec::<f32>::new());
        assert_eq!(interleave_stereo(&[1.0, 2.0, 3.0], 2), [1.0, 2.0]);
        assert_eq!(interleave_stereo(&[1.0, 2.0], 3), Vec::<f32>::new());
        assert_eq!(interleave_stereo(&[1.0, 2.0], 0), Vec::<f32>::new());
    }

    #[test]
    fn lowering_screen_quality_reduces_the_bandwidth_cap() {
        let mut previous = u32::MAX;
        for resolution in ScreenResolution::ALL {
            for fps in [ScreenFps::Fps30, ScreenFps::Fps15] {
                let next = ScreenQuality { resolution, fps }.bitrate_kbps();
                assert!(next < previous);
                previous = next;
            }
        }
    }

    #[test]
    fn rgb_rows_to_bgra_swaps_channels_and_ignores_padding() {
        let mut src = Vec::new();
        // Two rows of RGBx pixels with one padded word per row.
        src.extend_from_slice(&[10, 20, 30, 0, 40, 50, 60, 0, 0xAA, 0xAA, 0xAA, 0xAA]);
        src.extend_from_slice(&[70, 80, 90, 0, 100, 110, 120, 0, 0xBB, 0xBB, 0xBB, 0xBB]);
        let out = rgb_rows_to_bgra(&src, 2, 2, 12).unwrap();
        assert_eq!(
            out,
            vec![
                30, 20, 10, 255, 60, 50, 40, 255, 90, 80, 70, 255, 120, 110, 100, 255
            ]
        );
        assert!(rgb_rows_to_bgra(&src, 2, 2, 6).is_err());
        assert!(rgb_rows_to_bgra(&src[..10], 2, 2, 12).is_err());
        assert!(rgb_rows_to_bgra(&src, 0, 2, 12).is_err());
    }

    #[test]
    fn scale_bgra_to_fit_handles_padding_and_letterboxing() {
        // 2x2 solid orange BGRA with four bytes of row padding. Within a 4x4
        // target it stays at 1:1 (no upscaling) and is centered with black bars.
        let mut src = Vec::new();
        for _ in 0..2 {
            for _ in 0..2 {
                src.extend_from_slice(&[10, 20, 230, 0]);
            }
            src.extend_from_slice(&[0xAA; 4]);
        }
        let out = scale_bgra_to_fit(&src, 2, 2, 12, 4, 4).unwrap();
        assert_eq!(out.len(), 4 * 4 * 4);
        assert_eq!(&out[0..4], &[0, 0, 0, 255]);
        let center = ((1 * 4) + 1) * 4;
        assert_eq!(&out[center..center + 4], &[10, 20, 230, 255]);
        let lower = ((2 * 4) + 2) * 4;
        assert_eq!(&out[lower..lower + 4], &[10, 20, 230, 255]);
    }

    #[test]
    fn scale_bgra_to_fit_downscales_bilinear_and_rejects_bad_layouts() {
        let src = vec![
            255, 0, 0, 255, // blue
            0, 0, 255, 255, // red
            0, 255, 0, 255, // green
            255, 255, 255, 255, // white
        ];
        let out = scale_bgra_to_fit(&src, 2, 2, 8, 1, 1).unwrap();
        assert_eq!(out.len(), 4);
        assert!((out[0] as i32 - 127).abs() <= 1, "{out:?}");
        assert!((out[1] as i32 - 127).abs() <= 1, "{out:?}");
        assert!((out[2] as i32 - 127).abs() <= 1, "{out:?}");
        assert_eq!(out[3], 255);
        assert!(scale_bgra_to_fit(&src, 2, 2, 4, 1, 1).is_err());
        assert!(scale_bgra_to_fit(&src[..12], 2, 2, 8, 1, 1).is_err());
        assert!(scale_bgra_to_fit(&src, 2, 2, 8, 0, 1).is_err());
    }

    #[test]
    fn fit_dimensions_caps_and_keeps_even_sizes() {
        let full = ScreenResolution::P1080;
        assert_eq!(fit_dimensions(3024, 1964, full), (1662, 1080));
        assert_eq!(fit_dimensions(2560, 1440, full), (1920, 1080));
        assert_eq!(fit_dimensions(800, 601, full), (800, 600));
        assert_eq!(fit_dimensions(64, 64, full), (64, 64));
        let (w, h) = fit_dimensions(1920, 1080, full);
        assert_eq!((w, h), (1920, 1080));
        assert!(w <= 1920 && h <= 1080);
        let (w, h) = fit_dimensions(4000, 100, full);
        assert!(w <= 1920 && h <= 1080 && w % 2 == 0 && h % 2 == 0);
        assert!((f64::from(w) / f64::from(h) - 40.0).abs() < 0.2);
        assert_eq!(
            fit_dimensions(2560, 1440, ScreenResolution::P720),
            (1280, 720)
        );
        assert_eq!(
            fit_dimensions(3840, 2160, ScreenResolution::P480),
            (852, 480)
        );
        assert_eq!(fit_dimensions(320, 180, ScreenResolution::P480), (320, 180));
    }

    #[test]
    fn quality_defaults_and_updates_selected_presets() {
        let quality = ScreenQuality::default();
        assert_eq!(quality.resolution, ScreenResolution::P1080);
        assert_eq!(quality.fps(), 15);
        let custom = quality
            .with_resolution(ScreenResolution::P720)
            .with_fps(ScreenFps::Fps30);
        assert_eq!(custom.resolution, ScreenResolution::P720);
        assert_eq!(custom.fps(), 30);
        assert_eq!(frame_interval(30), std::time::Duration::from_micros(33_333));
    }
}
