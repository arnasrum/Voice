use super::{CaptureEvent, ScreenSource, ScreenSourceId};

pub(crate) const SUPPORTED: bool = false;

pub(crate) struct CaptureHandle;

pub(crate) async fn list_sources() -> Result<Vec<ScreenSource>, String> {
    Err("Screen sharing is not available on this platform yet.".into())
}

pub(crate) async fn start(
    _source: ScreenSource,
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
