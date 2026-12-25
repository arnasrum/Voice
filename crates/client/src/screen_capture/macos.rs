//! ScreenCaptureKit capture of one display or window, scaled to the encoder budget.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use block2::RcBlock;
use futures_channel::oneshot;
use objc2::{
    AnyThread, DefinedClass, define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_core_graphics::CGMainDisplayID;
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamDelegate, SCStreamOutput, SCStreamOutputType, SCWindow,
};

use super::{
    BgraFrame, CaptureEvent, FRAME_QUEUE, ScreenQuality, ScreenSource, ScreenSourceId,
    fit_dimensions,
};

pub(crate) const USES_NATIVE_PICKER: bool = false;

pub(crate) fn supported() -> bool {
    true
}

pub(crate) fn cancel_native_picker() {}

pub(crate) fn discard_native_sources() {}
const BGRA: u32 = 0x4247_5241;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MIN_WINDOW_SIDE: f64 = 80.0;
const DECLINED: isize = -3801;

pub(crate) struct CaptureHandle {
    stream: Retained<SCStream>,
    output: Retained<StreamOutput>,
    _delegate: Retained<StreamDelegate>,
}

// ScreenCaptureKit stream objects are not main-thread bound and only retain
// immutable configuration; our output/delegate use thread-safe channels.
unsafe impl Send for CaptureHandle {}
unsafe impl Sync for CaptureHandle {}

impl Drop for CaptureHandle {
    fn drop(&mut self) {
        unsafe {
            let output = ProtocolObject::from_ref(&*self.output);
            let _ = self
                .stream
                .removeStreamOutput_type_error(output, SCStreamOutputType::Screen);
            self.stream.stopCaptureWithCompletionHandler(None);
        }
    }
}

fn permission_message() -> String {
    "Screen sharing is blocked. Allow Voice in System Settings → Privacy & Security → Screen & System Audio Recording, then try again.".into()
}

fn describe_error(error: &NSError) -> String {
    let description = error.localizedDescription().to_string();
    let lower = description.to_lowercase();
    if error.code() == DECLINED
        || lower.contains("declined")
        || lower.contains("denied")
        || lower.contains("permission")
        || lower.contains("not authorized")
    {
        return permission_message();
    }
    format!("Screen sharing failed: {description}")
}

fn fetch_content<F>(handler: F)
where
    F: FnOnce(*mut SCShareableContent, *mut NSError) + Send + 'static,
{
    let handler = Mutex::new(Some(handler));
    let block = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            if let Some(handler) = handler.lock().unwrap().take() {
                handler(content, error);
            }
        },
    );
    unsafe {
        // Include off-screen windows so a minimized/covered shared window isn't
        // mistaken for a closed one; the source picker filters to on-screen windows.
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            true,
            false,
            &block,
        );
    }
}

fn map_sources(content: &SCShareableContent) -> Vec<ScreenSource> {
    let main_display = CGMainDisplayID();
    let displays = unsafe { content.displays() };
    let mut sources: Vec<ScreenSource> = displays
        .iter()
        .enumerate()
        .map(|(index, display)| {
            let id = unsafe { display.displayID() };
            let main = id == main_display;
            ScreenSource {
                id: ScreenSourceId::Display(id),
                title: if main {
                    "Main display".into()
                } else {
                    format!("Display {} ({id})", index + 1)
                },
                subtitle: "Display".into(),
                is_main: main,
            }
        })
        .collect();
    sources.sort_by_key(|source| !source.is_main);

    let own_pid = std::process::id() as i32;
    let mut windows: Vec<ScreenSource> = unsafe { content.windows() }
        .iter()
        .filter_map(|window| {
            let (id, frame, title, layer, on_screen) = unsafe {
                (
                    window.windowID(),
                    window.frame(),
                    window.title()?,
                    window.windowLayer(),
                    window.isOnScreen(),
                )
            };
            if !on_screen || layer != 0 {
                return None;
            }
            let title = title.to_string();
            let (app_name, pid) = unsafe { window.owningApplication() }
                .map(|app| {
                    (unsafe { app.applicationName() }.to_string(), unsafe {
                        app.processID()
                    })
                })
                .unwrap_or_default();
            if title.trim().is_empty()
                || pid == own_pid
                || frame.size.width < MIN_WINDOW_SIDE
                || frame.size.height < MIN_WINDOW_SIDE
            {
                return None;
            }
            Some(ScreenSource {
                id: ScreenSourceId::Window(id),
                title: title.trim().to_owned(),
                subtitle: if app_name.is_empty() {
                    "Window".into()
                } else {
                    app_name
                },
                is_main: false,
            })
        })
        .collect();
    windows.sort_by(|a, b| {
        a.subtitle
            .to_lowercase()
            .cmp(&b.subtitle.to_lowercase())
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
    });
    sources.extend(windows);
    sources
}

pub(crate) async fn list_sources() -> Result<Vec<ScreenSource>, String> {
    let (tx, rx) = oneshot::channel();
    let tx = Arc::new(Mutex::new(Some(tx)));
    fetch_content(move |content, error| {
        let Some(tx) = tx.lock().unwrap().take() else {
            return;
        };
        let result = if let Some(error) = unsafe { error.as_ref() } {
            Err(describe_error(error))
        } else if let Some(content) = unsafe { content.as_ref() } {
            Ok(map_sources(content))
        } else {
            Err("Screen sharing returned no screens or windows.".into())
        };
        let _ = tx.send(result);
    });
    tokio::time::timeout(REQUEST_TIMEOUT, rx)
        .await
        .map_err(|_| "Screen sharing did not respond. Try again.".to_owned())?
        .map_err(|_| "Screen sharing was canceled.".to_owned())?
}

pub(crate) async fn source_exists(id: &ScreenSourceId) -> bool {
    let id = id.clone();
    let (tx, rx) = oneshot::channel();
    let tx = Arc::new(Mutex::new(Some(tx)));
    fetch_content(move |content, error| {
        let Some(tx) = tx.lock().unwrap().take() else {
            return;
        };
        let exists = unsafe { error.as_ref() }.is_none()
            && unsafe { content.as_ref() }.is_some_and(|content| match &id {
                ScreenSourceId::Display(id) => unsafe { content.displays() }
                    .iter()
                    .any(|display| unsafe { display.displayID() } == *id),
                ScreenSourceId::Window(id) => unsafe { content.windows() }
                    .iter()
                    .any(|window| unsafe { window.windowID() } == *id),
                ScreenSourceId::Native(_) => false,
            });
        let _ = tx.send(exists);
    });
    tokio::time::timeout(REQUEST_TIMEOUT, rx)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(false)
}

pub(crate) async fn start(
    source: ScreenSource,
    quality: ScreenQuality,
) -> Result<
    (
        u32,
        u32,
        tokio::sync::mpsc::Receiver<CaptureEvent>,
        CaptureHandle,
    ),
    String,
> {
    let (tx, rx) = oneshot::channel();
    let tx = Arc::new(Mutex::new(Some(tx)));
    fetch_content(move |content, error| {
        let Some(tx) = tx.lock().unwrap().take() else {
            return;
        };
        let result = if let Some(error) = unsafe { error.as_ref() } {
            Err(describe_error(error))
        } else if let Some(content) = unsafe { content.as_ref() } {
            build_capture(content, &source, quality)
        } else {
            Err("Screen sharing returned no screens or windows.".into())
        };
        let _ = tx.send(result);
    });
    let (width, height, events, handle) = tokio::time::timeout(REQUEST_TIMEOUT, rx)
        .await
        .map_err(|_| "Screen sharing did not respond. Try again.".to_owned())?
        .map_err(|_| "Screen sharing was canceled.".to_owned())??;

    let start_rx = {
        let (started, start_rx) = oneshot::channel();
        let started = Arc::new(Mutex::new(Some(started)));
        let handler = RcBlock::new(move |error: *mut NSError| {
            let Some(started) = started.lock().unwrap().take() else {
                return;
            };
            let result = match unsafe { error.as_ref() } {
                Some(error) => Err(describe_error(error)),
                None => Ok(()),
            };
            let _ = started.send(result);
        });
        unsafe {
            handle
                .stream
                .startCaptureWithCompletionHandler(Some(&handler))
        };
        start_rx
    };
    match tokio::time::timeout(REQUEST_TIMEOUT, start_rx)
        .await
        .map_err(|_| "Screen capture did not start in time. Try again.".to_owned())?
    {
        Ok(Ok(())) => Ok((width, height, events, handle)),
        Ok(Err(error)) => Err(error),
        Err(_) => Err("Screen capture was canceled.".into()),
    }
}

fn build_capture(
    content: &SCShareableContent,
    source: &ScreenSource,
    quality: ScreenQuality,
) -> Result<
    (
        u32,
        u32,
        tokio::sync::mpsc::Receiver<CaptureEvent>,
        CaptureHandle,
    ),
    String,
> {
    let filter = match &source.id {
        ScreenSourceId::Display(id) => {
            let display: Retained<SCDisplay> = unsafe { content.displays() }
                .iter()
                .find(|display| unsafe { display.displayID() } == *id)
                .ok_or_else(|| "That display is no longer available.".to_owned())?;
            unsafe {
                SCContentFilter::initWithDisplay_excludingWindows(
                    SCContentFilter::alloc(),
                    &display,
                    &NSArray::new(),
                )
            }
        }
        ScreenSourceId::Native(_) => {
            return Err("That screen or window is no longer available.".into());
        }
        ScreenSourceId::Window(id) => {
            let window: Retained<SCWindow> = unsafe { content.windows() }
                .iter()
                .find(|window| unsafe { window.windowID() } == *id)
                .ok_or_else(|| "That window is no longer available.".to_owned())?;
            unsafe {
                SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), &window)
            }
        }
    };
    let rect = unsafe { filter.contentRect() };
    let scale = f64::from(unsafe { filter.pointPixelScale() });
    let native_width = rect.size.width * scale;
    let native_height = rect.size.height * scale;
    if native_width < 2.0 || native_height < 2.0 {
        return Err("That screen or window is too small to share.".into());
    }
    let (width, height) = fit_dimensions(
        native_width.round() as u32,
        native_height.round() as u32,
        quality.resolution,
    );
    let (max_width, max_height) = quality.resolution.dimensions();
    debug_assert!(width <= max_width && height <= max_height);

    let config = unsafe { SCStreamConfiguration::new() };
    unsafe {
        config.setWidth(width as usize);
        config.setHeight(height as usize);
        config.setPixelFormat(BGRA);
        config.setMinimumFrameInterval(CMTime {
            value: 1,
            timescale: quality.fps() as i32,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        });
        config.setScalesToFit(true);
        config.setPreservesAspectRatio(true);
        config.setShowsCursor(true);
        config.setCapturesAudio(false);
        config.setQueueDepth(5);
    }

    let (events_tx, events_rx) = tokio::sync::mpsc::channel(FRAME_QUEUE);
    let output = StreamOutput::new(events_tx.clone(), width, height);
    let delegate = StreamDelegate::new(events_tx);
    let stream = unsafe {
        SCStream::initWithFilter_configuration_delegate(
            SCStream::alloc(),
            &filter,
            &config,
            Some(ProtocolObject::from_ref(&*delegate)),
        )
    };
    unsafe {
        stream
            .addStreamOutput_type_sampleHandlerQueue_error(
                ProtocolObject::from_ref(&*output),
                SCStreamOutputType::Screen,
                None,
            )
            .map_err(|error| describe_error(&error))?;
    }
    Ok((
        width,
        height,
        events_rx,
        CaptureHandle {
            stream,
            output,
            _delegate: delegate,
        },
    ))
}

struct OutputIvars {
    events: tokio::sync::mpsc::Sender<CaptureEvent>,
    width: u32,
    height: u32,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements; ivars are managed by define_class!.
    #[unsafe(super(NSObject))]
    #[ivars = OutputIvars]
    struct StreamOutput;

    unsafe impl NSObjectProtocol for StreamOutput {}

    unsafe impl SCStreamOutput for StreamOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn stream_did_output_sample_buffer(
            &self,
            _stream: &SCStream,
            sample_buffer: &CMSampleBuffer,
            buffer_type: SCStreamOutputType,
        ) {
            if buffer_type != SCStreamOutputType::Screen {
                return;
            }
            let Some(image) = (unsafe { sample_buffer.image_buffer() }) else {
                return;
            };
            let ivars = self.ivars();
            let pixels = unsafe {
                let pixel_buffer: &CVPixelBuffer = &image;
                if CVPixelBufferLockBaseAddress(pixel_buffer, CVPixelBufferLockFlags::ReadOnly) != 0
                {
                    return;
                }
                let result = read_bgra(pixel_buffer, ivars.width, ivars.height);
                CVPixelBufferUnlockBaseAddress(pixel_buffer, CVPixelBufferLockFlags::ReadOnly);
                result
            };
            match pixels {
                Ok(pixels) => {
                    let _ = ivars.events.try_send(CaptureEvent::Frame(BgraFrame {
                        width: ivars.width,
                        height: ivars.height,
                        pixels,
                    }));
                }
                Err(message) => {
                    let _ = ivars.events.try_send(CaptureEvent::Stopped(Some(message)));
                }
            }
        }
    }
);

impl StreamOutput {
    fn new(
        events: tokio::sync::mpsc::Sender<CaptureEvent>,
        width: u32,
        height: u32,
    ) -> Retained<Self> {
        let this = Self::alloc().set_ivars(OutputIvars {
            events,
            width,
            height,
        });
        unsafe { msg_send![super(this), init] }
    }
}

unsafe fn read_bgra(
    pixel_buffer: &CVPixelBuffer,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, String> {
    unsafe {
        let frame_width = CVPixelBufferGetWidth(pixel_buffer);
        let frame_height = CVPixelBufferGetHeight(pixel_buffer);
        let stride = CVPixelBufferGetBytesPerRow(pixel_buffer);
        let format = CVPixelBufferGetPixelFormatType(pixel_buffer);
        let base = CVPixelBufferGetBaseAddress(pixel_buffer) as *const u8;
        if frame_width != width as usize || frame_height != height as usize {
            return Err("The shared screen changed size. Start sharing again.".into());
        }
        if format != BGRA {
            return Err("The screen frames are not in a supported format.".into());
        }
        if base.is_null() || stride < width as usize * 4 {
            return Err("Could not read the shared screen.".into());
        }
        let row = width as usize * 4;
        let mut pixels = vec![0u8; row * height as usize];
        for y in 0..height as usize {
            std::ptr::copy_nonoverlapping(
                base.add(y * stride),
                pixels.as_mut_ptr().add(y * row),
                row,
            );
        }
        Ok(pixels)
    }
}

struct DelegateIvars {
    events: tokio::sync::mpsc::Sender<CaptureEvent>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements; ivars are managed by define_class!.
    #[unsafe(super(NSObject))]
    #[ivars = DelegateIvars]
    struct StreamDelegate;

    unsafe impl NSObjectProtocol for StreamDelegate {}

    unsafe impl SCStreamDelegate for StreamDelegate {
        #[unsafe(method(stream:didStopWithError:))]
        fn stream_did_stop_with_error(&self, _stream: &SCStream, error: &NSError) {
            let message = describe_error(error);
            let message = if message.starts_with("Screen sharing failed:") {
                "Screen capture stopped unexpectedly. Start sharing again.".into()
            } else {
                message
            };
            let _ = self
                .ivars()
                .events
                .try_send(CaptureEvent::Stopped(Some(message)));
        }
    }
);

impl StreamDelegate {
    fn new(events: tokio::sync::mpsc::Sender<CaptureEvent>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(DelegateIvars { events });
        unsafe { msg_send![super(this), init] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "needs a logged-in macOS GUI session with Screen Recording permission"]
    async fn screen_capture_kit_enumerates_and_streams_a_frame() {
        let sources = list_sources().await.expect("screen capture sources");
        let source = sources.into_iter().next().expect("at least one source");
        let (width, height, mut events, _handle) = start(source, ScreenQuality::default())
            .await
            .expect("start capture");
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("first frame in time")
            .expect("capture event");
        match event {
            CaptureEvent::Frame(frame) => {
                assert_eq!((frame.width, frame.height), (width, height));
                assert_eq!(
                    frame.pixels.len(),
                    (frame.width * frame.height * 4) as usize
                );
            }
            CaptureEvent::Stopped(error) => panic!("capture stopped: {error:?}"),
        }
    }
}
