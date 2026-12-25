use super::{CaptureEvent, ScreenQuality, ScreenSource, ScreenSourceId};

pub(crate) const USES_NATIVE_PICKER: bool = false;

pub(crate) fn supported() -> bool {
    false
}

pub(crate) fn cancel_native_picker() {}

pub(crate) fn discard_native_sources() {}

pub(crate) struct CaptureHandle;

pub(crate) async fn list_sources() -> Result<Vec<ScreenSource>, String> {
    Err("Screen sharing is not available on this platform yet.".into())
}

pub(crate) async fn start(
    _source: ScreenSource,
    _quality: ScreenQuality,
) -> Result<
    (
        u32,
        u32,
        tokio::sync::mpsc::Receiver<CaptureEvent>,
        CaptureHandle,
    ),
    String,
> {
    Err("Screen sharing is not available on this platform yet.".into())
}

pub(crate) async fn source_exists(_id: &ScreenSourceId) -> bool {
    false
}
