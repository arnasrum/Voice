//! Linux camera capture through the desktop camera portal and PipeWire, with
//! direct V4L2 devices through nokhwa alongside it.
//!
//! The portal owns permission and the PipeWire remote grants access to camera
//! nodes (`media.role=Camera`). We ask only for CPU-readable shared-memory
//! buffers (MemFd/MemPtr), never DMA-BUF, and scale frames to the selected
//! BGRA camera quality. Device selection is explicit: the portal pseudo-device
//! and numeric V4L2 devices never fall back to one another.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    os::fd::OwnedFd,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use futures_util::StreamExt;
use pipewire as pw;
use pw::spa::{
    self,
    buffer::{ChunkFlags, DataType},
    param::{
        ParamType,
        format::{MediaSubtype, MediaType},
        video::{VideoFormat, VideoInfoRaw},
    },
    pod::Pod,
    utils::Direction,
};
use tokio::sync::{mpsc, oneshot};
use zbus::{
    Connection, OwnedObjectPath, OwnedVariant, Proxy, Variant, names::OwnedErrorName,
    proxy::CacheProperties,
};

use super::{CameraEvent, CameraInfo, CameraQuality, native};
use crate::screen_capture::{
    BgraFrame, RgbLayout, frame_interval, rgb_rows_to_bgra, scale_bgra_to_fit,
};

pub(crate) const PORTAL_DEVICE_ID: &str = "portal";
const PORTAL_DEVICE_NAME: &str = "Camera (desktop portal)";
const FPS: u32 = 30;
const FRAME_QUEUE: usize = 2;
const PORTAL_DESTINATION: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const CAMERA_INTERFACE: &str = "org.freedesktop.portal.Camera";
const REQUEST_INTERFACE: &str = "org.freedesktop.portal.Request";
const PENDING_TIMEOUT: Duration = Duration::from_secs(60);
const PORTAL_TIMEOUT: Duration = Duration::from_secs(2);
const FORMAT_TIMEOUT: Duration = Duration::from_secs(10);
const DEVICE_TIMEOUT: Duration = Duration::from_secs(5);
const PORTAL_INSTALL_HINT: &str = "Install xdg-desktop-portal and a desktop portal backend that supports Camera, and make sure PipeWire is running.";

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

/// Only held to release the captured device and PipeWire connection on drop.
#[allow(dead_code)]
pub(crate) enum CaptureHandle {
    V4l2(native::CaptureHandle),
    Portal(PortalHandle),
}

pub(crate) struct PortalHandle {
    gate: Arc<LoopGate>,
    _thread: Option<JoinHandle<()>>,
}

impl Drop for PortalHandle {
    fn drop(&mut self) {
        self.gate.request_stop();
    }
}

pub(crate) fn supported() -> bool {
    native::supported()
}

pub(crate) fn list_devices() -> Result<Vec<CameraInfo>, String> {
    let mut devices = Vec::new();
    if portal_present_blocking() {
        devices.push(CameraInfo {
            id: PORTAL_DEVICE_ID.to_owned(),
            name: PORTAL_DEVICE_NAME.to_owned(),
        });
    }
    match native::list_devices() {
        Ok(v4l2) => devices.extend(v4l2),
        // The portal still offers a camera when V4L2 enumeration fails.
        Err(_) if !devices.is_empty() => {}
        Err(error) => return Err(error),
    }
    Ok(devices)
}

pub(crate) async fn start(
    device_id: &str,
    quality: CameraQuality,
) -> Result<(u32, u32, mpsc::Receiver<CameraEvent>, CaptureHandle), String> {
    if device_id == PORTAL_DEVICE_ID {
        start_portal(quality).await
    } else {
        let (width, height, events, handle) = native::start(device_id, quality).await?;
        Ok((width, height, events, CaptureHandle::V4l2(handle)))
    }
}

fn portal_present_blocking() -> bool {
    let probe = std::thread::Builder::new()
        .name("voice-camera-portal-probe".into())
        .spawn(|| {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return false;
            };
            runtime.block_on(async {
                tokio::time::timeout(PORTAL_TIMEOUT, portal_present())
                    .await
                    .unwrap_or(false)
            })
        });
    match probe {
        Ok(handle) => handle.join().unwrap_or(false),
        Err(_) => false,
    }
}

async fn portal_present() -> bool {
    let Ok(connection) = Connection::session().await else {
        return false;
    };
    let Ok(path) = OwnedObjectPath::try_from(PORTAL_PATH) else {
        return false;
    };
    let Ok(portal) = portal_proxy(&connection, &path, CAMERA_INTERFACE).await else {
        return false;
    };
    for property in ["IsCameraPresent", "IsCameraSupported"] {
        if let Ok(present) = portal.get_property::<bool>(property).await {
            return present;
        }
    }
    // The property name differs across portal versions; if the interface
    // answers for its version, let AccessCamera decide whether it is usable.
    portal.get_property::<u32>("version").await.is_ok()
}

async fn start_portal(
    quality: CameraQuality,
) -> Result<(u32, u32, mpsc::Receiver<CameraEvent>, CaptureHandle), String> {
    let connection = Connection::session().await.map_err(|error| {
        portal_bus_error(
            "Could not connect to the desktop session bus for camera access",
            error,
        )
    })?;
    let portal_path = OwnedObjectPath::try_from(PORTAL_PATH)
        .map_err(|_| "Could not build the desktop portal object path.".to_owned())?;
    let portal = portal_proxy(&connection, &portal_path, CAMERA_INTERFACE).await?;
    access_camera(&connection, &portal).await?;
    let remote_options: HashMap<&str, Variant<'_>> = HashMap::new();
    let fd: zbus::OwnedFd = tokio::time::timeout(
        PORTAL_TIMEOUT,
        portal.call("OpenPipeWireRemote", &remote_options),
    )
    .await
    .map_err(|_| "The desktop portal did not open the camera PipeWire remote in time.".to_owned())?
    .map_err(|error| {
        portal_bus_error(
            "Could not open the PipeWire remote for camera access",
            error,
        )
    })?;

    let gate = Arc::new(LoopGate::new());
    let (events_tx, events_rx) = mpsc::channel(FRAME_QUEUE);
    let (format_tx, format_rx) = oneshot::channel();
    let thread_gate = Arc::clone(&gate);
    let thread = std::thread::Builder::new()
        .name("voice-camera-pw".into())
        .spawn(move || {
            run_pipewire(
                fd.into(),
                Arc::clone(&thread_gate),
                events_tx,
                format_tx,
                quality,
            );
        })
        .map_err(|_| "Could not start the PipeWire camera capture thread.".to_owned())?;

    match tokio::time::timeout(FORMAT_TIMEOUT, format_rx).await {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(error))) => {
            gate.request_stop();
            return Err(error);
        }
        Ok(Err(_)) => {
            gate.request_stop();
            return Err(
                "The camera did not start producing frames. Try again or choose another camera."
                    .into(),
            );
        }
        Err(_) => {
            gate.request_stop();
            return Err(
                "The camera did not start producing frames in time. Try again or choose another camera."
                    .into(),
            );
        }
    }

    Ok((
        quality.width(),
        quality.height(),
        events_rx,
        CaptureHandle::Portal(PortalHandle {
            gate,
            _thread: Some(thread),
        }),
    ))
}

async fn access_camera(connection: &Connection, portal: &Proxy<'static>) -> Result<(), String> {
    let token = next_token("camera");
    let mut request_path = request_path(connection, &token)?;
    let mut request = portal_proxy(connection, &request_path, REQUEST_INTERFACE).await?;
    let mut responses = request.receive_signal("Response").await.map_err(|error| {
        portal_bus_error(
            "Could not listen for the desktop portal's camera access response",
            error,
        )
    })?;
    let options: HashMap<&str, Variant<'_>> =
        HashMap::from([("handle_token", Variant::new(token.as_str()))]);
    let access = tokio::time::timeout(
        PORTAL_TIMEOUT,
        portal.call::<_, _, OwnedObjectPath>("AccessCamera", &options),
    )
    .await;
    let handle = match access {
        Ok(Ok(handle)) => handle,
        Ok(Err(error)) => {
            close_request(&request).await;
            return Err(portal_bus_error(
                "Could not request camera access from the desktop portal",
                error,
            ));
        }
        Err(_) => {
            close_request(&request).await;
            return Err(
                "The desktop portal did not answer the camera access request in time.".into(),
            );
        }
    };
    if handle != request_path {
        request_path = handle;
        request = portal_proxy(connection, &request_path, REQUEST_INTERFACE).await?;
        responses = request.receive_signal("Response").await.map_err(|error| {
            portal_bus_error(
                "Could not listen for the desktop portal's camera access response",
                error,
            )
        })?;
    }

    let response = tokio::time::timeout(PENDING_TIMEOUT, responses.next()).await;
    let message = match response {
        Ok(Some(message)) => message,
        Ok(None) => {
            return Err(
                "The desktop portal closed before answering the camera access request.".into(),
            );
        }
        Err(_) => {
            close_request(&request).await;
            return Err(
                "Camera access was not granted in time. Allow Voice to use the camera when prompted, then try again."
                    .into(),
            );
        }
    };
    let (status, _results): (u32, HashMap<String, OwnedVariant>) =
        message.body().deserialize().map_err(|error| {
            format!("The desktop portal sent an unreadable camera access response ({error}).")
        })?;
    match access_outcome(status) {
        AccessOutcome::Granted => Ok(()),
        AccessOutcome::Cancelled => Err(
            "Camera access was cancelled or denied. Allow Voice to use the camera in your desktop's privacy settings and try again."
                .into(),
        ),
        AccessOutcome::Failed => Err(format!(
            "The desktop portal did not grant camera access (status {status}). Allow Voice to use the camera in your desktop's privacy settings and try again."
        )),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AccessOutcome {
    Granted,
    Cancelled,
    Failed,
}

fn access_outcome(status: u32) -> AccessOutcome {
    match status {
        0 => AccessOutcome::Granted,
        1 => AccessOutcome::Cancelled,
        _ => AccessOutcome::Failed,
    }
}

async fn close_request(request: &Proxy<'static>) {
    let _ = tokio::time::timeout(PORTAL_TIMEOUT, request.call::<_, _, ()>("Close", &())).await;
}

fn request_path(connection: &Connection, token: &str) -> Result<OwnedObjectPath, String> {
    let unique = connection
        .unique_name()
        .ok_or_else(|| "The desktop session bus connection has no name.".to_owned())?;
    portal_request_path(unique.as_str(), token)
}

fn portal_request_path(unique: &str, token: &str) -> Result<OwnedObjectPath, String> {
    let sender = unique.trim_start_matches(':').replace('.', "_");
    OwnedObjectPath::try_from(format!(
        "/org/freedesktop/portal/desktop/request/{sender}/{token}"
    ))
    .map_err(|_| "Could not build the desktop portal request path.".to_owned())
}

fn next_token(kind: &str) -> String {
    let serial = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    format!("voice_{kind}_{}_{serial}", std::process::id())
}

async fn portal_proxy(
    connection: &Connection,
    path: &OwnedObjectPath,
    interface: &'static str,
) -> Result<Proxy<'static>, String> {
    let proxy: Proxy<'static> = zbus::proxy::Builder::new(connection)
        .destination(PORTAL_DESTINATION)
        .path(path.clone())
        .interface(interface)
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(|error| portal_bus_error("Could not reach the desktop portal", error))?;
    Ok(proxy)
}

fn portal_bus_error(context: &str, error: zbus::Error) -> String {
    use zbus::Error as ZbusError;
    match error {
        ZbusError::FDO(fdo) => match *fdo {
            zbus::fdo::Error::ServiceUnknown(_)
            | zbus::fdo::Error::NameHasNoOwner(_)
            | zbus::fdo::Error::UnknownMethod(_)
            | zbus::fdo::Error::UnknownInterface(_)
            | zbus::fdo::Error::UnknownObject(_)
            | zbus::fdo::Error::NotSupported(_) => camera_unavailable(),
            zbus::fdo::Error::AccessDenied(_) => camera_denied(),
            other => format!("{context} ({other}). {PORTAL_INSTALL_HINT}"),
        },
        ZbusError::MethodError(name, detail, _) => {
            portal_method_error(context, &name, detail.as_deref())
        }
        ZbusError::InputOutput(_) | ZbusError::Connection(_, _) => {
            format!("{context}: the desktop session bus is unavailable.")
        }
        other => format!("{context} ({other}). {PORTAL_INSTALL_HINT}"),
    }
}

fn portal_method_error(context: &str, name: &OwnedErrorName, detail: Option<&str>) -> String {
    let name = name.to_string();
    if name.contains("NotAllowed") || name.contains("AccessDenied") || name.contains("Permission") {
        return camera_denied();
    }
    if name.contains("NotFound")
        || name.contains("ServiceUnknown")
        || name.contains("UnknownMethod")
        || name.contains("UnknownObject")
        || name.contains("NotSupported")
    {
        return camera_unavailable();
    }
    match detail {
        Some(detail) if !detail.trim().is_empty() => format!("{context} ({detail})."),
        _ => format!("{context} ({name}). {PORTAL_INSTALL_HINT}"),
    }
}

fn camera_unavailable() -> String {
    format!(
        "Camera access through the desktop portal is not available on this desktop. {PORTAL_INSTALL_HINT}"
    )
}

fn camera_denied() -> String {
    "The desktop denied camera access. Allow Voice to use the camera in your desktop's privacy settings and try again."
        .into()
}

struct LoopGate {
    inner: Mutex<Option<usize>>,
    stop: AtomicBool,
}

impl LoopGate {
    fn new() -> Self {
        Self {
            inner: Mutex::new(None),
            stop: AtomicBool::new(false),
        }
    }

    fn install(&self, pointer: usize) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if self.stop.load(Ordering::SeqCst) {
            return true;
        }
        *inner = Some(pointer);
        false
    }

    fn clear(&self) {
        *self.inner.lock().unwrap() = None;
    }

    fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let inner = self.inner.lock().unwrap();
        if let Some(pointer) = *inner {
            // SAFETY: the pointer is a live pw_main_loop registered by the
            // capture thread; clear() holds the same lock before destroying it.
            unsafe {
                let _ = pw::sys::pw_main_loop_quit(pointer as *mut _);
            }
        }
    }

    fn is_stopping(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
}

struct ClearGate(Arc<LoopGate>);

impl Drop for ClearGate {
    fn drop(&mut self) {
        self.0.clear();
    }
}

struct ThreadState {
    events: mpsc::Sender<CameraEvent>,
    format_tx: Option<oneshot::Sender<Result<(), String>>>,
    gate: Arc<LoopGate>,
    quality: CameraQuality,
    ended: bool,
    layout: Option<RgbLayout>,
    dimensions: Option<(u32, u32)>,
    last_sent: Option<Instant>,
}

impl ThreadState {
    fn new(
        events: mpsc::Sender<CameraEvent>,
        format_tx: oneshot::Sender<Result<(), String>>,
        gate: Arc<LoopGate>,
        quality: CameraQuality,
    ) -> Self {
        Self {
            events,
            format_tx: Some(format_tx),
            gate,
            quality,
            ended: false,
            layout: None,
            dimensions: None,
            last_sent: None,
        }
    }

    fn fail(&mut self, message: impl Into<String>) {
        if self.ended || self.gate.is_stopping() {
            return;
        }
        self.ended = true;
        let message = message.into();
        if let Some(tx) = self.format_tx.take() {
            let _ = tx.send(Err(message.clone()));
        }
        let _ = self.events.try_send(CameraEvent::Stopped(message));
        self.gate.request_stop();
    }
}

fn run_pipewire(
    fd: OwnedFd,
    gate: Arc<LoopGate>,
    events: mpsc::Sender<CameraEvent>,
    format_tx: oneshot::Sender<Result<(), String>>,
    quality: CameraQuality,
) {
    let state = Rc::new(RefCell::new(ThreadState::new(
        events,
        format_tx,
        Arc::clone(&gate),
        quality,
    )));
    if let Err(error) = run_pipewire_inner(fd, Arc::clone(&gate), Rc::clone(&state)) {
        if let Some(tx) = state.borrow_mut().format_tx.take() {
            let _ = tx.send(Err(error.clone()));
        }
        state.borrow_mut().fail(error);
    }
    gate.clear();
}

fn run_pipewire_inner(
    fd: OwnedFd,
    gate: Arc<LoopGate>,
    state: Rc<RefCell<ThreadState>>,
) -> Result<(), String> {
    pw::init();
    let main_loop = pw::main_loop::MainLoopBox::new(None)
        .map_err(|error| format!("Could not start PipeWire camera capture ({error})."))?;
    if gate.install(main_loop.as_raw_ptr() as usize) {
        return Ok(());
    }
    let _clear = ClearGate(Arc::clone(&gate));
    let context = pw::context::ContextBox::new(main_loop.loop_(), None)
        .map_err(|error| format!("Could not create the PipeWire context ({error})."))?;
    let core = context
        .connect_fd(fd, None)
        .map_err(|error| format!("Could not connect to the PipeWire remote ({error})."))?;
    let registry = core
        .get_registry()
        .map_err(|error| format!("Could not inspect the PipeWire camera remote ({error})."))?;

    let found = Rc::new(Cell::new(None));
    let _registry_listener = registry
        .add_listener_local()
        .global({
            let found = Rc::clone(&found);
            move |global| {
                if found.get().is_some() || global.type_ != pw::types::ObjectType::Node {
                    return;
                }
                let Some(props) = global.props else {
                    return;
                };
                if props.get(*pw::keys::NODE_DESCRIPTION).is_some()
                    && props.get(*pw::keys::MEDIA_ROLE) == Some("Camera")
                {
                    found.set(Some(global.id));
                }
            }
        })
        .global_remove({
            let found = Rc::clone(&found);
            let state = Rc::clone(&state);
            move |id| {
                if found.get() == Some(id) {
                    state
                        .borrow_mut()
                        .fail("The camera stopped because it is no longer available.");
                }
            }
        })
        .register();

    let deadline = Instant::now() + DEVICE_TIMEOUT;
    let node_id = loop {
        if let Some(id) = found.get() {
            break id;
        }
        if gate.is_stopping() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            state.borrow_mut().fail(
                "The desktop portal did not provide a camera device. Check that a camera is connected and allowed, then try again.",
            );
            return Ok(());
        }
        main_loop
            .loop_()
            .iterate(pw::loop_::Timeout::Finite(Duration::from_millis(50)));
    };
    if gate.is_stopping() {
        return Ok(());
    }

    let stream = pw::stream::StreamBox::new(
        &core,
        "voice-camera",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Camera",
            "node.dont-fallback" => "true",
        },
    )
    .map_err(|error| format!("Could not create the PipeWire camera stream ({error})."))?;

    let _listener = stream
        .add_local_listener::<()>()
        .state_changed({
            let state = Rc::clone(&state);
            move |_, _, _, new| {
                let mut state = state.borrow_mut();
                match new {
                    pw::stream::StreamState::Error(error) => {
                        state.fail(format!("PipeWire camera capture failed: {error}"));
                    }
                    pw::stream::StreamState::Unconnected => {
                        state.fail("The camera stopped because it is no longer available.");
                    }
                    _ => {}
                }
            }
        })
        .param_changed({
            let state = Rc::clone(&state);
            move |stream, _, id, param| {
                if id != ParamType::Format.as_raw() {
                    return;
                }
                let Some(param) = param else {
                    return;
                };
                let mut state = state.borrow_mut();
                if state.ended {
                    return;
                }
                let Ok((media_type, media_subtype)) =
                    spa::param::format_utils::parse_format(param)
                else {
                    state.fail("The camera offered an unreadable video format.");
                    return;
                };
                if media_type != MediaType::Video || media_subtype != MediaSubtype::Raw {
                    state.fail("The camera offered an unsupported video format.");
                    return;
                }
                let mut format = VideoInfoRaw::default();
                if format.parse(param).is_err() {
                    state.fail("The camera offered an unreadable video format.");
                    return;
                }
                let Some(layout) = rgb_layout(format.format()) else {
                    state.fail(format!(
                        "The camera offered an unsupported video format ({:?}).",
                        format.format()
                    ));
                    return;
                };
                let size = format.size();
                let (width, height) = (size.width, size.height);
                if width == 0 || height == 0 {
                    state.fail("The camera reported an empty video size.");
                    return;
                }
                state.layout = Some(layout);
                state.dimensions = Some((width, height));
                if let Some(tx) = state.format_tx.take() {
                    let _ = tx.send(Ok(()));
                }
                let bytes = buffer_offer();
                let Some(pod) = Pod::from_bytes(&bytes) else {
                    state.fail("Could not request shared-memory camera frames from PipeWire.");
                    return;
                };
                let mut params = [pod];
                if let Err(error) = stream.update_params(&mut params) {
                    state.fail(format!(
                        "Could not request shared-memory camera frames from PipeWire ({error})."
                    ));
                }
            }
        })
        .process({
            let state = Rc::clone(&state);
            move |stream, _| {
                let Some(mut buffer) = stream.dequeue_buffer() else {
                    return;
                };
                let mut state = state.borrow_mut();
                if state.ended {
                    return;
                }
                let (Some((width, height)), Some(layout)) = (state.dimensions, state.layout)
                else {
                    return;
                };
                let Some(data) = buffer.datas_mut().first_mut() else {
                    return;
                };
                let data_type = data.type_();
                if data_type == DataType::DmaBuf {
                    state.fail(
                        "This desktop only offers GPU-only camera frames (DMA-BUF), which Linux camera capture does not support. Try a desktop portal backend that offers shared-memory frames.",
                    );
                    return;
                }
                if data_type != DataType::MemFd && data_type != DataType::MemPtr {
                    state.fail("The camera produced an unsupported buffer type.");
                    return;
                }
                let chunk = data.chunk();
                if chunk.flags().contains(ChunkFlags::CORRUPTED) {
                    return;
                }
                let chunk_size = chunk.size() as usize;
                if chunk_size == 0 {
                    return;
                }
                let stride = chunk.stride();
                if stride <= 0 {
                    state.fail("The camera produced a frame with an invalid row stride.");
                    return;
                }
                let row_pitch = stride as usize;
                let Some(row_bytes) = (width as usize).checked_mul(4) else {
                    state.fail("The camera produced a frame with an invalid size.");
                    return;
                };
                if row_pitch < row_bytes {
                    state.fail("The camera produced a frame with a short row stride.");
                    return;
                }
                let Some(required) = row_pitch.checked_mul(height as usize) else {
                    state.fail("The camera produced a frame with an invalid size.");
                    return;
                };
                if required > chunk_size {
                    state.fail("The camera produced an incomplete video frame.");
                    return;
                }
                let max_size = data.as_raw().maxsize as usize;
                if max_size == 0 {
                    state.fail("The camera produced a frame with no readable buffer.");
                    return;
                }
                let offset = (chunk.offset() as usize) % max_size;
                let Some(bytes) = data.data() else {
                    state.fail("Could not read the camera frame.");
                    return;
                };
                let Some(end) = offset.checked_add(required) else {
                    state.fail("The camera produced an invalid frame offset.");
                    return;
                };
                if end > bytes.len() {
                    state.fail("The camera produced a truncated video frame.");
                    return;
                }
                let now = Instant::now();
                if let Some(last_sent) = state.last_sent {
                    if now.duration_since(last_sent) < frame_interval(FPS) {
                        return;
                    }
                }
                let source = &bytes[offset..end];
                let pixels = match layout {
                    RgbLayout::Bgrx | RgbLayout::Bgra => scale_bgra_to_fit(
                        source,
                        width,
                        height,
                        row_pitch,
                        state.quality.width(),
                        state.quality.height(),
                    ),
                    RgbLayout::Rgbx | RgbLayout::Rgba => {
                        match rgb_rows_to_bgra(source, width, height, row_pitch) {
                            Ok(bgra) => scale_bgra_to_fit(
                                &bgra,
                                width,
                                height,
                                (width as usize) * 4,
                                state.quality.width(),
                                state.quality.height(),
                            ),
                            Err(error) => Err(error),
                        }
                    }
                }
                .map_err(|_| "The camera frame could not be scaled.".to_string());
                match pixels {
                    Ok(pixels) => {
                        state.last_sent = Some(now);
                        let _ = state.events.try_send(CameraEvent::Frame(BgraFrame {
                            width: state.quality.width(),
                            height: state.quality.height(),
                            pixels,
                        }));
                    }
                    Err(error) => state.fail(error),
                }
            }
        })
        .register()
        .map_err(|error| format!("Could not watch the PipeWire camera stream ({error})."))?;

    let format_bytes: Vec<Vec<u8>> = [
        VideoFormat::BGRx,
        VideoFormat::BGRA,
        VideoFormat::RGBx,
        VideoFormat::RGBA,
    ]
    .into_iter()
    .map(|format| format_offer(format, FPS))
    .collect();
    let mut params = format_bytes
        .iter()
        .map(|bytes| {
            Pod::from_bytes(bytes)
                .ok_or_else(|| "Could not build the PipeWire camera format request.".to_owned())
        })
        .collect::<Result<Vec<_>, _>>()?;
    stream
        .connect(
            Direction::Input,
            Some(node_id),
            pw::stream::StreamFlags::AUTOCONNECT
                | pw::stream::StreamFlags::MAP_BUFFERS
                | pw::stream::StreamFlags::DONT_RECONNECT,
            &mut params,
        )
        .map_err(|error| format!("Could not connect to the camera through PipeWire ({error})."))?;

    main_loop.run();
    Ok(())
}

fn rgb_layout(format: VideoFormat) -> Option<RgbLayout> {
    match format {
        VideoFormat::BGRx => Some(RgbLayout::Bgrx),
        VideoFormat::BGRA => Some(RgbLayout::Bgra),
        VideoFormat::RGBx => Some(RgbLayout::Rgbx),
        VideoFormat::RGBA => Some(RgbLayout::Rgba),
        _ => None,
    }
}

fn format_offer(format: VideoFormat, target_fps: u32) -> Vec<u8> {
    let fps = spa::utils::Fraction {
        num: target_fps,
        denom: 1,
    };
    let variable = spa::utils::Fraction { num: 0, denom: 1 };
    let wide = spa::utils::Fraction {
        num: 1000,
        denom: 1,
    };
    let minimum = spa::utils::Fraction { num: 1, denom: 1 };
    let object = spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaType,
            Id,
            MediaType::Video
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaSubtype,
            Id,
            MediaSubtype::Raw
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFormat,
            Id,
            format
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            variable,
            variable,
            wide
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoMaxFramerate,
            Choice,
            Range,
            Fraction,
            fps,
            minimum,
            fps
        ),
    );
    spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(object),
    )
    .expect("serializing a fixed PipeWire format pod cannot fail")
    .0
    .into_inner()
}

fn buffer_offer() -> Vec<u8> {
    let mem_fd = 1 << DataType::MemFd.as_raw();
    let mem_ptr = 1 << DataType::MemPtr.as_raw();
    let data_types = mem_fd | mem_ptr;
    let object = spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamBuffers,
        ParamType::Buffers,
        spa::pod::Property::new(
            spa::sys::SPA_PARAM_BUFFERS_buffers,
            spa::pod::Value::Choice(spa::pod::ChoiceValue::Int(spa::utils::Choice(
                spa::utils::ChoiceFlags::empty(),
                spa::utils::ChoiceEnum::Range {
                    default: 8,
                    min: 2,
                    max: 8,
                },
            ))),
        ),
        spa::pod::Property::new(spa::sys::SPA_PARAM_BUFFERS_blocks, spa::pod::Value::Int(1),),
        spa::pod::Property::new(
            spa::sys::SPA_PARAM_BUFFERS_dataType,
            spa::pod::Value::Choice(spa::pod::ChoiceValue::Int(spa::utils::Choice(
                spa::utils::ChoiceFlags::empty(),
                spa::utils::ChoiceEnum::Flags {
                    default: data_types,
                    flags: Vec::new(),
                },
            ))),
        ),
    );
    spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(object),
    )
    .expect("serializing a fixed PipeWire buffer pod cannot fail")
    .0
    .into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_path_uses_sender_and_token() {
        let path = portal_request_path(":1.42", "voice_camera_7_1").unwrap();
        assert_eq!(
            path.as_str(),
            "/org/freedesktop/portal/desktop/request/1_42/voice_camera_7_1"
        );
    }

    #[test]
    fn response_statuses_map_to_access_outcomes() {
        assert_eq!(access_outcome(0), AccessOutcome::Granted);
        assert_eq!(access_outcome(1), AccessOutcome::Cancelled);
        assert_eq!(access_outcome(2), AccessOutcome::Failed);
        assert_eq!(access_outcome(99), AccessOutcome::Failed);
    }

    #[test]
    fn supported_pixel_formats_map_to_rgb_layouts() {
        assert_eq!(rgb_layout(VideoFormat::BGRx), Some(RgbLayout::Bgrx));
        assert_eq!(rgb_layout(VideoFormat::BGRA), Some(RgbLayout::Bgra));
        assert_eq!(rgb_layout(VideoFormat::RGBx), Some(RgbLayout::Rgbx));
        assert_eq!(rgb_layout(VideoFormat::RGBA), Some(RgbLayout::Rgba));
        assert_eq!(rgb_layout(VideoFormat::YUY2), None);
    }

    #[tokio::test]
    #[ignore = "requires a Linux desktop with xdg-desktop-portal Camera and PipeWire"]
    async fn portal_captures_camera_frames() {
        let devices = list_devices().expect("camera devices");
        assert!(
            devices.iter().any(|device| device.id == PORTAL_DEVICE_ID),
            "no desktop portal camera was listed"
        );
        let (width, height, mut events, handle) = start(PORTAL_DEVICE_ID, CameraQuality::default())
            .await
            .expect("portal camera capture start");
        assert_eq!((width, height), (640, 360));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        let frame = loop {
            match tokio::time::timeout_at(deadline, events.recv()).await {
                Ok(Some(CameraEvent::Frame(frame))) => break frame,
                Ok(Some(CameraEvent::Stopped(reason))) => {
                    panic!("capture stopped before its first frame: {reason}")
                }
                Ok(None) => panic!("capture channel closed before its first frame"),
                Err(_) => panic!("timed out waiting for the first PipeWire camera frame"),
            }
        };
        assert_eq!((frame.width, frame.height), (640, 360));
        assert_eq!(frame.pixels.len(), (640 * 360 * 4) as usize);
        assert!(
            frame
                .pixels
                .chunks_exact(4)
                .any(|pixel| pixel[0] != 0 || pixel[1] != 0 || pixel[2] != 0),
            "captured frame is blank"
        );
        drop(handle);
    }
}
