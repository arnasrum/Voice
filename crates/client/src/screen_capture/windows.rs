//! Windows Graphics Capture (WGC) picker and publisher on Windows 10/11.

use std::{
    collections::HashMap,
    mem::size_of,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use windows::{
    Graphics::Capture::{GraphicsCaptureItem, GraphicsCapturePicker, GraphicsCaptureSession},
    Win32::{
        Foundation::{
            ERROR_CLASS_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
        },
        System::{
            Com::CoIncrementMTAUsage,
            LibraryLoader::GetModuleHandleW,
            Threading::GetCurrentThreadId,
            WinRT::{RO_INIT_MULTITHREADED, RoInitialize},
        },
        UI::{
            Shell::IInitializeWithWindow,
            WindowsAndMessaging::{
                CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow,
                DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, PostThreadMessageW,
                RegisterClassExW, TranslateMessage, WM_DESTROY, WM_QUIT, WNDCLASSEXW,
                WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
            },
        },
    },
    core::{Error, HRESULT, Interface, w},
};
use windows_capture::{
    capture::{Context, GraphicsCaptureApiError, GraphicsCaptureApiHandler},
    frame::Frame,
    graphics_capture_api::{GraphicsCaptureApi, InternalCaptureControl},
    monitor::Monitor,
    settings::{
        CaptureItemTypes, ColorFormat, CursorCaptureSettings, DirtyRegionSettings,
        DrawBorderSettings, MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
        TryIntoCaptureItemWithType,
    },
};
use windows_future::AsyncStatus;

use super::{
    AudioFrame, BgraFrame, CaptureEvent, FRAME_QUEUE, ScreenQuality, ScreenSource, ScreenSourceId,
    fit_dimensions, frame_interval, scale_bgra_to_fit,
};

pub(crate) const USES_NATIVE_PICKER: bool = true;

pub(crate) fn audio_supported() -> bool {
    supported()
}

fn active_picker_cancel() -> &'static Mutex<Option<Arc<AtomicBool>>> {
    static ACTIVE: OnceLock<Mutex<Option<Arc<AtomicBool>>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(None))
}

pub(crate) fn cancel_native_picker() {
    if let Some(cancel) = active_picker_cancel().lock().unwrap().as_ref() {
        cancel.store(true, Ordering::SeqCst);
    }
}

struct PickerCancelRegistration(Arc<AtomicBool>);

impl Drop for PickerCancelRegistration {
    fn drop(&mut self) {
        let mut active = active_picker_cancel().lock().unwrap();
        if active
            .as_ref()
            .is_some_and(|cancel| Arc::ptr_eq(cancel, &self.0))
        {
            *active = None;
        }
    }
}

pub(crate) fn discard_native_sources() {}

const PICKER_CLASS: windows::core::PCWSTR = w!("voice-screen-picker-window");
const PICKER_TITLE: windows::core::PCWSTR = w!("Voice Screen Picker");
const PENDING_TIMEOUT: Duration = Duration::from_secs(60);
const CANCELLED_HRESULT: u32 = 0x8007_04C7;
const ACCESS_DENIED_HRESULT: u32 = 0x8007_0005;

pub(crate) fn supported() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        ensure_winrt().is_ok() && GraphicsCaptureSession::IsSupported().unwrap_or(false)
    })
}

pub(crate) async fn list_sources() -> Result<Vec<ScreenSource>, String> {
    if !supported() {
        return Err("Screen sharing is not available on this Windows version.".into());
    }
    prune_pending();

    let cancel = Arc::new(AtomicBool::new(false));
    *active_picker_cancel().lock().unwrap() = Some(Arc::clone(&cancel));
    let _cancel_registration = PickerCancelRegistration(Arc::clone(&cancel));
    let (meta_tx, meta_rx) = tokio::sync::oneshot::channel();
    let (commands, command_rx) = mpsc::channel();
    let host_cancel = Arc::clone(&cancel);
    let thread = thread::Builder::new()
        .name("voice-screen-picker".into())
        .spawn(move || picker_host(command_rx, meta_tx, host_cancel))
        .map_err(|_| "Could not start the screen picker.".to_owned())?;

    let meta = match meta_rx.await {
        Ok(Ok(Some(meta))) => meta,
        Ok(Ok(None)) => {
            let _ = thread.join();
            return Ok(Vec::new());
        }
        Ok(Err(error)) => {
            let _ = thread.join();
            return Err(error);
        }
        Err(_) => {
            let _ = thread.join();
            return Err("The screen picker stopped unexpectedly. Try again.".into());
        }
    };
    if cancel.load(Ordering::SeqCst) {
        drop(commands);
        let _ = thread.join();
        return Ok(Vec::new());
    }

    let id = NEXT_NATIVE_ID.fetch_add(1, Ordering::Relaxed);
    pending_sources().lock().unwrap().insert(
        id,
        PendingSource {
            commands,
            thread: Some(thread),
            thread_id: meta.thread_id,
            width: meta.width,
            height: meta.height,
            created: Instant::now(),
        },
    );
    Ok(vec![ScreenSource {
        id: ScreenSourceId::Native(id),
        title: meta.title,
        subtitle: "Screen or window".into(),
        is_main: false,
    }])
}

pub(crate) async fn start(
    source: ScreenSource,
    quality: ScreenQuality,
    capture_audio: bool,
) -> Result<
    (
        u32,
        u32,
        tokio::sync::mpsc::Receiver<CaptureEvent>,
        Option<tokio::sync::mpsc::Receiver<AudioFrame>>,
        CaptureHandle,
    ),
    String,
> {
    let ScreenSourceId::Native(id) = source.id else {
        return Err("Use the Windows screen picker to choose a screen or window.".into());
    };
    let pending = pending_sources()
        .lock()
        .unwrap()
        .remove(&id)
        .ok_or_else(|| {
            "That screen or window is no longer available. Start sharing again.".to_owned()
        })?;
    let PendingSource {
        commands,
        mut thread,
        thread_id,
        width: native_width,
        height: native_height,
        ..
    } = pending;
    let (width, height) = fit_dimensions(native_width, native_height, quality.resolution);
    let (events, receiver) = tokio::sync::mpsc::channel(FRAME_QUEUE);
    let stop = Arc::new(AtomicBool::new(false));
    if commands
        .send(HostCommand::Start {
            target_width: width,
            target_height: height,
            fps: quality.fps(),
            events,
            stop: Arc::clone(&stop),
        })
        .is_err()
    {
        if let Some(handle) = thread.take() {
            let _ = handle.join();
        }
        return Err("The screen picker closed before sharing started. Start sharing again.".into());
    }
    let (audio, audio_handle) = if capture_audio {
        start_loopback()
    } else {
        (None, None)
    };
    Ok((
        width,
        height,
        receiver,
        audio,
        CaptureHandle {
            stop,
            thread_id,
            thread,
            _audio: audio_handle,
        },
    ))
}

struct AudioHandle {
    stop: Arc<AtomicBool>,
    _thread: Option<JoinHandle<()>>,
}

impl Drop for AudioHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn start_loopback() -> (
    Option<tokio::sync::mpsc::Receiver<AudioFrame>>,
    Option<AudioHandle>,
) {
    let (tx, rx) = tokio::sync::mpsc::channel(32);
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let thread = thread::Builder::new()
        .name("voice-screen-audio".into())
        .spawn(move || {
            if let Err(error) = run_loopback(tx, thread_stop) {
                eprintln!("Screen audio capture is unavailable: {error}");
            }
        });
    match thread {
        Ok(thread) => (
            Some(rx),
            Some(AudioHandle {
                stop,
                _thread: Some(thread),
            }),
        ),
        Err(_) => (None, None),
    }
}

fn run_loopback(
    tx: tokio::sync::mpsc::Sender<AudioFrame>,
    stop: Arc<AtomicBool>,
) -> Result<(), String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "No default output device is available.".to_owned())?;
    let default = device
        .default_output_config()
        .map_err(|error| format!("Could not read the output format: {error}"))?;
    let sample_format = default.sample_format();
    let config = default.config();
    let rate = config.sample_rate.0;
    let channels = usize::from(config.channels);
    macro_rules! open {
        ($sample:ty) => {
            build_loopback_stream::<$sample>(&device, &config, tx, rate, channels)
        };
    }
    let stream = match sample_format {
        cpal::SampleFormat::F32 => open!(f32),
        cpal::SampleFormat::F64 => open!(f64),
        cpal::SampleFormat::I8 => open!(i8),
        cpal::SampleFormat::I16 => open!(i16),
        cpal::SampleFormat::I32 => open!(i32),
        cpal::SampleFormat::I64 => open!(i64),
        cpal::SampleFormat::U8 => open!(u8),
        cpal::SampleFormat::U16 => open!(u16),
        cpal::SampleFormat::U32 => open!(u32),
        cpal::SampleFormat::U64 => open!(u64),
        other => Err(format!("Unsupported output sample format: {other}")),
    }?;
    stream
        .play()
        .map_err(|error| format!("Could not start system audio capture: {error}"))?;
    while !stop.load(Ordering::Acquire) {
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn build_loopback_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    tx: tokio::sync::mpsc::Sender<AudioFrame>,
    rate: u32,
    channels: usize,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample + Send + 'static,
    f32: cpal::FromSample<T>,
{
    use cpal::traits::DeviceTrait;
    use cpal::{FromSample, Sample};
    device
        .build_input_stream::<T, _, _>(
            config,
            move |data: &[T], _| {
                let frames = data.len() / channels;
                let mut samples = Vec::with_capacity(frames * 2);
                for frame in data.chunks_exact(channels) {
                    let left = f32::from_sample(frame[0]);
                    let right = if channels > 1 {
                        f32::from_sample(frame[1])
                    } else {
                        left
                    };
                    samples.push(left);
                    samples.push(right);
                }
                if !samples.is_empty() {
                    let _ = tx.try_send(AudioFrame {
                        sample_rate: rate,
                        samples,
                    });
                }
            },
            |_error| {},
            None,
        )
        .map_err(|error| format!("Could not open system audio loopback: {error}"))
}

pub(crate) async fn source_exists(id: &ScreenSourceId) -> bool {
    matches!(id, ScreenSourceId::Native(_))
}

static NEXT_NATIVE_ID: AtomicU64 = AtomicU64::new(1);

fn pending_sources() -> &'static Mutex<HashMap<u64, PendingSource>> {
    static PENDING: OnceLock<Mutex<HashMap<u64, PendingSource>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

fn prune_pending() {
    let now = Instant::now();
    pending_sources().lock().unwrap().retain(|_, pending| {
        now.duration_since(pending.created) < PENDING_TIMEOUT + Duration::from_secs(15)
    });
}

struct PendingSource {
    commands: mpsc::Sender<HostCommand>,
    thread: Option<JoinHandle<()>>,
    thread_id: u32,
    width: u32,
    height: u32,
    created: Instant,
}

struct PickedMeta {
    thread_id: u32,
    title: String,
    width: u32,
    height: u32,
}

enum HostCommand {
    Start {
        target_width: u32,
        target_height: u32,
        fps: u32,
        events: tokio::sync::mpsc::Sender<CaptureEvent>,
        stop: Arc<AtomicBool>,
    },
}

pub(crate) struct CaptureHandle {
    stop: Arc<AtomicBool>,
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
    _audio: Option<AudioHandle>,
}

impl Drop for CaptureHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let running = self
            .thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished());
        if running {
            unsafe {
                let _ = PostThreadMessageW(
                    self.thread_id,
                    WM_QUIT,
                    WPARAM::default(),
                    LPARAM::default(),
                );
            }
        }
        // Drop runs on the client's single-threaded worker runtime. The capture
        // thread releases WGC resources after WM_QUIT and exits on its own.
        let _ = self.thread.take();
    }
}

fn ensure_winrt() -> Result<(), String> {
    static MTA: OnceLock<Result<(), String>> = OnceLock::new();
    MTA.get_or_init(|| unsafe {
        CoIncrementMTAUsage()
            .map(|_| ())
            .map_err(|error| format!("Windows screen sharing could not initialize ({error})."))
    })
    .clone()?;
    std::thread_local! {
        static INITIALIZED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    INITIALIZED.with(|initialized| {
        if initialized.get() {
            return Ok(());
        }
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }
            .map_err(|error| format!("Windows screen sharing could not initialize ({error})."))?;
        initialized.set(true);
        Ok(())
    })
}

fn picker_host(
    commands: mpsc::Receiver<HostCommand>,
    meta_tx: tokio::sync::oneshot::Sender<Result<Option<PickedMeta>, String>>,
    cancel: Arc<AtomicBool>,
) {
    if cancel.load(Ordering::SeqCst) {
        let _ = meta_tx.send(Ok(None));
        return;
    }
    if let Err(error) = ensure_winrt() {
        let _ = meta_tx.send(Err(error));
        return;
    }
    let thread_id = unsafe { GetCurrentThreadId() };
    let owner = match create_owner_window() {
        Ok(owner) => owner,
        Err(error) => {
            let _ = meta_tx.send(Err(error));
            return;
        }
    };
    let item = match show_picker(owner.0, &cancel) {
        Ok(Some(item)) => item,
        Ok(None) => {
            let _ = meta_tx.send(Ok(None));
            return;
        }
        Err(error) => {
            let _ = meta_tx.send(Err(error));
            return;
        }
    };
    let size = match item.Size() {
        Ok(size) => size,
        Err(error) => {
            let _ = meta_tx.send(Err(format!(
                "Windows could not read the selected screen or window ({error}). Try again."
            )));
            return;
        }
    };
    if size.Width < 2 || size.Height < 2 {
        let _ = meta_tx.send(Err(
            "That screen or window is too small to share. Choose another source.".into(),
        ));
        return;
    }
    let title = item
        .DisplayName()
        .ok()
        .map(|name| name.to_string_lossy())
        .unwrap_or_default();
    let title = if title.trim().is_empty() {
        "Selected screen or window".to_owned()
    } else {
        title.trim().to_owned()
    };
    let meta = PickedMeta {
        thread_id,
        title: title.clone(),
        width: size.Width as u32,
        height: size.Height as u32,
    };
    if meta_tx.send(Ok(Some(meta))).is_err() {
        return;
    }

    let Ok(HostCommand::Start {
        target_width,
        target_height,
        fps,
        events,
        stop,
    }) = commands.recv_timeout(PENDING_TIMEOUT)
    else {
        return;
    };
    let selected = match Monitor::primary() {
        Ok(monitor) => SelectedItem::new(item, CaptureItemTypes::Monitor(monitor)),
        Err(error) => {
            let _ = events.blocking_send(CaptureEvent::Stopped(Some(format!(
                "Windows could not prepare the selected screen or window ({error}). Try again."
            ))));
            return;
        }
    };
    if let Err(error) = run_capture(
        selected,
        &title,
        target_width,
        target_height,
        fps,
        events.clone(),
        Arc::clone(&stop),
    ) {
        if !stop.load(Ordering::SeqCst) {
            let _ = events.blocking_send(CaptureEvent::Stopped(Some(error)));
        }
    }
}

struct OwnerWindow(HWND);

impl Drop for OwnerWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                // Drain messages for this thread before it exits.
            }
        }
    }
}

unsafe extern "system" fn picker_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_DESTROY {
        LRESULT(0)
    } else {
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }
}

fn create_owner_window() -> Result<OwnerWindow, String> {
    let hinstance = unsafe { GetModuleHandleW(None) }
        .map_err(|error| format!("Could not open the screen picker ({error})."))?;
    let class = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(picker_window_proc),
        hInstance: HINSTANCE(hinstance.0),
        lpszClassName: PICKER_CLASS,
        ..Default::default()
    };
    if unsafe { RegisterClassExW(&class) } == 0 {
        let error = unsafe { GetLastError() };
        if error != ERROR_CLASS_ALREADY_EXISTS {
            return Err(format!(
                "Could not register the screen picker window ({error:?})."
            ));
        }
    }
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            PICKER_CLASS,
            PICKER_TITLE,
            WS_POPUP | WS_VISIBLE,
            -69000,
            -69000,
            0,
            0,
            None,
            None,
            Some(HINSTANCE(hinstance.0)),
            None,
        )
    }
    .map_err(|error| format!("Could not create the screen picker window ({error})."))?;
    Ok(OwnerWindow(hwnd))
}

fn pump_thread_messages() -> bool {
    let mut pumped = false;
    let mut message = MSG::default();
    unsafe {
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
            pumped = true;
        }
    }
    pumped
}

fn show_picker(owner: HWND, cancel: &AtomicBool) -> Result<Option<GraphicsCaptureItem>, String> {
    if cancel.load(Ordering::SeqCst) {
        return Ok(None);
    }
    if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
        return Err(
            "Screen sharing is not available on this Windows version. It requires Windows 10 version 1803 or later."
                .into(),
        );
    }
    let picker = GraphicsCapturePicker::new()
        .map_err(|error| picker_failure("Could not open the screen picker", error))?;
    let initialize: IInitializeWithWindow = picker
        .cast()
        .map_err(|error| picker_failure("Could not initialize the screen picker", error))?;
    unsafe { initialize.Initialize(owner) }.map_err(|error| {
        picker_failure("Could not attach the screen picker to the window", error)
    })?;
    let operation = picker
        .PickSingleItemAsync()
        .map_err(|error| picker_failure("Could not open the screen picker", error))?;

    loop {
        if cancel.load(Ordering::SeqCst) {
            let _ = operation.Cancel();
            let deadline = Instant::now() + Duration::from_millis(500);
            while Instant::now() < deadline {
                match operation.Status() {
                    Ok(AsyncStatus::Started) => {
                        let _ = pump_thread_messages();
                        thread::sleep(Duration::from_millis(2));
                    }
                    _ => break,
                }
            }
            return Ok(None);
        }
        match operation
            .Status()
            .map_err(|error| picker_failure("Could not read the screen picker result", error))?
        {
            AsyncStatus::Started => {
                if !pump_thread_messages() {
                    thread::sleep(Duration::from_millis(2));
                }
            }
            AsyncStatus::Completed => break,
            AsyncStatus::Canceled => return Ok(None),
            AsyncStatus::Error => {
                let code = operation.ErrorCode().unwrap_or_else(|error| error.code());
                if is_cancelled(code) {
                    return Ok(None);
                }
                return Err(picker_failure(
                    "The screen picker failed",
                    Error::from(code),
                ));
            }
            _ => thread::sleep(Duration::from_millis(2)),
        }
    }
    match operation.GetResults() {
        Ok(item) => Ok(Some(item)),
        Err(error) if is_cancelled(error.code()) => Ok(None),
        Err(error) => Err(picker_failure("The screen picker failed", error)),
    }
}

fn is_cancelled(code: HRESULT) -> bool {
    let raw = code.0 as u32;
    raw == CANCELLED_HRESULT || raw == 0x8000_4004 // E_ABORT
}

fn picker_failure(context: &str, error: Error) -> String {
    let code = error.code();
    if code.0 as u32 == ACCESS_DENIED_HRESULT {
        return "Windows denied screen sharing permission. Check that screen capture is allowed for Voice in Windows settings, then try again."
            .into();
    }
    if code.0 == 0 {
        return format!(
            "{context}: the Windows screen picker is unavailable in this desktop session. Try again from an interactive Windows desktop."
        );
    }
    format!(
        "{context} ({error}). Check that screen capture is allowed in Windows settings and try again."
    )
}

struct SelectedItem {
    item: Option<GraphicsCaptureItem>,
    kind: Option<CaptureItemTypes>,
}

impl SelectedItem {
    fn new(item: GraphicsCaptureItem, kind: CaptureItemTypes) -> Self {
        Self {
            item: Some(item),
            kind: Some(kind),
        }
    }
}

impl TryIntoCaptureItemWithType for SelectedItem {
    fn try_into_capture_item(
        mut self,
    ) -> Result<(GraphicsCaptureItem, CaptureItemTypes), windows::core::Error> {
        let item = self
            .item
            .take()
            .ok_or_else(|| Error::from(windows::Win32::Foundation::E_FAIL))?;
        let kind = self
            .kind
            .take()
            .ok_or_else(|| Error::from(windows::Win32::Foundation::E_FAIL))?;
        Ok((item, kind))
    }
}

struct CaptureFlags {
    events: tokio::sync::mpsc::Sender<CaptureEvent>,
    target_width: u32,
    target_height: u32,
    fps: u32,
    stop: Arc<AtomicBool>,
}

struct RawFrame {
    width: u32,
    height: u32,
    row_pitch: usize,
    pixels: Vec<u8>,
}

struct MailboxState {
    latest: Option<RawFrame>,
    closed: bool,
}

type FrameMailbox = Arc<(Mutex<MailboxState>, Condvar)>;

struct CaptureHandler {
    events: tokio::sync::mpsc::Sender<CaptureEvent>,
    mailbox: FrameMailbox,
    stop: Arc<AtomicBool>,
}

impl GraphicsCaptureApiHandler for CaptureHandler {
    type Flags = CaptureFlags;
    type Error = String;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        let mailbox: FrameMailbox = Arc::new((
            Mutex::new(MailboxState {
                latest: None,
                closed: false,
            }),
            Condvar::new(),
        ));
        let pump_mailbox = Arc::clone(&mailbox);
        let pump_events = ctx.flags.events.clone();
        let target_width = ctx.flags.target_width;
        let target_height = ctx.flags.target_height;
        let fps = ctx.flags.fps;
        thread::Builder::new()
            .name("voice-screen-scale".into())
            .spawn(move || pump_frames(pump_mailbox, pump_events, target_width, target_height, fps))
            .map_err(|_| "Could not start the screen frame processor.".to_owned())?;
        Ok(Self {
            events: ctx.flags.events,
            mailbox,
            stop: ctx.flags.stop,
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        _capture_control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        if self.stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        if frame.color_format() != ColorFormat::Bgra8 {
            return Err("Windows returned an unsupported screen frame format.".into());
        }
        let mut buffer = frame
            .buffer()
            .map_err(|error| format!("Could not read the shared screen ({error})."))?;
        let raw = RawFrame {
            width: buffer.width(),
            height: buffer.height(),
            row_pitch: buffer.row_pitch() as usize,
            pixels: buffer.as_raw_buffer().to_vec(),
        };
        let (lock, wake) = &*self.mailbox;
        let mut state = lock.lock().unwrap();
        if state.closed {
            return Ok(());
        }
        state.latest = Some(raw);
        wake.notify_all();
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        close_mailbox(&self.mailbox);
        let _ = self.events.blocking_send(CaptureEvent::Stopped(Some(
            "Screen sharing stopped because the shared screen or window was closed or capture was stopped."
                .into(),
        )));
        Ok(())
    }
}

impl Drop for CaptureHandler {
    fn drop(&mut self) {
        close_mailbox(&self.mailbox);
    }
}

fn close_mailbox(mailbox: &FrameMailbox) {
    let (lock, wake) = &**mailbox;
    let mut state = lock.lock().unwrap();
    state.closed = true;
    state.latest = None;
    wake.notify_all();
}

fn pump_frames(
    mailbox: FrameMailbox,
    events: tokio::sync::mpsc::Sender<CaptureEvent>,
    target_width: u32,
    target_height: u32,
    fps: u32,
) {
    let interval = frame_interval(fps);
    let mut last_sent: Option<Instant> = None;
    loop {
        let raw = {
            let (lock, wake) = &*mailbox;
            let mut state = lock.lock().unwrap();
            loop {
                if state.closed {
                    return;
                }
                if state.latest.is_some() {
                    if let Some(last) = last_sent {
                        let due = last + interval;
                        let now = Instant::now();
                        if now < due {
                            let (guard, _) = wake.wait_timeout(state, due - now).unwrap();
                            state = guard;
                            continue;
                        }
                    }
                    break state.latest.take().unwrap();
                }
                state = wake.wait(state).unwrap();
            }
        };
        let pixels = match scale_bgra_to_fit(
            &raw.pixels,
            raw.width,
            raw.height,
            raw.row_pitch,
            target_width,
            target_height,
        ) {
            Ok(pixels) => pixels,
            Err(error) => {
                let _ = events.blocking_send(CaptureEvent::Stopped(Some(error)));
                return;
            }
        };
        last_sent = Some(Instant::now());
        if events
            .blocking_send(CaptureEvent::Frame(BgraFrame {
                width: target_width,
                height: target_height,
                pixels,
            }))
            .is_err()
        {
            return;
        }
    }
}

fn run_capture(
    selected: SelectedItem,
    title: &str,
    target_width: u32,
    target_height: u32,
    fps: u32,
    events: tokio::sync::mpsc::Sender<CaptureEvent>,
    stop: Arc<AtomicBool>,
) -> Result<(), String> {
    let update_interval =
        if GraphicsCaptureApi::is_minimum_update_interval_supported().unwrap_or(false) {
            MinimumUpdateIntervalSettings::Custom(frame_interval(fps))
        } else {
            MinimumUpdateIntervalSettings::Default
        };
    let settings = Settings::new(
        selected,
        CursorCaptureSettings::Default,
        DrawBorderSettings::Default,
        SecondaryWindowSettings::Default,
        update_interval,
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        CaptureFlags {
            events,
            target_width,
            target_height,
            fps,
            stop,
        },
    );
    <CaptureHandler as GraphicsCaptureApiHandler>::start(settings)
        .map_err(|error| capture_failure(error, title))
}

fn capture_failure(error: GraphicsCaptureApiError<String>, title: &str) -> String {
    match error {
        GraphicsCaptureApiError::NewHandlerError(message)
        | GraphicsCaptureApiError::FrameHandlerError(message) => message,
        other => {
            let detail = other.to_string();
            if detail.contains("not supported") || detail.contains("Unsupported") {
                "Screen sharing is not available on this Windows version. It requires Windows 10 version 1803 or later, and the graphics device must support graphics capture."
                    .into()
            } else {
                format!(
                    "Windows could not start sharing \"{title}\" ({detail}). Try choosing it again or pick another source."
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc as std_mpsc;
    use windows::{
        Win32::{
            Foundation::COLORREF,
            Graphics::Gdi::CreateSolidBrush,
            UI::WindowsAndMessaging::{WS_EX_APPWINDOW, WS_OVERLAPPEDWINDOW},
        },
        core::w,
    };

    struct TestWindow {
        hwnd: usize,
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl TestWindow {
        fn new() -> Self {
            let (ready_tx, ready_rx) = std_mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            let thread_stop = Arc::clone(&stop);
            let thread = thread::Builder::new()
                .name("voice-capture-test-window".into())
                .spawn(move || unsafe {
                    let hinstance = GetModuleHandleW(None).expect("module handle");
                    let brush = CreateSolidBrush(COLORREF(0x0000_00ff));
                    let class = WNDCLASSEXW {
                        cbSize: size_of::<WNDCLASSEXW>() as u32,
                        style: CS_HREDRAW | CS_VREDRAW,
                        lpfnWndProc: Some(picker_window_proc),
                        hInstance: HINSTANCE(hinstance.0),
                        hbrBackground: brush,
                        lpszClassName: w!("VoiceCaptureTestWindow"),
                        ..Default::default()
                    };
                    if RegisterClassExW(&class) == 0 {
                        let error = GetLastError();
                        assert_eq!(
                            error, ERROR_CLASS_ALREADY_EXISTS,
                            "register test window class"
                        );
                    }
                    let hwnd = CreateWindowExW(
                        WS_EX_APPWINDOW,
                        w!("VoiceCaptureTestWindow"),
                        w!("Voice Capture Test"),
                        WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                        80,
                        80,
                        1280,
                        720,
                        None,
                        None,
                        Some(HINSTANCE(hinstance.0)),
                        None,
                    )
                    .expect("create test window");
                    ready_tx.send(hwnd.0 as usize).expect("send window handle");
                    loop {
                        let mut message = MSG::default();
                        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                            let _ = TranslateMessage(&message);
                            DispatchMessageW(&message);
                        }
                        if thread_stop.load(Ordering::SeqCst) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(10));
                    }
                    let _ = DestroyWindow(hwnd);
                })
                .expect("spawn test window thread");
            let hwnd = ready_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("test window thread ready");
            Self {
                hwnd,
                stop,
                thread: Some(thread),
            }
        }

        fn hwnd(&self) -> HWND {
            HWND(self.hwnd as *mut std::ffi::c_void)
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    struct CaptureRun {
        receiver: tokio::sync::mpsc::Receiver<CaptureEvent>,
        stop: Arc<AtomicBool>,
        thread_id: u32,
        done: std_mpsc::Receiver<Result<(), String>>,
        thread: JoinHandle<()>,
        width: u32,
        height: u32,
    }

    impl CaptureRun {
        fn start(hwnd: usize) -> Self {
            let quality = ScreenQuality::default();
            let (width, height) = fit_dimensions(640, 360, quality.resolution);
            let (events, receiver) = tokio::sync::mpsc::channel(FRAME_QUEUE);
            let stop = Arc::new(AtomicBool::new(false));
            let capture_stop = Arc::clone(&stop);
            let (thread_id_tx, thread_id_rx) = std_mpsc::channel();
            let (done_tx, done_rx) = std_mpsc::channel();
            let thread = thread::Builder::new()
                .name("voice-screen-capture-test".into())
                .spawn(move || {
                    let thread_id = unsafe { GetCurrentThreadId() };
                    let _ = thread_id_tx.send(thread_id);
                    let result = (|| -> Result<(), String> {
                        ensure_winrt()?;
                        let capture_window = windows_capture::window::Window::from_raw_hwnd(
                            hwnd as *mut std::ffi::c_void,
                        );
                        let (item, _) = capture_window
                            .try_into_capture_item()
                            .map_err(|error| format!("Could not create a capture item: {error}"))?;
                        let monitor = Monitor::primary().map_err(|error| {
                            format!("Could not find the primary monitor: {error}")
                        })?;
                        run_capture(
                            SelectedItem::new(item, CaptureItemTypes::Monitor(monitor)),
                            "Voice Capture Test",
                            width,
                            height,
                            quality.fps(),
                            events,
                            capture_stop,
                        )
                    })();
                    let _ = done_tx.send(result);
                })
                .expect("spawn capture thread");
            let thread_id = thread_id_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("capture thread id");
            Self {
                receiver,
                stop,
                thread_id,
                done: done_rx,
                thread,
                width,
                height,
            }
        }

        async fn wait_for_red_frame(&mut self) -> BgraFrame {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "timed out waiting for a red captured frame"
                );
                let event = tokio::time::timeout(remaining, self.receiver.recv())
                    .await
                    .expect("timed out waiting for a captured frame")
                    .expect("capture stopped before delivering a frame");
                match event {
                    CaptureEvent::Frame(frame) => {
                        let lit = frame
                            .pixels
                            .chunks_exact(4)
                            .filter(|pixel| pixel[2] > 100 && pixel[0] < 80)
                            .count();
                        if lit > 1000 {
                            return frame;
                        }
                    }
                    CaptureEvent::Stopped(error) => panic!("capture stopped early: {error:?}"),
                }
            }
        }

        fn stop(self) -> Result<(), String> {
            self.stop.store(true, Ordering::SeqCst);
            unsafe {
                let _ = PostThreadMessageW(
                    self.thread_id,
                    WM_QUIT,
                    WPARAM::default(),
                    LPARAM::default(),
                );
            }
            let result = self
                .done
                .recv_timeout(Duration::from_secs(10))
                .expect("capture thread did not stop promptly");
            let _ = self.thread.join();
            result
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn graphics_capture_delivers_a_scaled_frame_from_a_window() {
        assert!(
            supported(),
            "Windows Graphics Capture is unavailable on this runner"
        );
        ensure_winrt().expect("initialize WinRT");
        let window = TestWindow::new();
        thread::sleep(Duration::from_millis(250));
        let mut capture = CaptureRun::start(window.hwnd().0 as usize);

        let frame = capture.wait_for_red_frame().await;
        assert_eq!((frame.width, frame.height), (capture.width, capture.height));
        assert_eq!(
            frame.pixels.len(),
            (capture.width * capture.height * 4) as usize,
            "frame should be tightly packed BGRA"
        );

        let result = capture.stop();
        assert!(result.is_ok(), "capture ended with an error: {result:?}");
        drop(window);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn closing_the_shared_window_stops_capture() {
        assert!(
            supported(),
            "Windows Graphics Capture is unavailable on this runner"
        );
        ensure_winrt().expect("initialize WinRT");
        let window = TestWindow::new();
        thread::sleep(Duration::from_millis(250));
        let mut capture = CaptureRun::start(window.hwnd().0 as usize);
        let _ = capture.wait_for_red_frame().await;

        drop(window);
        let deadline = Instant::now() + Duration::from_secs(15);
        let stopped = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "capture did not stop after window close"
            );
            let event = tokio::time::timeout(remaining, capture.receiver.recv())
                .await
                .expect("timed out waiting for capture stop")
                .expect("capture channel closed without a stop event");
            if let CaptureEvent::Stopped(error) = event {
                break error;
            }
        };
        assert!(
            stopped
                .as_deref()
                .is_some_and(|message| message.contains("closed") || message.contains("stopped")),
            "unexpected stop reason: {stopped:?}"
        );
        let result = capture
            .done
            .recv_timeout(Duration::from_secs(10))
            .expect("capture thread did not stop after window close");
        assert!(result.is_ok(), "capture ended with an error: {result:?}");
        let _ = capture.thread.join();
    }

    #[test]
    fn picker_errors_are_actionable() {
        let denied = Error::from_hresult(HRESULT(ACCESS_DENIED_HRESULT as i32));
        let message = picker_failure("Could not open the screen picker", denied);
        assert!(
            message.contains("denied screen sharing permission"),
            "{message}"
        );
        let unavailable = picker_failure(
            "Could not open the screen picker",
            Error::from_hresult(HRESULT(0)),
        );
        assert!(
            unavailable.contains("interactive Windows desktop"),
            "{unavailable}"
        );
        assert!(is_cancelled(HRESULT(CANCELLED_HRESULT as i32)));
        assert!(is_cancelled(HRESULT(0x8000_4004u32 as i32)));
        assert!(!is_cancelled(HRESULT(0x8000_0001u32 as i32)));
    }
}
