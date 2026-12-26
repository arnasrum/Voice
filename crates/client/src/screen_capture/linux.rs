//! Linux screen capture through the ScreenCast desktop portal and PipeWire.
//!
//! The portal owns source selection (monitor or window), permission, and
//! session lifetime; PipeWire delivers shared-memory video frames from the
//! compositor. We deliberately ask only for CPU-readable shared-memory buffers
//! (MemFd/MemPtr), never DMA-BUF, and encode the resulting frames to BGRA for
//! the shared publisher.

use std::{
    cell::RefCell,
    collections::HashMap,
    os::fd::OwnedFd,
    rc::Rc,
    sync::{
        Arc, Mutex, OnceLock,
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
        audio::{AudioFormat, AudioInfoRaw},
        format::{MediaSubtype, MediaType},
        video::{VideoFormat, VideoInfoRaw},
    },
    pod::{Object, Pod, Value, serialize::PodSerializer},
    utils::{Direction, SpaTypes},
};
use tokio::sync::{mpsc, oneshot, watch};
use zbus::{
    Connection, OwnedObjectPath, OwnedVariant, Proxy, Variant, names::OwnedErrorName,
    proxy::CacheProperties,
};

use super::{
    AudioFrame, BgraFrame, CaptureEvent, FRAME_QUEUE, RgbLayout, ScreenQuality, ScreenSource,
    ScreenSourceId, fit_dimensions, frame_interval, rgb_rows_to_bgra, scale_bgra_to_fit,
};

pub(crate) const USES_NATIVE_PICKER: bool = true;

const PORTAL_DESTINATION: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SCREENCAST_INTERFACE: &str = "org.freedesktop.portal.ScreenCast";
const REQUEST_INTERFACE: &str = "org.freedesktop.portal.Request";
const SESSION_INTERFACE: &str = "org.freedesktop.portal.Session";
const PENDING_TIMEOUT: Duration = Duration::from_secs(60);
const PORTAL_TIMEOUT: Duration = Duration::from_secs(2);
const FORMAT_TIMEOUT: Duration = Duration::from_secs(10);

static NEXT_NATIVE_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

pub(crate) fn supported() -> bool {
    let has_display =
        std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some();
    let has_session_bus = std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some()
        || std::env::var_os("XDG_RUNTIME_DIR").is_some();
    has_display && has_session_bus
}

pub(crate) fn audio_supported() -> bool {
    supported()
}

fn active_picker_cancel() -> &'static Mutex<Option<ActivePicker>> {
    static ACTIVE: OnceLock<Mutex<Option<ActivePicker>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(None))
}

struct ActivePicker {
    id: u64,
    cancel: watch::Sender<bool>,
}

struct ActivePickerGuard(u64);

impl Drop for ActivePickerGuard {
    fn drop(&mut self) {
        let mut active = active_picker_cancel().lock().unwrap();
        if active.as_ref().is_some_and(|picker| picker.id == self.0) {
            *active = None;
        }
    }
}

pub(crate) fn cancel_native_picker() {
    if let Some(picker) = active_picker_cancel().lock().unwrap().as_ref() {
        let _ = picker.cancel.send(true);
    }
}

fn pending_sources() -> &'static Mutex<HashMap<u64, PendingSelection>> {
    static PENDING: OnceLock<Mutex<HashMap<u64, PendingSelection>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

struct PendingSelection {
    connection: Connection,
    session_path: OwnedObjectPath,
    node_id: u32,
    fd: OwnedFd,
    created: Instant,
    runtime: tokio::runtime::Handle,
}

pub(crate) fn discard_native_sources() {
    let stale: Vec<PendingSelection> = {
        let mut pending = pending_sources().lock().unwrap();
        pending.drain().map(|(_, selection)| selection).collect()
    };
    for selection in stale {
        let PendingSelection {
            connection,
            session_path,
            fd,
            runtime,
            ..
        } = selection;
        drop(fd);
        runtime.spawn(async move {
            let _ = close_portal_session(&connection, &session_path).await;
        });
    }
}

fn prune_pending() -> Vec<PendingSelection> {
    let now = Instant::now();
    let mut stale = Vec::new();
    let mut pending = pending_sources().lock().unwrap();
    let expired: Vec<u64> = pending
        .iter()
        .filter(|(_, selection)| now.duration_since(selection.created) >= PENDING_TIMEOUT)
        .map(|(id, _)| *id)
        .collect();
    for id in expired {
        if let Some(selection) = pending.remove(&id) {
            stale.push(selection);
        }
    }
    stale
}

struct PortalGrant {
    session_path: OwnedObjectPath,
    node_id: u32,
    fd: OwnedFd,
}

pub(crate) async fn list_sources() -> Result<Vec<ScreenSource>, String> {
    let stale = prune_pending();
    for selection in stale {
        let PendingSelection {
            connection,
            session_path,
            fd,
            ..
        } = selection;
        drop(fd);
        let _ = close_portal_session(&connection, &session_path).await;
    }

    if !supported() {
        return Err(
            "Screen sharing requires a Wayland or X11 desktop session with xdg-desktop-portal."
                .into(),
        );
    }

    let id = NEXT_NATIVE_ID.fetch_add(1, Ordering::Relaxed);
    let (cancel_tx, mut cancel_rx) = watch::channel(false);
    *active_picker_cancel().lock().unwrap() = Some(ActivePicker {
        id,
        cancel: cancel_tx,
    });
    let _guard = ActivePickerGuard(id);

    let connection = Connection::session().await.map_err(|error| {
        portal_bus_error(
            "Could not connect to the desktop session bus for screen sharing",
            error,
        )
    })?;
    let portal_path = OwnedObjectPath::try_from(PORTAL_PATH)
        .map_err(|_| "Could not build the desktop portal object path.".to_owned())?;
    let portal = portal_proxy(&connection, &portal_path, SCREENCAST_INTERFACE).await?;
    let mut session_path: Option<OwnedObjectPath> = None;
    let result = portal_open(&connection, &portal, &mut cancel_rx, &mut session_path).await;

    match result {
        Ok(Some(grant)) => {
            if *cancel_rx.borrow() {
                let _ = close_portal_session(&connection, &grant.session_path).await;
                return Ok(Vec::new());
            }
            let runtime = tokio::runtime::Handle::current();
            pending_sources().lock().unwrap().insert(
                id,
                PendingSelection {
                    connection,
                    session_path: grant.session_path,
                    node_id: grant.node_id,
                    fd: grant.fd,
                    created: Instant::now(),
                    runtime,
                },
            );
            Ok(vec![ScreenSource {
                id: ScreenSourceId::Native(id),
                title: "Selected screen or window".into(),
                subtitle: "Desktop portal".into(),
                is_main: false,
            }])
        }
        Ok(None) => {
            if let Some(path) = session_path {
                let _ = close_portal_session(&connection, &path).await;
            }
            Ok(Vec::new())
        }
        Err(error) => {
            if let Some(path) = session_path {
                let _ = close_portal_session(&connection, &path).await;
            }
            Err(error)
        }
    }
}

async fn portal_open(
    connection: &Connection,
    portal: &Proxy<'static>,
    cancel: &mut watch::Receiver<bool>,
    session_path: &mut Option<OwnedObjectPath>,
) -> Result<Option<PortalGrant>, String> {
    let create_token = next_token("create");
    let session_token = next_token("session");
    let create_options: HashMap<&str, Variant<'_>> = HashMap::from([
        ("handle_token", Variant::new(create_token.as_str())),
        ("session_handle_token", Variant::new(session_token.as_str())),
    ]);
    let outcome = portal_request(
        connection,
        portal,
        "CreateSession",
        &create_token,
        &create_options,
        cancel,
    )
    .await?;
    let results = match outcome {
        RequestOutcome::Success(results) => results,
        RequestOutcome::Cancelled => return Ok(None),
        RequestOutcome::Failed(status) => {
            return Err(format!(
                "The desktop portal could not create a screen cast session (status {status})."
            ));
        }
    };
    let path = extract_session_path(&results)
        .ok_or_else(|| "The desktop portal did not return a screen cast session.".to_owned())?;
    *session_path = Some(path.clone());
    if *cancel.borrow() {
        return Ok(None);
    }

    let select_token = next_token("select");
    let select_options: HashMap<&str, Variant<'_>> = HashMap::from([
        ("handle_token", Variant::new(select_token.as_str())),
        // Monitor | Window, one source. Let the portal choose its supported
        // cursor mode; older backends such as xdg-desktop-portal-wlr reject
        // explicit cursor modes.
        ("types", Variant::new(3u32)),
        ("multiple", Variant::new(false)),
    ]);
    let outcome = portal_request(
        connection,
        portal,
        "SelectSources",
        &select_token,
        &(&path, &select_options),
        cancel,
    )
    .await?;
    match outcome {
        RequestOutcome::Success(_) => {}
        RequestOutcome::Cancelled => return Ok(None),
        RequestOutcome::Failed(status) => {
            return Err(format!(
                "The desktop portal could not configure screen sharing (status {status})."
            ));
        }
    }
    if *cancel.borrow() {
        return Ok(None);
    }

    let start_token = next_token("start");
    let start_options: HashMap<&str, Variant<'_>> =
        HashMap::from([("handle_token", Variant::new(start_token.as_str()))]);
    let outcome = portal_request(
        connection,
        portal,
        "Start",
        &start_token,
        &(&path, "", &start_options),
        cancel,
    )
    .await?;
    let results = match outcome {
        RequestOutcome::Success(results) => results,
        RequestOutcome::Cancelled => return Ok(None),
        RequestOutcome::Failed(_) => {
            return Err(
                "The desktop did not share the selected screen or window. Check screen-sharing permissions in your desktop's privacy settings and try again."
                    .into(),
            );
        }
    };
    let node_id = extract_stream_node(&results)?;
    if *cancel.borrow() {
        return Ok(None);
    }

    let remote_options: HashMap<&str, Variant<'_>> = HashMap::new();
    let fd: zbus::OwnedFd = portal
        .call("OpenPipeWireRemote", &(&path, &remote_options))
        .await
        .map_err(|error| {
            portal_bus_error(
                "Could not open the PipeWire remote for screen sharing",
                error,
            )
        })?;
    Ok(Some(PortalGrant {
        session_path: path,
        node_id,
        fd: fd.into(),
    }))
}

pub(crate) async fn start(
    source: ScreenSource,
    quality: ScreenQuality,
    capture_audio: bool,
) -> Result<
    (
        u32,
        u32,
        mpsc::Receiver<CaptureEvent>,
        Option<mpsc::Receiver<AudioFrame>>,
        CaptureHandle,
    ),
    String,
> {
    let ScreenSourceId::Native(id) = source.id else {
        return Err("Use the desktop screen picker to choose a screen or window.".into());
    };
    let selection = pending_sources()
        .lock()
        .unwrap()
        .remove(&id)
        .ok_or_else(|| {
            "That screen or window is no longer available. Start sharing again.".to_owned()
        })?;
    let PendingSelection {
        connection,
        session_path,
        node_id,
        fd,
        ..
    } = selection;

    let gate = Arc::new(LoopGate::new());
    let (events_tx, events_rx) = mpsc::channel(FRAME_QUEUE);
    let (format_tx, format_rx) = oneshot::channel();
    let thread_gate = Arc::clone(&gate);
    let thread_events = events_tx.clone();
    let thread = std::thread::Builder::new()
        .name("voice-screen-pw".into())
        .spawn(move || {
            run_pipewire(
                node_id,
                fd,
                Arc::clone(&thread_gate),
                thread_events,
                format_tx,
                quality,
            );
        })
        .map_err(|_| "Could not start the PipeWire screen capture thread.".to_owned())?;

    let format = tokio::time::timeout(FORMAT_TIMEOUT, format_rx).await;
    let (width, height) = match format {
        Ok(Ok(Ok(size))) => size,
        Ok(Ok(Err(error))) => {
            gate.request_stop();
            let _ = close_portal_session(&connection, &session_path).await;
            return Err(error);
        }
        Ok(Err(_)) => {
            gate.request_stop();
            let _ = close_portal_session(&connection, &session_path).await;
            return Err(
                "The selected screen or window did not start producing frames. Try sharing again."
                    .into(),
            );
        }
        Err(_) => {
            gate.request_stop();
            let _ = close_portal_session(&connection, &session_path).await;
            return Err(
                "The selected screen or window did not start producing frames in time. Try sharing again."
                    .into(),
            );
        }
    };

    let (stop_tx, stop_rx) = watch::channel(false);
    if let Err(error) = spawn_portal_watcher(
        connection.clone(),
        session_path.clone(),
        Arc::clone(&gate),
        events_tx.clone(),
        stop_rx,
    )
    .await
    {
        gate.request_stop();
        let _ = close_portal_session(&connection, &session_path).await;
        return Err(error);
    }

    let (audio_rx, audio_handle) = if capture_audio {
        start_audio_capture()
    } else {
        (None, None)
    };
    Ok((
        width,
        height,
        events_rx,
        audio_rx,
        CaptureHandle {
            gate,
            stop: stop_tx,
            _thread: Some(thread),
            _audio: audio_handle,
        },
    ))
}

pub(crate) async fn source_exists(id: &ScreenSourceId) -> bool {
    matches!(id, ScreenSourceId::Native(_))
}

async fn spawn_portal_watcher(
    connection: Connection,
    session_path: OwnedObjectPath,
    gate: Arc<LoopGate>,
    events: mpsc::Sender<CaptureEvent>,
    mut stop: watch::Receiver<bool>,
) -> Result<(), String> {
    let session = portal_proxy(&connection, &session_path, SESSION_INTERFACE).await?;
    let mut closed = session
        .receive_signal("Closed")
        .await
        .map_err(|error| portal_bus_error("Could not watch the screen sharing session", error))?;
    tokio::spawn(async move {
        let stopped = async {
            if *stop.borrow() {
                return true;
            }
            match stop.changed().await {
                Ok(()) => *stop.borrow(),
                Err(_) => true,
            }
        };
        tokio::select! {
            _ = stopped => {
                let _ = tokio::time::timeout(
                    PORTAL_TIMEOUT,
                    session.call::<_, _, ()>("Close", &()),
                )
                .await;
            }
            _ = closed.next() => {
                gate.request_stop();
                let _ = events
                    .send(CaptureEvent::Stopped(Some(
                        "Screen sharing stopped because the desktop closed the screen sharing session."
                            .into(),
                    )))
                    .await;
            }
        }
    });
    Ok(())
}

async fn close_portal_session(connection: &Connection, session_path: &OwnedObjectPath) {
    let Ok(session) = portal_proxy(connection, session_path, SESSION_INTERFACE).await else {
        return;
    };
    let _ = tokio::time::timeout(PORTAL_TIMEOUT, session.call::<_, _, ()>("Close", &())).await;
}

enum RequestOutcome {
    Success(HashMap<String, OwnedVariant>),
    Cancelled,
    Failed(u32),
}

async fn portal_request<B>(
    connection: &Connection,
    portal: &Proxy<'static>,
    method: &'static str,
    token: &str,
    body: &B,
    cancel: &mut watch::Receiver<bool>,
) -> Result<RequestOutcome, String>
where
    B: serde::Serialize + zbus::DynamicType,
{
    if *cancel.borrow() {
        return Ok(RequestOutcome::Cancelled);
    }
    let request_path = request_path(connection, token)?;
    let request = portal_proxy(connection, &request_path, REQUEST_INTERFACE).await?;
    let mut responses = request.receive_signal("Response").await.map_err(|error| {
        portal_bus_error(
            &format!("Could not listen for the desktop portal's {method} response"),
            error,
        )
    })?;
    portal.call_method(method, body).await.map_err(|error| {
        portal_bus_error(&format!("The desktop portal rejected {method}"), error)
    })?;

    if *cancel.borrow() {
        close_request(&request).await;
        return Ok(RequestOutcome::Cancelled);
    }
    let message = tokio::select! {
        _ = cancel.changed() => {
            close_request(&request).await;
            return Ok(RequestOutcome::Cancelled);
        }
        message = responses.next() => match message {
            Some(message) => message,
            None => {
                return Err(format!(
                    "The desktop portal closed before answering {method}."
                ));
            }
        },
    };
    let (status, results): (u32, HashMap<String, OwnedVariant>) =
        message.body().deserialize().map_err(|error| {
            format!("The desktop portal sent an unreadable {method} response ({error}).")
        })?;
    match status {
        0 => Ok(RequestOutcome::Success(results)),
        1 => Ok(RequestOutcome::Cancelled),
        other => Ok(RequestOutcome::Failed(other)),
    }
}

async fn close_request(request: &Proxy<'static>) {
    let _ = tokio::time::timeout(PORTAL_TIMEOUT, request.call::<_, _, ()>("Close", &())).await;
}

fn request_path(connection: &Connection, token: &str) -> Result<OwnedObjectPath, String> {
    let unique = connection
        .unique_name()
        .ok_or_else(|| "The desktop session bus connection has no name.".to_owned())?;
    let sender = unique.as_str().trim_start_matches(':').replace('.', "_");
    OwnedObjectPath::try_from(format!(
        "/org/freedesktop/portal/desktop/request/{sender}/{token}"
    ))
    .map_err(|_| "Could not build the desktop portal request path.".to_owned())
}

fn next_token(kind: &str) -> String {
    let serial = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    format!("voice_{kind}_{}_{serial}", std::process::id())
}

fn extract_session_path(results: &HashMap<String, OwnedVariant>) -> Option<OwnedObjectPath> {
    let value = results.get("session_handle")?;
    if let Ok(path) = OwnedObjectPath::try_from(value.clone()) {
        return Some(path);
    }
    let text = String::try_from(value.clone()).ok()?;
    OwnedObjectPath::try_from(text).ok()
}

fn extract_stream_node(results: &HashMap<String, OwnedVariant>) -> Result<u32, String> {
    let streams = results
        .get("streams")
        .ok_or_else(|| "The desktop portal returned no screen or window stream.".to_owned())?;
    let streams: Vec<(u32, HashMap<String, OwnedVariant>)> = streams
        .try_clone()
        .ok()
        .and_then(|value| value.try_into().ok())
        .ok_or_else(|| "The desktop portal returned an unreadable screen stream.".to_owned())?;
    streams
        .into_iter()
        .next()
        .map(|(node_id, _)| node_id)
        .ok_or_else(|| "The desktop portal returned no screen or window stream.".to_owned())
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
            | zbus::fdo::Error::NotSupported(_) => screen_cast_unavailable(),
            zbus::fdo::Error::AccessDenied(_) => screen_cast_denied(),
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
        return screen_cast_denied();
    }
    if name.contains("NotFound")
        || name.contains("ServiceUnknown")
        || name.contains("UnknownMethod")
        || name.contains("UnknownObject")
        || name.contains("NotSupported")
    {
        return screen_cast_unavailable();
    }
    match detail {
        Some(detail) if !detail.trim().is_empty() => format!("{context} ({detail})."),
        _ => format!("{context} ({name}). {PORTAL_INSTALL_HINT}"),
    }
}

const PORTAL_INSTALL_HINT: &str = "Install xdg-desktop-portal and a desktop portal backend that supports ScreenCast, and make sure PipeWire is running.";

fn screen_cast_unavailable() -> String {
    format!("Screen sharing is not available on this desktop. {PORTAL_INSTALL_HINT}")
}

fn screen_cast_denied() -> String {
    "The desktop denied screen sharing permission. Check screen-sharing permissions in your desktop's privacy settings and try again."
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

pub(crate) struct CaptureHandle {
    gate: Arc<LoopGate>,
    stop: watch::Sender<bool>,
    _thread: Option<JoinHandle<()>>,
    _audio: Option<AudioCaptureHandle>,
}

struct AudioCaptureHandle {
    gate: Arc<LoopGate>,
    _thread: Option<JoinHandle<()>>,
}

impl Drop for AudioCaptureHandle {
    fn drop(&mut self) {
        self.gate.request_stop();
    }
}

fn start_audio_capture() -> (
    Option<mpsc::Receiver<AudioFrame>>,
    Option<AudioCaptureHandle>,
) {
    let (tx, rx) = mpsc::channel(32);
    let gate = Arc::new(LoopGate::new());
    let thread_gate = Arc::clone(&gate);
    let thread = std::thread::Builder::new()
        .name("voice-screen-audio".into())
        .spawn(move || {
            if let Err(error) = run_audio_pipewire(thread_gate, tx) {
                eprintln!("Screen audio capture is unavailable: {error}");
            }
        });
    match thread {
        Ok(thread) => (
            Some(rx),
            Some(AudioCaptureHandle {
                gate,
                _thread: Some(thread),
            }),
        ),
        Err(_) => (None, None),
    }
}

struct AudioCaptureState {
    tx: mpsc::Sender<AudioFrame>,
    format: AudioInfoRaw,
}

fn run_audio_pipewire(gate: Arc<LoopGate>, tx: mpsc::Sender<AudioFrame>) -> Result<(), String> {
    pw::init();
    let main_loop = pw::main_loop::MainLoopBox::new(None)
        .map_err(|error| format!("Could not start PipeWire audio capture ({error})."))?;
    if gate.install(main_loop.as_raw_ptr() as usize) {
        return Ok(());
    }
    let _clear = ClearGate(Arc::clone(&gate));
    let context = pw::context::ContextBox::new(main_loop.loop_(), None)
        .map_err(|error| format!("Could not create the PipeWire audio context ({error})."))?;
    let core = context
        .connect(None)
        .map_err(|error| format!("Could not connect to PipeWire for system audio ({error})."))?;
    let stream = pw::stream::StreamBox::new(
        &core,
        "voice-screen-audio",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Music",
            *pw::keys::STREAM_CAPTURE_SINK => "true",
            "node.dont-fallback" => "true",
        },
    )
    .map_err(|error| format!("Could not create the PipeWire audio stream ({error})."))?;
    let _listener = stream
        .add_local_listener_with_user_data(AudioCaptureState {
            tx,
            format: AudioInfoRaw::default(),
        })
        .param_changed(|_, user_data, id, param| {
            if id != ParamType::Format.as_raw() {
                return;
            }
            let Some(param) = param else {
                return;
            };
            let Ok((media_type, media_subtype)) = spa::param::format_utils::parse_format(param)
            else {
                return;
            };
            if media_type != MediaType::Audio || media_subtype != MediaSubtype::Raw {
                return;
            }
            let mut format = AudioInfoRaw::default();
            if format.parse(param).is_ok() && format.format() == AudioFormat::F32LE {
                user_data.format = format;
            }
        })
        .process(|stream, user_data| {
            let channels = user_data.format.channels() as usize;
            let rate = user_data.format.rate();
            if channels == 0 || rate == 0 {
                return;
            }
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(data) = buffer.datas_mut().first_mut() else {
                return;
            };
            let chunk = data.chunk();
            let chunk_size = chunk.size() as usize;
            let offset = chunk.offset() as usize;
            if chunk_size < channels * 4 || chunk.flags().contains(ChunkFlags::CORRUPTED) {
                return;
            }
            let max_size = data.as_raw().maxsize as usize;
            if max_size == 0 {
                return;
            }
            let offset = offset % max_size;
            let Some(end) = offset.checked_add(chunk_size) else {
                return;
            };
            let Some(bytes) = data.data() else {
                return;
            };
            if end > bytes.len() {
                return;
            }
            let samples: Vec<f32> = bytes[offset..end]
                .chunks_exact(4)
                .map(|bytes| f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
                .collect();
            let mut mono = Vec::with_capacity(samples.len() / channels);
            let scale = 1.0 / channels as f32;
            for frame in samples.chunks_exact(channels) {
                mono.push(frame.iter().sum::<f32>() * scale);
            }
            if !mono.is_empty() {
                let _ = user_data.tx.try_send(AudioFrame {
                    sample_rate: rate,
                    samples: mono,
                });
            }
        })
        .register()
        .map_err(|error| format!("Could not register the PipeWire audio stream ({error})."))?;
    let mut audio_info = AudioInfoRaw::new();
    audio_info.set_format(AudioFormat::F32LE);
    let object = Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: audio_info.into(),
    };
    let values = PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(object))
        .map_err(|error| format!("Could not negotiate system audio format ({error:?})."))?
        .0
        .into_inner();
    let Some(pod) = Pod::from_bytes(&values) else {
        return Err("Could not build the system audio format request.".into());
    };
    let mut params = [pod];
    stream
        .connect(
            Direction::Input,
            None,
            pw::stream::StreamFlags::AUTOCONNECT
                | pw::stream::StreamFlags::MAP_BUFFERS
                | pw::stream::StreamFlags::RT_PROCESS,
            &mut params,
        )
        .map_err(|error| format!("Could not capture system audio ({error})."))?;
    main_loop.run();
    Ok(())
}

impl Drop for CaptureHandle {
    fn drop(&mut self) {
        self.gate.request_stop();
        let _ = self.stop.send(true);
    }
}

struct ThreadState {
    events: mpsc::Sender<CaptureEvent>,
    format_tx: Option<oneshot::Sender<Result<(u32, u32), String>>>,
    gate: Arc<LoopGate>,
    quality: ScreenQuality,
    ended: bool,
    format: VideoInfoRaw,
    layout: Option<RgbLayout>,
    dimensions: Option<(u32, u32)>,
    target: Option<(u32, u32)>,
    last_sent: Option<Instant>,
}

impl ThreadState {
    fn new(
        events: mpsc::Sender<CaptureEvent>,
        format_tx: oneshot::Sender<Result<(u32, u32), String>>,
        gate: Arc<LoopGate>,
        quality: ScreenQuality,
    ) -> Self {
        Self {
            events,
            format_tx: Some(format_tx),
            gate,
            quality,
            ended: false,
            format: VideoInfoRaw::default(),
            layout: None,
            dimensions: None,
            target: None,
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
        let _ = self.events.try_send(CaptureEvent::Stopped(Some(message)));
        self.gate.request_stop();
    }
}

fn run_pipewire(
    node_id: u32,
    fd: OwnedFd,
    gate: Arc<LoopGate>,
    events: mpsc::Sender<CaptureEvent>,
    format_tx: oneshot::Sender<Result<(u32, u32), String>>,
    quality: ScreenQuality,
) {
    let state = Rc::new(RefCell::new(ThreadState::new(
        events,
        format_tx,
        Arc::clone(&gate),
        quality,
    )));
    if let Err(error) = run_pipewire_inner(node_id, fd, Arc::clone(&gate), Rc::clone(&state)) {
        if let Some(tx) = state.borrow_mut().format_tx.take() {
            let _ = tx.send(Err(error.clone()));
        }
        state.borrow_mut().fail(error);
    }
    gate.clear();
}

fn run_pipewire_inner(
    node_id: u32,
    fd: OwnedFd,
    gate: Arc<LoopGate>,
    state: Rc<RefCell<ThreadState>>,
) -> Result<(), String> {
    pw::init();
    let main_loop = pw::main_loop::MainLoopBox::new(None)
        .map_err(|error| format!("Could not start PipeWire screen capture ({error})."))?;
    if gate.install(main_loop.as_raw_ptr() as usize) {
        return Ok(());
    }
    let _clear = ClearGate(Arc::clone(&gate));
    let context = pw::context::ContextBox::new(main_loop.loop_(), None)
        .map_err(|error| format!("Could not create the PipeWire context ({error})."))?;
    let core = context
        .connect_fd(fd, None)
        .map_err(|error| format!("Could not connect to the PipeWire remote ({error})."))?;
    let stream = pw::stream::StreamBox::new(
        &core,
        "voice-screen-share",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
            "node.dont-fallback" => "true",
        },
    )
    .map_err(|error| format!("Could not create the PipeWire screen stream ({error})."))?;

    let _listener = stream
        .add_local_listener::<()>()
        .state_changed({
            let state = Rc::clone(&state);
            move |_, _, _, new| {
                let mut state = state.borrow_mut();
                match new {
                    pw::stream::StreamState::Error(error) => {
                        state.fail(format!("PipeWire screen capture failed: {error}"));
                    }
                    pw::stream::StreamState::Unconnected => {
                        state.fail(
                            "Screen sharing stopped because the selected screen or window is no longer available.",
                        );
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
                let Ok((media_type, media_subtype)) = spa::param::format_utils::parse_format(param)
                else {
                    state.fail("The shared screen produced an unreadable video format.");
                    return;
                };
                if media_type != MediaType::Video || media_subtype != MediaSubtype::Raw {
                    state.fail("The shared screen offered an unsupported video format.");
                    return;
                }
                let mut format = VideoInfoRaw::default();
                if format.parse(param).is_err() {
                    state.fail("The shared screen offered an unreadable video format.");
                    return;
                }
                let layout = match format.format() {
                    VideoFormat::BGRx => RgbLayout::Bgrx,
                    VideoFormat::BGRA => RgbLayout::Bgra,
                    VideoFormat::RGBx => RgbLayout::Rgbx,
                    VideoFormat::RGBA => RgbLayout::Rgba,
                    other => {
                        state.fail(format!(
                            "The shared screen offered an unsupported video format ({other:?})."
                        ));
                        return;
                    }
                };
                let size = format.size();
                let (width, height) = (size.width, size.height);
                if width == 0 || height == 0 {
                    state.fail("The shared screen reported an empty video size.");
                    return;
                }
                state.format = format;
                state.layout = Some(layout);
                state.dimensions = Some((width, height));
                if state.target.is_none() {
                    let target = fit_dimensions(width, height, state.quality.resolution);
                    state.target = Some(target);
                    if let Some(tx) = state.format_tx.take() {
                        let _ = tx.send(Ok(target));
                    }
                }
                let bytes = buffer_offer();
                let Some(pod) = Pod::from_bytes(&bytes) else {
                    state.fail("Could not request shared-memory screen frames from PipeWire.");
                    return;
                };
                let mut params = [pod];
                if let Err(error) = stream.update_params(&mut params) {
                    state.fail(format!(
                        "Could not request shared-memory screen frames from PipeWire ({error})."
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
                let (Some(target), Some((width, height)), Some(layout)) =
                    (state.target, state.dimensions, state.layout)
                else {
                    return;
                };
                let Some(data) = buffer.datas_mut().first_mut() else {
                    return;
                };
                let data_type = data.type_();
                if data_type == DataType::DmaBuf {
                    state.fail(
                        "This desktop only offers GPU-only screen frames (DMA-BUF), which Linux screen sharing does not support. Try a desktop portal backend that offers shared-memory frames.",
                    );
                    return;
                }
                if data_type != DataType::MemFd && data_type != DataType::MemPtr {
                    state.fail("The shared screen produced an unsupported buffer type.");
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
                    state.fail("The shared screen produced a frame with an invalid row stride.");
                    return;
                }
                let row_pitch = stride as usize;
                let Some(row_bytes) = (width as usize).checked_mul(4) else {
                    state.fail("The shared screen produced a frame with an invalid size.");
                    return;
                };
                if row_pitch < row_bytes {
                    state.fail("The shared screen produced a frame with a short row stride.");
                    return;
                }
                let Some(required) = row_pitch.checked_mul(height as usize) else {
                    state.fail("The shared screen produced a frame with an invalid size.");
                    return;
                };
                if required > chunk_size {
                    state.fail("The shared screen produced an incomplete video frame.");
                    return;
                }
                let max_size = data.as_raw().maxsize as usize;
                if max_size == 0 {
                    state.fail("The shared screen produced a frame with no readable buffer.");
                    return;
                }
                let offset = (chunk.offset() as usize) % max_size;
                let Some(bytes) = data.data() else {
                    state.fail("Could not read the shared screen frame.");
                    return;
                };
                let Some(end) = offset.checked_add(required) else {
                    state.fail("The shared screen produced an invalid frame offset.");
                    return;
                };
                if end > bytes.len() {
                    state.fail("The shared screen produced a truncated video frame.");
                    return;
                }
                let now = Instant::now();
                if let Some(last_sent) = state.last_sent {
                    let interval = frame_interval(state.quality.fps());
                    if now.duration_since(last_sent) < interval {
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
                        target.0,
                        target.1,
                    ),
                    RgbLayout::Rgbx | RgbLayout::Rgba => {
                        match rgb_rows_to_bgra(source, width, height, row_pitch) {
                            Ok(bgra) => scale_bgra_to_fit(
                                &bgra,
                                width,
                                height,
                                (width as usize) * 4,
                                target.0,
                                target.1,
                            ),
                            Err(error) => Err(error),
                        }
                    }
                };
                match pixels {
                    Ok(pixels) => {
                        state.last_sent = Some(now);
                        let _ = state.events.try_send(CaptureEvent::Frame(BgraFrame {
                            width: target.0,
                            height: target.1,
                            pixels,
                        }));
                    }
                    Err(error) => state.fail(error),
                }
            }
        })
        .register()
        .map_err(|error| format!("Could not watch the PipeWire screen stream ({error})."))?;

    let registry = core
        .get_registry()
        .map_err(|error| format!("Could not inspect the PipeWire screen stream ({error})."))?;
    let _registry_listener = registry
        .add_listener_local()
        .global_remove({
            let state = Rc::clone(&state);
            move |id| {
                if id == node_id {
                    state.borrow_mut().fail(
                        "Screen sharing stopped because the selected screen or window is no longer available.",
                    );
                }
            }
        })
        .register();

    let fps = state.borrow().quality.fps();
    let format_bytes: Vec<Vec<u8>> = [
        VideoFormat::BGRx,
        VideoFormat::BGRA,
        VideoFormat::RGBx,
        VideoFormat::RGBA,
    ]
    .into_iter()
    .map(|format| format_offer(format, fps))
    .collect();
    let mut params = format_bytes
        .iter()
        .map(|bytes| {
            Pod::from_bytes(bytes)
                .ok_or_else(|| "Could not build the PipeWire screen format request.".to_owned())
        })
        .collect::<Result<Vec<_>, _>>()?;
    stream
        .connect(
            spa::utils::Direction::Input,
            Some(node_id),
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .map_err(|error| {
            format!("Could not connect to the selected screen or window ({error}).")
        })?;

    main_loop.run();
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires a Wayland or X11 desktop with xdg-desktop-portal ScreenCast and PipeWire"]
    async fn portal_captures_shared_memory_frames() {
        let sources = list_sources().await.expect("portal selection");
        let source = sources
            .into_iter()
            .next()
            .expect("a selected portal screen or window");
        let (width, height, mut events, _audio, handle) =
            start(source, ScreenQuality::default(), true)
                .await
                .expect("PipeWire capture start");
        assert!(width >= 2 && width <= 1920 && width % 2 == 0);
        assert!(height >= 2 && height <= 1080 && height % 2 == 0);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        let frame = loop {
            match tokio::time::timeout_at(deadline, events.recv()).await {
                Ok(Some(CaptureEvent::Frame(frame))) => break frame,
                Ok(Some(CaptureEvent::Stopped(reason))) => {
                    panic!("capture stopped before its first frame: {reason:?}")
                }
                Ok(None) => panic!("capture channel closed before its first frame"),
                Err(_) => panic!("timed out waiting for the first PipeWire frame"),
            }
        };
        assert_eq!((frame.width, frame.height), (width, height));
        assert_eq!(frame.pixels.len(), (width * height * 4) as usize);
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
