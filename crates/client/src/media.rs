use std::{
    io::{Cursor, Read as _, Write as _},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use gpui::{Image, ImageFormat as GpuiImageFormat};
use image::ImageFormat as ImageCodecFormat;

const MAX_IMAGE_DIMENSION: u32 = 4096;
const MAX_IMAGE_ALLOC: u64 = 128 * 1024 * 1024;

pub(crate) trait AudioControl: Send {
    fn pause(&self);
    fn resume(&self);
    fn stop(&self);
    fn finished(&self) -> bool;
    fn take_error(&self) -> Option<String>;
    fn position(&self) -> Duration {
        Duration::ZERO
    }
    fn duration(&self) -> Option<Duration> {
        None
    }
    fn seek(&self, _position: Duration) {}
    fn set_volume(&self, _volume: f32) {}
}

enum AudioCommand {
    Pause,
    Resume,
    Stop,
    Seek(Duration),
    SetVolume(f32),
}

pub(crate) struct InlineAudio {
    commands: mpsc::Sender<AudioCommand>,
    finished: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    position_ms: Arc<AtomicU64>,
    duration_ms: Arc<AtomicU64>,
}

impl AudioControl for InlineAudio {
    fn pause(&self) {
        let _ = self.commands.send(AudioCommand::Pause);
    }

    fn resume(&self) {
        let _ = self.commands.send(AudioCommand::Resume);
    }

    fn stop(&self) {
        let _ = self.commands.send(AudioCommand::Stop);
    }

    fn finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    fn take_error(&self) -> Option<String> {
        self.error.lock().unwrap().take()
    }

    fn position(&self) -> Duration {
        Duration::from_millis(self.position_ms.load(Ordering::Acquire))
    }

    fn duration(&self) -> Option<Duration> {
        let duration = self.duration_ms.load(Ordering::Acquire);
        (duration > 0).then(|| Duration::from_millis(duration))
    }

    fn seek(&self, position: Duration) {
        self.position_ms
            .store(position.as_millis() as u64, Ordering::Release);
        let _ = self.commands.send(AudioCommand::Seek(position));
    }

    fn set_volume(&self, volume: f32) {
        let _ = self.commands.send(AudioCommand::SetVolume(volume));
    }
}

impl Drop for InlineAudio {
    fn drop(&mut self) {
        let _ = self.commands.send(AudioCommand::Stop);
    }
}

/// Decode and play attachment audio on a dedicated thread. Decoding and output
/// device access stay off the UI thread; the controller only sends commands.
pub(crate) fn start_inline_audio(
    bytes: Vec<u8>,
    volume: f32,
) -> Result<Box<dyn AudioControl>, String> {
    let (commands, command_rx) = mpsc::channel();
    let finished = Arc::new(AtomicBool::new(false));
    let worker_finished = Arc::clone(&finished);
    let error = Arc::new(Mutex::new(None));
    let worker_error = Arc::clone(&error);
    let position_ms = Arc::new(AtomicU64::new(0));
    let worker_position = Arc::clone(&position_ms);
    let duration_ms = Arc::new(AtomicU64::new(0));
    let worker_duration = Arc::clone(&duration_ms);
    thread::Builder::new()
        .name("voice-inline-audio".into())
        .spawn(move || {
            let outcome = (|| -> Result<(), String> {
                use rodio::Source as _;

                let (stream, handle) = rodio::OutputStream::try_default()
                    .map_err(|error| format!("Could not open the audio output: {error}"))?;
                let decoder = rodio::Decoder::new(Cursor::new(bytes))
                    .map_err(|error| format!("Could not play this audio: {error}"))?;
                if let Some(duration) = decoder.total_duration() {
                    worker_duration.store(duration.as_millis() as u64, Ordering::Release);
                }
                let player = rodio::Sink::try_new(&handle)
                    .map_err(|error| format!("Could not play this audio: {error}"))?;
                player.set_volume(volume);
                player.append(decoder);
                while !player.empty() {
                    worker_position.store(player.get_pos().as_millis() as u64, Ordering::Release);
                    match command_rx.recv_timeout(Duration::from_millis(40)) {
                        Ok(AudioCommand::Pause) => player.pause(),
                        Ok(AudioCommand::Resume) => player.play(),
                        Ok(AudioCommand::Stop) => {
                            player.stop();
                            break;
                        }
                        Ok(AudioCommand::Seek(position)) => {
                            let _ = player.try_seek(position);
                            worker_position.store(position.as_millis() as u64, Ordering::Release);
                        }
                        Ok(AudioCommand::SetVolume(volume)) => {
                            player.set_volume(volume.clamp(0.0, 1.0));
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            player.stop();
                            break;
                        }
                    }
                }
                drop(player);
                drop(stream);
                Ok(())
            })();
            if let Err(error) = outcome {
                *worker_error.lock().unwrap() = Some(error);
            }
            worker_finished.store(true, Ordering::Release);
        })
        .map_err(|error| format!("Could not start audio playback: {error}"))?;
    Ok(Box::new(InlineAudio {
        commands,
        finished,
        error,
        position_ms,
        duration_ms,
    }) as Box<dyn AudioControl>)
}

pub(crate) struct TempVideoFile {
    file: tempfile::NamedTempFile,
}

impl TempVideoFile {
    pub(crate) fn create(bytes: &[u8], media_type: &str, directory: &Path) -> Result<Self, String> {
        let extension = match media_type {
            "video/mp4" => "mp4",
            "video/webm" => "webm",
            _ => return Err("That video type is not supported.".to_owned()),
        };
        crate::private_fs::create_private_dir(directory)
            .map_err(|error| format!("Could not create a temporary video file: {error}"))?;
        let mut file = tempfile::Builder::new()
            .prefix("voice-video-")
            .suffix(&format!(".{extension}"))
            .tempfile_in(directory)
            .map_err(|error| format!("Could not create a temporary video file: {error}"))?;
        file.write_all(bytes)
            .and_then(|()| file.flush())
            .map_err(|error| format!("Could not write the temporary video file: {error}"))?;
        Ok(Self { file })
    }

    pub(crate) fn path(&self) -> &Path {
        self.file.path()
    }
}

/// Per-profile directory for temporary video files. The profile lock ensures
/// cleanup only touches files owned by this profile.
pub(crate) fn video_temp_dir(profile_dir: &Path) -> PathBuf {
    profile_dir.join("video-temp")
}

/// Remove video temp files left behind by a previous process. This runs at
/// startup before any playback creates a new file.
pub(crate) fn cleanup_stale_video_files(directory: &Path) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("voice-video-")
        {
            let path = entry.path();
            if path.is_dir() {
                let _ = std::fs::remove_dir_all(path);
            } else {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

pub(crate) fn validate_video_bytes(media_type: &str, bytes: &[u8]) -> Result<(), String> {
    let is_mp4 = bytes.len() >= 12
        && &bytes[4..8] == b"ftyp"
        && matches!(
            &bytes[8..12],
            b"isom"
                | b"iso2"
                | b"iso3"
                | b"iso4"
                | b"iso5"
                | b"iso6"
                | b"mp41"
                | b"mp42"
                | b"avc1"
                | b"dash"
                | b"M4V "
                | b"M4VH"
                | b"M4VP"
                | b"MSNV"
                | b"NDAS"
                | b"NDSC"
                | b"NDSH"
                | b"NDSM"
                | b"NDSP"
                | b"NDSS"
                | b"NDXC"
                | b"NDXH"
                | b"NDXM"
                | b"NDXP"
                | b"NDXS"
                | b"f4v "
        );
    let is_webm = bytes.starts_with(b"\x1a\x45\xdf\xa3")
        && bytes[..bytes.len().min(64)]
            .windows(4)
            .any(|window| window == b"webm");
    let valid = match media_type {
        "video/mp4" => is_mp4,
        "video/webm" => is_webm,
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err("That video could not be read.".to_owned())
    }
}

#[derive(Clone, Default)]
pub(crate) struct OpenVideo {
    error: Arc<Mutex<Option<String>>>,
}

impl OpenVideo {
    pub(crate) fn take_error(&self) -> Option<String> {
        self.error.lock().unwrap().take()
    }

    #[cfg(test)]
    pub(crate) fn errored(message: impl Into<String>) -> Self {
        let handle = Self::default();
        *handle.error.lock().unwrap() = Some(message.into());
        handle
    }
}

// `open` and `xdg-open` can return before the external player reads the file,
// so launched videos stay alive until this process exits and are removed by
// `cleanup_stale_video_files` on the next launch.
static LAUNCHED_VIDEOS: Mutex<Vec<Arc<TempVideoFile>>> = Mutex::new(Vec::new());

fn retain_launched_video(keep: Arc<TempVideoFile>) {
    if let Ok(mut launched) = LAUNCHED_VIDEOS.lock()
        && !launched.iter().any(|held| Arc::ptr_eq(held, &keep))
    {
        launched.push(keep);
    }
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn open_video_file(path: &Path, keep: Arc<TempVideoFile>) -> Result<OpenVideo, String> {
    let mut command = if cfg!(target_os = "macos") {
        let mut command = std::process::Command::new("open");
        command.arg(path);
        command
    } else {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(path);
        command
    };
    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not open the default video player: {error}"))?;
    retain_launched_video(Arc::clone(&keep));
    let error = Arc::new(Mutex::new(None));
    let watcher_error = Arc::clone(&error);
    thread::Builder::new()
        .name("voice-video-player".into())
        .spawn(move || {
            let result = child.wait();
            drop(keep);
            match result {
                Ok(status) if !status.success() => {
                    *watcher_error.lock().unwrap() =
                        Some(format!("The default video player failed: {status}."));
                }
                Err(error) => {
                    *watcher_error.lock().unwrap() = Some(format!(
                        "Could not monitor the default video player: {error}."
                    ));
                }
                _ => {}
            }
        })
        .map_err(|error| format!("Could not monitor the default video player: {error}"))?;
    Ok(OpenVideo { error })
}

#[cfg(target_os = "windows")]
pub(crate) fn open_video_file(path: &Path, keep: Arc<TempVideoFile>) -> Result<OpenVideo, String> {
    open::that_detached(path)
        .map_err(|error| format!("Could not open the default video player: {error}"))?;
    // shortcut: ShellExecuteExW gives no process handle, so Windows retains
    // launched video temps until exit; startup cleanup removes them next run.
    retain_launched_video(keep);
    Ok(OpenVideo::default())
}

pub(crate) fn read_attachment_file(path: &Path, max_bytes: u64) -> Result<Vec<u8>, String> {
    let unreadable = || "Could not read the selected file.".to_owned();
    let metadata = std::fs::symlink_metadata(path).map_err(|_| unreadable())?;
    if !metadata.file_type().is_file() {
        return Err("Choose a regular file.".to_owned());
    }
    if metadata.len() > max_bytes {
        return Err(format!(
            "That file is too large ({} limit).",
            format_size(max_bytes)
        ));
    }
    let file = std::fs::File::open(path).map_err(|_| unreadable())?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| unreadable())?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!(
            "That file is too large ({} limit).",
            format_size(max_bytes)
        ));
    }
    if bytes.is_empty() {
        return Err("The selected file is empty.".to_owned());
    }
    Ok(bytes)
}

pub(crate) fn format_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * 1024;
    if bytes < KIB {
        format!("{bytes} B")
    } else if bytes < MIB {
        let value = bytes as f64 / KIB as f64;
        if bytes % KIB == 0 {
            format!("{:.0} KiB", value)
        } else {
            format!("{value:.1} KiB")
        }
    } else {
        let value = bytes as f64 / MIB as f64;
        if bytes % MIB == 0 {
            format!("{:.0} MiB", value)
        } else {
            format!("{value:.1} MiB")
        }
    }
}

pub(crate) fn attachment_content_type(name: &str, bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png";
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return "image/jpeg";
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp";
    }
    if bytes.starts_with(b"PK\x03\x04")
        || bytes.starts_with(b"PK\x05\x06")
        || bytes.starts_with(b"PK\x06\x06")
        || bytes.starts_with(b"PK\x07\x08")
    {
        return "application/zip";
    }
    if bytes.starts_with(b"OggS") {
        return "audio/ogg";
    }
    if bytes.starts_with(b"ID3")
        || (bytes.len() >= 2 && bytes[0] == 0xff && (bytes[1] & 0xe0) == 0xe0)
    {
        return "audio/mpeg";
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return "audio/wav";
    }
    if bytes.starts_with(b"fLaC") {
        return "audio/flac";
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return "video/mp4";
    }
    if bytes.starts_with(b"\x1a\x45\xdf\xa3") {
        return "video/webm";
    }
    let extension = Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("ogg" | "oga") => "audio/ogg",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("flac") => "audio/flac",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        _ => "application/octet-stream",
    }
}

pub(crate) fn attachment_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let reader = image::ImageReader::with_format(Cursor::new(bytes), ImageCodecFormat::Png);
    let (width, height) = reader.into_dimensions().ok()?;
    (width > 0 && height > 0).then_some((width, height))
}

/// Validate PNG bytes and dimension bounds before handing them to GPUI's
/// image renderer, so malformed or oversized downloads become placeholders.
pub(crate) fn decode_attachment_image(bytes: &[u8]) -> Result<Arc<Image>, String> {
    let invalid = || "That image could not be read.".to_owned();
    let (width, height) = attachment_image_dimensions(bytes).ok_or_else(invalid)?;
    if width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION {
        return Err("That image is too large.".to_owned());
    }
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), ImageCodecFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_IMAGE_ALLOC);
    reader.limits(limits);
    reader.decode().map_err(|_| invalid())?;
    Ok(Arc::new(Image::from_bytes(
        GpuiImageFormat::Png,
        bytes.to_vec(),
    )))
}

pub(crate) fn attachment_file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("attachment")
        .chars()
        .take(200)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_mp4() -> Vec<u8> {
        b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00".to_vec()
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba([1, 2, 3, 255]));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn attachment_file_reader_rejects_empty_large_nonregular_and_symlink_files() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("small.bin");
        std::fs::write(&small, b"abc").unwrap();
        assert_eq!(read_attachment_file(&small, 3).unwrap(), b"abc");
        assert!(
            read_attachment_file(&small, 2)
                .unwrap_err()
                .contains("too large")
        );

        let empty = dir.path().join("empty.bin");
        std::fs::write(&empty, b"").unwrap();
        assert!(
            read_attachment_file(&empty, 10)
                .unwrap_err()
                .contains("empty")
        );
        assert!(
            read_attachment_file(dir.path(), 10)
                .unwrap_err()
                .contains("regular")
        );

        #[cfg(unix)]
        {
            let link = dir.path().join("link.bin");
            std::os::unix::fs::symlink(&small, &link).unwrap();
            assert!(
                read_attachment_file(&link, 10)
                    .unwrap_err()
                    .contains("regular")
            );
        }
        assert_eq!(attachment_file_name(&small), "small.bin");
        assert_eq!(
            attachment_file_name(&dir.path().join("bad\nname.txt")),
            "bad\nname.txt"
        );
    }

    #[test]
    fn content_types_use_signatures_then_extension_and_sizes_are_readable() {
        assert_eq!(attachment_content_type("x.bin", &png(1, 1)), "image/png");
        assert_eq!(
            attachment_content_type("song.mp3", b"ID3data"),
            "audio/mpeg"
        );
        assert_eq!(
            attachment_content_type("clip.webm", b"\x1a\x45\xdf\xa3"),
            "video/webm"
        );
        assert_eq!(
            attachment_content_type("photo.webp", b"not magic"),
            "image/webp"
        );
        assert_eq!(
            attachment_content_type("archive.zip", b"PK\x03\x04payload"),
            "application/zip"
        );
        assert_eq!(
            attachment_content_type("empty.zip", b"PK\x05\x06\0\0"),
            "application/zip"
        );
        assert_eq!(
            attachment_content_type("unknown", b"data"),
            "application/octet-stream"
        );
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1024), "1 KiB");
        assert_eq!(format_size(1536), "1.5 KiB");
        assert_eq!(format_size(8 * 1024 * 1024), "8 MiB");
    }

    #[test]
    fn decoded_images_are_bounded_and_corrupt_bytes_fail() {
        assert!(decode_attachment_image(&png(3, 2)).is_ok());
        assert!(decode_attachment_image(b"not a png").is_err());
        let corrupt = png(2, 2);
        assert!(decode_attachment_image(&corrupt[..corrupt.len() / 2]).is_err());
        assert!(decode_attachment_image(&png(4097, 1)).is_err());
    }

    #[test]
    fn temporary_video_files_are_removed_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let temp = TempVideoFile::create(b"video-bytes", "video/mp4", dir.path()).unwrap();
        let path = temp.path().to_path_buf();
        assert_eq!(std::fs::read(&path).unwrap(), b"video-bytes");
        assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("mp4"));
        drop(temp);
        assert!(!path.exists());
        let shared =
            Arc::new(TempVideoFile::create(b"shared-bytes", "video/mp4", dir.path()).unwrap());
        let shared_path = shared.path().to_path_buf();
        let keeper = Arc::clone(&shared);
        drop(shared);
        assert!(shared_path.exists(), "keeper must keep the temp file alive");
        drop(keeper);
        assert!(!shared_path.exists());
        let webm = TempVideoFile::create(b"webm-bytes", "video/webm", dir.path()).unwrap();
        assert_eq!(
            webm.path().extension().and_then(|ext| ext.to_str()),
            Some("webm")
        );
        assert!(TempVideoFile::create(b"x", "video/quicktime", dir.path()).is_err());
    }

    #[test]
    fn launched_video_temp_files_are_retained_until_exit() {
        let dir = tempfile::tempdir().unwrap();
        let temp = Arc::new(TempVideoFile::create(b"video", "video/mp4", dir.path()).unwrap());
        let path = temp.path().to_path_buf();
        retain_launched_video(Arc::clone(&temp));
        drop(temp);
        assert!(
            path.exists(),
            "the launched player must keep the file alive"
        );
        LAUNCHED_VIDEOS.lock().unwrap().clear();
        assert!(!path.exists());
    }

    #[test]
    fn stale_video_temp_files_are_cleaned_at_startup() {
        let dir = tempfile::tempdir().unwrap();
        let stale = dir.path().join("voice-video-old.mp4");
        let other = dir.path().join("keep-me.txt");
        std::fs::write(&stale, b"old").unwrap();
        std::fs::write(&other, b"keep").unwrap();
        cleanup_stale_video_files(dir.path());
        assert!(!stale.exists());
        assert!(other.exists());
    }

    #[test]
    fn video_bytes_validate_by_declared_magic_and_containers() {
        let mp4 = valid_mp4();
        assert!(validate_video_bytes("video/mp4", &mp4).is_ok());
        assert!(validate_video_bytes("video/webm", &mp4).is_err());
        assert!(validate_video_bytes("video/mp4", b"not mp4").is_err());
        assert!(validate_video_bytes("video/mp4", b"\x00\x00\x00\x18ftypM4A ").is_err());
        let webm = b"\x1a\x45\xdf\xa3\x87\x42\x82\x84webm";
        assert!(validate_video_bytes("video/webm", webm).is_ok());
        assert!(validate_video_bytes("video/webm", b"\x1a\x45\xdf\xa3not-video").is_err());
        assert!(validate_video_bytes("video/quicktime", &mp4).is_err());
    }
}
