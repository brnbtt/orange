//! Orange's native notification-area icon and menu.
//!
//! A hidden Win32 tool window owns the icon and the native popup menu. Its
//! thread handles shell callbacks and teardown independently of GPUI.
//!
//! Clicks are reported back through a channel rather than touching the UI
//! directly, so the GPUI side stays in charge of its own state.

use crate::sound::{self, HoverCue, HoverStyle, UiCue};
use crate::{i18n::Locale, ui};
use anyhow::{Context, Result};
use std::cell::{Cell, RefCell};
use std::io::Write;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::mpsc::{
    channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError,
};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, SetLastError, COLORREF, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, HANDLE,
    HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
    WPARAM,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcessId, GetCurrentThreadId, OpenEventW, SetEvent,
    WaitForSingleObject, EVENT_MODIFY_STATE,
};
use windows::Win32::UI::Accessibility::{
    HCF_HIGHCONTRASTON, HIGHCONTRASTW, MSAAMENUINFO, MSAA_MENU_SIG,
};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_SELECTED, ODT_MENU};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconGetRect, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP,
    NIM_ADD, NIM_DELETE, NIM_SETFOCUS, NIM_SETVERSION, NINF_KEY, NIN_SELECT, NOTIFYICONDATAW,
    NOTIFYICONIDENTIFIER, NOTIFYICON_VERSION_4,
};
use windows::Win32::UI::WindowsAndMessaging::*;

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
const FINAL_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
const DESTROY_ATTEMPTS: u32 = 20;
const MESSAGE_WAIT_MS: u32 = 1_000;

const ID_SHOW: u32 = 1;
const ID_SETTINGS: u32 = 2;
const ID_QUIT: u32 = 3;
const WAKE_SHUTDOWN: u32 = WM_APP + 1;
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientEvent {
    /// Left click, or "Open" from the menu.
    Show,
    Settings,
    Quit,
}

static TRAY_CLASS_RESULT: OnceLock<std::result::Result<(), u32>> = OnceLock::new();
static TRAY_MESSAGE_RESULT: OnceLock<std::result::Result<u32, u32>> = OnceLock::new();

#[cfg(test)]
type MenuObserver = Sender<(u32, usize)>;

struct ClientContext {
    events: RefCell<Option<Sender<ClientEvent>>>,
    menu_hovers: RefCell<Option<SyncSender<MenuHover>>>,
    locale: Arc<Mutex<Locale>>,
    icon_added: Cell<bool>,
    version_4: Cell<bool>,
    menu_active: Cell<bool>,
    cleaned: Cell<bool>,
    shutdown_event: isize,
    #[cfg(test)]
    menu_observer: Option<MenuObserver>,
}

impl ClientContext {
    fn shutdown_requested(&self) -> bool {
        // The worker borrows this handle from Client for its entire lifetime.
        unsafe { WaitForSingleObject(HANDLE(self.shutdown_event as *mut _), 0) != WAIT_TIMEOUT }
    }

    fn disconnect_events(&self) {
        self.events.borrow_mut().take();
        self.menu_hovers.borrow_mut().take();
    }

    unsafe fn cleanup(&self, hwnd: HWND) {
        if self.cleaned.replace(true) {
            return;
        }
        self.disconnect_events();
        if self.icon_added.replace(false) {
            let data = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                ..Default::default()
            };
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        }
    }
}

struct OwnedIcon(Option<HICON>);

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        if let Some(icon) = self.0.take() {
            unsafe {
                let _ = DestroyIcon(icon);
            }
        }
    }
}

/// Owns one client window, its events, and its native message-loop thread.
pub struct Client {
    hwnd: isize,
    events: Receiver<ClientEvent>,
    locale: Arc<Mutex<Locale>>,
    worker: Option<JoinHandle<std::result::Result<(), String>>>,
    shutdown_event: Option<OwnedHandle>,
    cleanup_error: Option<String>,
}

impl Client {
    /// Install the client icon and start its native message loop.
    pub fn install() -> Result<Self> {
        Self::install_inner(
            true,
            #[cfg(test)]
            None,
        )
    }

    fn install_inner(
        add_icon: bool,
        #[cfg(test)] menu_observer: Option<MenuObserver>,
    ) -> Result<Self> {
        let (event_tx, events) = channel();
        let (ready_tx, ready_rx) = channel::<Result<isize>>();
        let locale = Arc::new(Mutex::new(Locale::detect()));
        let worker_locale = Arc::clone(&locale);
        // SAFETY: CreateEventW returns a new owning handle. from_raw_handle
        // transfers that sole ownership into OwnedHandle exactly once.
        let shutdown_event = unsafe {
            let handle = CreateEventW(None, true, false, PCWSTR::null())?;
            OwnedHandle::from_raw_handle(handle.0)
        };
        let shutdown_handle = shutdown_event.as_raw_handle() as isize;
        let worker = std::thread::spawn(move || {
            std::thread::scope(|scope| {
                // The native menu has its own modal loop. Deliver feedback
                // promptly without synthesizing or playing audio in its hook.
                let (hover_tx, hover_rx) = sync_channel(1);
                let menu_hovers = (add_icon
                    && std::thread::Builder::new()
                        .name("orange-tray-hover".into())
                        .spawn_scoped(scope, move || play_menu_hovers(hover_rx))
                        .is_ok())
                .then_some(hover_tx);
                // SAFETY: The owner keeps shutdown_handle open until this worker
                // terminates, and client_worker owns all native window operations.
                unsafe {
                    client_worker(
                        event_tx,
                        ready_tx,
                        add_icon,
                        worker_locale,
                        shutdown_handle,
                        menu_hovers,
                        #[cfg(test)]
                        menu_observer,
                    )
                }
            })
        });

        match ready_rx.recv_timeout(SHUTDOWN_TIMEOUT) {
            Ok(Ok(hwnd)) => Ok(Self {
                hwnd,
                events,
                locale,
                worker: Some(worker),
                shutdown_event: Some(shutdown_event),
                cleanup_error: None,
            }),
            Ok(Err(error)) => {
                finish_setup_worker(worker, &shutdown_event, FINAL_SHUTDOWN_TIMEOUT);
                Err(error)
            }
            Err(error) => {
                finish_setup_worker(worker, &shutdown_event, FINAL_SHUTDOWN_TIMEOUT);
                match error {
                    RecvTimeoutError::Timeout => {
                        anyhow::bail!("client thread was not ready within {SHUTDOWN_TIMEOUT:?}")
                    }
                    RecvTimeoutError::Disconnected => {
                        Err(error).context("client thread died before it was ready")
                    }
                }
            }
        }
    }

    /// Receive a pending client action without blocking.
    pub fn try_recv(&self) -> std::result::Result<ClientEvent, TryRecvError> {
        self.events.try_recv()
    }

    pub fn set_locale(&self, locale: Locale) {
        *self.locale.lock().unwrap() = locale;
    }

    /// Begin cleanup without waiting for a Win32 thread that may be inside a menu.
    pub fn request_shutdown(&self) -> Result<()> {
        let Some(event) = &self.shutdown_event else {
            return Ok(());
        };
        signal_event(event)?;
        // The event wakes the outer loop. A window message also interrupts
        // TrackPopupMenu, which does not wait on our event.
        if let Err(error) = unsafe {
            PostMessageW(
                Some(HWND(self.hwnd as *mut _)),
                WAKE_SHUTDOWN,
                WPARAM(0),
                LPARAM(0),
            )
        } {
            // The worker may have observed the event and already destroyed the HWND.
            if unsafe { IsWindow(Some(HWND(self.hwnd as *mut _))).as_bool() } {
                return Err(error).context("could not wake the tray menu for shutdown");
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn shutdown(&mut self) -> Result<()> {
        self.shutdown_with_timeout(SHUTDOWN_TIMEOUT)
    }

    pub(crate) fn shutdown_final(&mut self) -> Result<()> {
        self.shutdown_with_timeout(FINAL_SHUTDOWN_TIMEOUT)
    }

    fn shutdown_with_timeout(&mut self, timeout: Duration) -> Result<()> {
        let Some(worker) = self.worker.as_ref() else {
            return match &self.cleanup_error {
                Some(error) => Err(anyhow::anyhow!(error.clone())),
                None => Ok(()),
            };
        };
        if worker.thread().id() == std::thread::current().id() {
            anyhow::bail!("cannot join client worker from itself");
        }

        let deadline = Instant::now() + timeout;
        if !wait_for_thread(worker, Duration::ZERO)? {
            if let Err(error) = self.request_shutdown() {
                let _ = writeln!(std::io::stderr().lock(), "[client] {error:#}");
            }
        }
        match wait_for_thread(worker, deadline.saturating_duration_since(Instant::now()))? {
            true => self.join_finished_worker(),
            false => anyhow::bail!("client worker did not stop within {timeout:?}"),
        }
    }

    fn join_finished_worker(&mut self) -> Result<()> {
        let worker = self
            .worker
            .take()
            .expect("worker remains owned until its native handle is signaled");
        debug_assert!(worker.is_finished());
        match worker.join() {
            Ok(Ok(())) => {
                self.hwnd = 0;
                self.shutdown_event.take();
                Ok(())
            }
            Ok(Err(error)) => {
                self.cleanup_error = Some(error.clone());
                Err(anyhow::anyhow!(error))
            }
            Err(_) => {
                let error = "client worker panicked before proving native cleanup".to_string();
                self.cleanup_error = Some(error.clone());
                Err(anyhow::anyhow!(error))
            }
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Err(error) = self.shutdown_final() {
            fail_fast("client Drop could not complete native cleanup", &error);
        }
    }
}

fn raw_handle(handle: &OwnedHandle) -> HANDLE {
    HANDLE(handle.as_raw_handle())
}

fn signal_event(event: &OwnedHandle) -> Result<()> {
    // SAFETY: OwnedHandle keeps this valid event handle open for the call.
    unsafe { SetEvent(raw_handle(event))? };
    Ok(())
}

fn wait_for_thread<T>(worker: &JoinHandle<T>, timeout: Duration) -> Result<bool> {
    let timeout_ms = timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32;
    // SAFETY: AsRawHandle borrows the native thread handle. `worker` remains
    // alive and unmoved for the complete wait, so Windows cannot observe a
    // closed handle. Thread handles are valid waitable synchronization objects.
    let result = unsafe { WaitForSingleObject(HANDLE(worker.as_raw_handle()), timeout_ms) };
    if result == WAIT_OBJECT_0 {
        Ok(true)
    } else if result == WAIT_TIMEOUT {
        Ok(false)
    } else if result == WAIT_FAILED {
        Err(anyhow::anyhow!(
            "waiting for client thread failed (Win32 error {})",
            unsafe { GetLastError().0 }
        ))
    } else {
        Err(anyhow::anyhow!(
            "waiting for client thread returned unexpected status {result:?}"
        ))
    }
}

fn finish_setup_worker(
    worker: JoinHandle<std::result::Result<(), String>>,
    event: &OwnedHandle,
    timeout: Duration,
) {
    let deadline = Instant::now() + timeout;
    signal_event(event).unwrap_or_else(|error| fail_fast("could not stop client setup", &error));
    match wait_for_thread(&worker, deadline.saturating_duration_since(Instant::now())) {
        Ok(true) => {}
        Ok(false) => fail_fast(
            "client setup did not terminate before the final deadline",
            &anyhow::anyhow!("timeout after {timeout:?}"),
        ),
        Err(error) => fail_fast("could not wait for client setup", &error),
    }
    match worker.join() {
        Ok(Ok(())) => {}
        Ok(Err(error)) => fail_fast("client setup cleanup failed", &anyhow::anyhow!(error)),
        Err(_) => fail_fast(
            "client setup worker panicked",
            &anyhow::anyhow!("native client ownership may be incomplete"),
        ),
    }
}

fn retry_error_if_owned<E>(
    result: std::result::Result<(), E>,
    owns: impl FnOnce() -> bool,
) -> Option<E> {
    match result {
        Ok(()) => None,
        Err(error) if owns() => Some(error),
        Err(_) => None,
    }
}

pub(crate) fn fail_fast(context: &str, error: &anyhow::Error) -> ! {
    let _ = writeln!(std::io::stderr().lock(), "[client] {context}: {error:#}");
    std::process::abort();
}

unsafe fn ensure_client_class(instance: HINSTANCE) -> Result<()> {
    let result = TRAY_CLASS_RESULT.get_or_init(|| {
        let class = WNDCLASSW {
            lpfnWndProc: Some(client_proc),
            hInstance: instance,
            lpszClassName: w!("orange_client_icon"),
            ..Default::default()
        };
        if RegisterClassW(&class) != 0 {
            Ok(())
        } else {
            Err(GetLastError().0)
        }
    });
    match result {
        Ok(()) => Ok(()),
        Err(error) => {
            anyhow::bail!("failed to register client window class (Win32 error {error})")
        }
    }
}

unsafe fn client_message() -> Result<u32> {
    let result = TRAY_MESSAGE_RESULT.get_or_init(|| {
        let message = RegisterWindowMessageW(w!(
            "orange_client_callback_88dd87b7-0a96-42aa-babd-fc9841a93f71"
        ));
        if message == 0 {
            Err(GetLastError().0)
        } else {
            Ok(message)
        }
    });
    result.as_ref().copied().map_err(|error| {
        anyhow::anyhow!("failed to register client callback (Win32 error {error})")
    })
}

fn is_client_message(message: u32) -> bool {
    TRAY_MESSAGE_RESULT
        .get()
        .and_then(|result| result.as_ref().ok())
        .is_some_and(|registered| *registered == message)
}

unsafe fn client_worker(
    events: Sender<ClientEvent>,
    ready_tx: Sender<Result<isize>>,
    add_icon: bool,
    locale: Arc<Mutex<Locale>>,
    shutdown_handle: isize,
    menu_hovers: Option<SyncSender<MenuHover>>,
    #[cfg(test)] menu_observer: Option<MenuObserver>,
) -> std::result::Result<(), String> {
    let context = Box::new(ClientContext {
        events: RefCell::new(Some(events)),
        menu_hovers: RefCell::new(menu_hovers),
        locale,
        icon_added: Cell::new(false),
        version_4: Cell::new(!add_icon),
        menu_active: Cell::new(false),
        cleaned: Cell::new(false),
        shutdown_event: shutdown_handle,
        #[cfg(test)]
        menu_observer,
    });
    let mut hwnd = None;
    let mut owned_icon = None;
    match create(&context, add_icon, &mut hwnd, &mut owned_icon) {
        Ok(()) => {
            let window = hwnd.expect("successful client setup has an HWND");
            // Auto-reset and initially unset: every signal wakes the loop
            // exactly once. Created after the window exists, so a signal can
            // never arrive before there is something to show.
            let show_event = add_icon
                .then(|| CreateEventW(None, false, false, show_event_name()).ok())
                .flatten();
            if ready_tx.send(Ok(window.0 as isize)).is_ok() {
                if let Err(error) =
                    run_message_loop(window, HANDLE(shutdown_handle as *mut _), show_event)
                {
                    let _ = writeln!(std::io::stderr().lock(), "[client] {error}");
                }
            }
            if let Some(event) = show_event {
                let _ = CloseHandle(event);
            }
        }
        Err(error) => {
            let _ = ready_tx.send(Err(error));
        }
    }

    if let Some(hwnd) = hwnd {
        context.cleanup(hwnd);
        if let Err(error) = destroy_window(hwnd, &context) {
            context.disconnect_events();
            std::mem::forget(owned_icon);
            Box::leak(context);
            return Err(error.to_string());
        }
    }
    context.disconnect_events();
    drop(owned_icon);
    drop(context);
    Ok(())
}

unsafe fn create(
    context: &ClientContext,
    add_icon: bool,
    hwnd: &mut Option<HWND>,
    owned_icon: &mut Option<OwnedIcon>,
) -> Result<()> {
    let instance = GetModuleHandleW(None)?;
    let class_name = w!("orange_client_icon");
    ensure_client_class(instance.into())?;

    // The popup needs a top-level owner for foreground activation and
    // outside-click dismissal. A hidden tool window adds no taskbar button.
    let window = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        class_name,
        w!("orange"),
        WS_POPUP,
        0,
        0,
        0,
        0,
        None,
        None,
        Some(instance.into()),
        None,
    )?;
    *hwnd = Some(window);

    let icon = match LoadImageW(
        Some(instance.into()),
        PCWSTR(std::ptr::with_exposed_provenance(1)),
        IMAGE_ICON,
        GetSystemMetrics(SM_CXSMICON),
        GetSystemMetrics(SM_CYSMICON),
        LR_DEFAULTCOLOR,
    ) {
        Ok(handle) => {
            let icon = HICON(handle.0);
            *owned_icon = Some(OwnedIcon(Some(icon)));
            icon
        }
        Err(_) => {
            let icon = LoadIconW(None, IDI_APPLICATION)?;
            *owned_icon = Some(OwnedIcon(None));
            icon
        }
    };

    SetLastError(ERROR_SUCCESS);
    let context_ptr = context as *const ClientContext as isize;
    let previous = SetWindowLongPtrW(window, GWLP_USERDATA, context_ptr);
    if previous == 0 {
        let error = GetLastError();
        if error != ERROR_SUCCESS {
            anyhow::bail!("failed to install client context (Win32 error {})", error.0);
        }
    } else {
        SetWindowLongPtrW(window, GWLP_USERDATA, 0);
        let _ = writeln!(
            std::io::stderr().lock(),
            "[client] replaced unexpected existing window context"
        );
        anyhow::bail!("client window unexpectedly had an existing context");
    }

    let callback_message = client_message()?;
    if !add_icon {
        return Ok(());
    }

    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
        uCallbackMessage: callback_message,
        // Load the optical small-size entry from the multi-resolution icon;
        // asking for the system client metric avoids a blurry 32px downscale.
        hIcon: icon,
        ..Default::default()
    };

    let tip: Vec<u16> = "orange".encode_utf16().chain(std::iter::once(0)).collect();
    data.szTip[..tip.len()].copy_from_slice(&tip);

    // Mark first so even synchronous destruction during the shell call takes
    // the matching delete path. Deleting an icon that was not added is safe.
    context.icon_added.set(true);
    if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
        anyhow::bail!("Shell_NotifyIcon refused to add the client icon");
    }
    data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    context
        .version_4
        .set(Shell_NotifyIconW(NIM_SETVERSION, &data).as_bool());
    Ok(())
}

unsafe fn run_message_loop(
    hwnd: HWND,
    shutdown_event: HANDLE,
    show_event: Option<HANDLE>,
) -> std::result::Result<(), String> {
    // Shutdown is always index 0. The show event is optional: without it the
    // client still works, a second launch just cannot raise this window.
    let handles: Vec<HANDLE> = match show_event {
        Some(show) => vec![shutdown_event, show],
        None => vec![shutdown_event],
    };
    loop {
        let wait = MsgWaitForMultipleObjectsEx(
            Some(&handles),
            MESSAGE_WAIT_MS,
            QS_ALLINPUT,
            MWMO_INPUTAVAILABLE,
        );
        if wait == WAIT_OBJECT_0 {
            return Ok(());
        }
        if show_event.is_some() && wait.0 == WAIT_OBJECT_0.0 + 1 {
            // A second launch asked us to surface. The event auto-resets, so
            // there is nothing to clear. Emitting Show lands this on the same
            // path as the client menu's Open rather than a second one.
            emit(hwnd, ClientEvent::Show);
            continue;
        }
        if wait.0 == WAIT_OBJECT_0.0 + handles.len() as u32 {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return Ok(());
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);

                match WaitForSingleObject(shutdown_event, 0) {
                    status if status == WAIT_OBJECT_0 => return Ok(()),
                    status if status == WAIT_TIMEOUT => {}
                    status if status == WAIT_FAILED => {
                        return Err(format!(
                            "checking shutdown event failed (Win32 error {})",
                            GetLastError().0
                        ));
                    }
                    status => {
                        return Err(format!(
                            "checking shutdown event returned unexpected status {status:?}"
                        ));
                    }
                }
            }
            continue;
        }
        if wait == WAIT_FAILED {
            return Err(format!(
                "message wait failed (Win32 error {})",
                GetLastError().0
            ));
        }
        if wait == WAIT_TIMEOUT {
            continue;
        }
        return Err(format!("message wait returned unexpected status {wait:?}"));
    }
}

unsafe fn context_still_owned(hwnd: HWND, expected: *const ClientContext) -> bool {
    SetLastError(ERROR_SUCCESS);
    let actual = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const ClientContext;
    if actual.is_null() {
        let error = GetLastError();
        if error != ERROR_SUCCESS {
            let _ = writeln!(
                std::io::stderr().lock(),
                "[client] could not verify failed-destroy HWND ownership (Win32 error {})",
                error.0
            );
        }
        return false;
    }
    actual == expected
}

unsafe fn destroy_window(hwnd: HWND, context: &ClientContext) -> Result<()> {
    let expected = context as *const ClientContext;
    let mut last_error = None;
    for attempt in 1..=DESTROY_ATTEMPTS {
        let result = DestroyWindow(hwnd);
        let Some(error) = retry_error_if_owned(result, || context_still_owned(hwnd, expected))
        else {
            return Ok(());
        };
        let _ = writeln!(
            std::io::stderr().lock(),
            "[client] owned HWND DestroyWindow attempt {attempt} failed: {error}"
        );
        last_error = Some(error);
        if attempt == DESTROY_ATTEMPTS {
            break;
        }

        let wait = MsgWaitForMultipleObjectsEx(None, 100, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        if wait == WAIT_FAILED {
            let _ = writeln!(
                std::io::stderr().lock(),
                "[client] cleanup message wait failed (Win32 error {})",
                GetLastError().0
            );
        }
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message != WM_QUIT {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if !context_still_owned(hwnd, expected) {
            return Ok(());
        }
    }
    Err(last_error
        .map(anyhow::Error::from)
        .unwrap_or_else(|| anyhow::anyhow!("failed to destroy owned client HWND")))
}

/// Runs `action` synchronously with the context installed for this HWND.
///
/// # Safety
///
/// The HWND must be accessed on its creator thread. The action must not destroy
/// the window or dispatch reentrant messages. A non-null `GWLP_USERDATA` must
/// be the live `ClientContext` allocation installed by `create`.
unsafe fn with_context<R>(
    hwnd: HWND,
    action: impl for<'a> FnOnce(&'a ClientContext) -> R,
) -> Option<R> {
    let context = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const ClientContext;
    // SAFETY: The caller upholds the pointer validity and reentrancy contract.
    context.as_ref().map(action)
}

unsafe fn emit(hwnd: HWND, event: ClientEvent) {
    let _ = with_context(hwnd, |context| {
        if let Some(events) = context.events.borrow().as_ref() {
            let _ = events.send(event);
        }
    });
}

extern "system" fn client_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            message if is_client_message(message) => {
                let state = with_context(hwnd, |context| {
                    let can_open = !context.cleaned.get()
                        && !context.menu_active.get()
                        && !context.shutdown_requested();
                    (can_open, context.version_4.get())
                });
                let Some((true, version_4)) = state else {
                    return LRESULT(0);
                };
                let notification = (lparam.0 as u32) & 0xFFFF;
                if version_4 {
                    match notification {
                        NIN_SELECT | NIN_KEYSELECT => emit(hwnd, ClientEvent::Show),
                        WM_CONTEXTMENU => show_menu(hwnd, Some(wparam)),
                        _ => {}
                    }
                } else {
                    match notification {
                        WM_LBUTTONUP => emit(hwnd, ClientEvent::Show),
                        WM_RBUTTONUP => show_menu(hwnd, None),
                        _ => {}
                    }
                }
                LRESULT(0)
            }
            WAKE_SHUTDOWN => {
                let cancel_menu = with_context(hwnd, |context| {
                    context.menu_active.get() && context.shutdown_requested()
                });
                if cancel_menu == Some(true) {
                    // This callback can run inside TrackPopupMenu. Let the
                    // native modal loop unwind before destroying its owner.
                    let _ = EndMenu();
                }
                LRESULT(0)
            }
            WM_MEASUREITEM if wparam.0 == 0 => measure_menu_item(lparam),
            WM_DRAWITEM if wparam.0 == 0 => draw_menu_item(lparam),
            WM_MENUCHAR => menu_mnemonic(wparam, lparam),
            WM_CLOSE => LRESULT(0), // The worker alone destroys its HWND.
            #[cfg(test)]
            WM_ENTERMENULOOP | WM_EXITMENULOOP | WM_INITMENUPOPUP => {
                with_context(hwnd, |context| {
                    if let Some(observer) = &context.menu_observer {
                        let _ = observer.send((msg, wparam.0));
                    }
                });
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_DESTROY => {
                #[cfg(test)]
                with_context(hwnd, |context| {
                    if let Some(observer) = &context.menu_observer {
                        let _ = observer.send((msg, usize::from(context.menu_active.get())));
                    }
                });
                let context = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const ClientContext;
                SetLastError(ERROR_SUCCESS);
                let previous = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                if previous == 0 {
                    let error = GetLastError();
                    if error != ERROR_SUCCESS {
                        let _ = writeln!(
                            std::io::stderr().lock(),
                            "[client] failed to clear client context (Win32 error {})",
                            error.0
                        );
                    }
                }
                // SAFETY: The worker owns this allocation until after
                // DestroyWindow returns and the HWND is confirmed dead.
                if let Some(context) = context.as_ref() {
                    context.cleanup(hwnd);
                }
                PostQuitMessage(0);
                LRESULT(0)
            }
            WM_NCDESTROY => {
                // Retry a failed WM_DESTROY clear while the worker-owned
                // context is still live. Cleanup itself is idempotent.
                let context = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const ClientContext;
                if !context.is_null() {
                    SetLastError(ERROR_SUCCESS);
                    let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    if let Some(context) = context.as_ref() {
                        context.cleanup(hwnd);
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// Holds this process's claim to being *the* running instance. A mutex lives
/// only as long as a handle to it is open, so the claim has to outlive `main`;
/// releasing it would let the next launch start a second copy.
static INSTANCE_CLAIM: OnceLock<OwnedHandle> = OnceLock::new();

/// True when another copy is already running, in which case it has been asked
/// to show its window and this process should exit without opening anything.
///
/// Clicking a pinned taskbar icon launches a fresh process whenever the app has
/// no taskbar button - which is exactly the state the close button leaves it in,
/// since it hides the window rather than quitting. Without this guard every such
/// click started a rival process with its own client icon, all of them writing the
/// same preferences file.
pub fn defer_to_running_instance() -> bool {
    // `Local\` scopes the claim to the logon session, so two users on one
    // machine still get an instance each.
    defer_to_named(
        w!("Local\\orange-instance-88dd87b7-0a96-42aa-babd-fc9841a93f71"),
        show_event_name(),
        &INSTANCE_CLAIM,
    )
}

fn defer_to_named(name: PCWSTR, show: PCWSTR, claim: &OnceLock<OwnedHandle>) -> bool {
    // SAFETY: CreateMutexW returns a new owning handle, which moves into
    // OwnedHandle exactly once. GetLastError is read immediately afterwards,
    // before any other call can overwrite it.
    unsafe {
        let Ok(handle) = CreateMutexW(None, false, name) else {
            // The claim could not be made at all. Running a second copy is a
            // smaller failure than refusing to start.
            return false;
        };
        let already_running = GetLastError() == ERROR_ALREADY_EXISTS;
        let handle = OwnedHandle::from_raw_handle(handle.0);
        if already_running {
            wake_running_instance(show);
            return true;
        }
        let _ = claim.set(handle);
        false
    }
}

/// Name of the event the running instance waits on to be told to surface.
fn show_event_name() -> PCWSTR {
    w!("Local\\orange-show-88dd87b7-0a96-42aa-babd-fc9841a93f71")
}

/// Ask the instance holding the claim to bring its window up.
///
/// A named event keeps the handoff independent of HWND lookup, including
/// when the running instance belongs to an older build.
unsafe fn wake_running_instance(show: PCWSTR) {
    // A background process cannot take the foreground on its own. This one was
    // just launched by the user and can hand that right over; without a window
    // its pid is unknown, so the permission is granted broadly.
    let _ = AllowSetForegroundWindow(ASFW_ANY);
    signal_show_event(show);
}

/// Signal the named show event. False when nothing is listening on it.
fn signal_show_event(name: PCWSTR) -> bool {
    // SAFETY: OpenEventW returns a new owning handle, moved into OwnedHandle
    // exactly once, which closes it on the way out.
    unsafe {
        let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, name) else {
            return false;
        };
        let event = OwnedHandle::from_raw_handle(event.0);
        SetEvent(HANDLE(event.as_raw_handle())).is_ok()
    }
}

/// Hide the main window entirely, leaving the app alive in the client.
///
/// GPUI exposes `minimize` but no per-window hide, so this goes through Win32.
/// The handle is found by enumerating our own top-level windows and cached,
/// because once hidden the window is no longer discoverable by visibility.
pub fn hide_main_window() {
    if let Some(hwnd) = main_window() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

/// Bring the main window back and focus it.
pub fn show_main_window() {
    if let Some(hwnd) = main_window() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

static MAIN_WINDOW: std::sync::OnceLock<isize> = std::sync::OnceLock::new();

fn main_window() -> Option<HWND> {
    if let Some(handle) = MAIN_WINDOW.get() {
        return Some(HWND(*handle as *mut _));
    }
    let found = unsafe { find_main_window() }?;
    let _ = MAIN_WINDOW.set(found.0 as isize);
    Some(found)
}

unsafe extern "system" fn find_proc(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let out = &mut *(lparam.0 as *mut Option<HWND>);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid != GetCurrentProcessId() || !IsWindowVisible(hwnd).as_bool() {
        return windows::core::BOOL(1);
    }
    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect).is_err() {
        return windows::core::BOOL(1);
    }
    // The message-only client window has no size; the UI window does.
    if rect.right - rect.left > 100 && rect.bottom - rect.top > 100 {
        *out = Some(hwnd);
        return windows::core::BOOL(0);
    }
    windows::core::BOOL(1)
}

unsafe fn find_main_window() -> Option<HWND> {
    let mut found: Option<HWND> = None;
    let _ = EnumWindows(
        Some(find_proc),
        LPARAM(&mut found as *mut Option<HWND> as isize),
    );
    found
}

unsafe fn cursor_pos() -> POINT {
    let mut point = POINT::default();
    let _ = GetCursorPos(&mut point);
    point
}

unsafe fn icon_anchor(hwnd: HWND, packed: WPARAM) -> POINT {
    let x = packed.0 as i16 as i32;
    let y = (packed.0 >> 16) as i16 as i32;
    if (x, y) != (-1, -1) {
        return POINT { x, y };
    }
    let icon = NOTIFYICONIDENTIFIER {
        cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    };
    match Shell_NotifyIconGetRect(&icon) {
        Ok(rect) => POINT {
            x: rect.left + (rect.right - rect.left) / 2,
            y: rect.top,
        },
        Err(_) => cursor_pos(),
    }
}

unsafe fn show_menu(hwnd: HWND, anchor: Option<WPARAM>) {
    let Some(locale) = with_context(hwnd, |context| {
        context.menu_active.set(true);
        *context.locale.lock().unwrap()
    }) else {
        return;
    };

    let point = anchor.map_or_else(|| cursor_pos(), |packed| icon_anchor(hwnd, packed));
    let command = track_menu(hwnd, point, locale).unwrap_or_default();
    let state = with_context(hwnd, |context| {
        context.menu_active.set(false);
        (context.shutdown_requested(), context.icon_added.get())
    });
    let Some((false, icon_added)) = state else {
        return;
    };

    // TrackPopupMenu is finished and its HMENU is gone before a command can
    // trigger GPUI or start closing the tray worker.
    if let Some(cue) = menu_selection_cue(command).filter(|_| icon_added) {
        sound::interact(cue);
    }
    match command {
        ID_SHOW => emit(hwnd, ClientEvent::Show),
        ID_SETTINGS => emit(hwnd, ClientEvent::Settings),
        ID_QUIT => {
            // Give shutdown priority over any already queued menu callbacks.
            with_context(hwnd, |context| {
                if SetEvent(HANDLE(context.shutdown_event as *mut _)).is_err() {
                    PostQuitMessage(0);
                }
            });
            emit(hwnd, ClientEvent::Quit);
        }
        _ if icon_added && GetForegroundWindow() == hwnd => {
            // Return keyboard focus on Escape without stealing it from an
            // outside window the user just clicked.
            let data = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                ..Default::default()
            };
            let _ = Shell_NotifyIconW(NIM_SETFOCUS, &data);
        }
        _ => {}
    }
}

fn menu_selection_cue(command: u32) -> Option<UiCue> {
    match command {
        ID_SHOW => Some(UiCue::Confirm),
        ID_QUIT => Some(UiCue::Back),
        // Settings gets its cue from the GPUI screen transition.
        _ => None,
    }
}

struct PopupMenu(HMENU);

impl Drop for PopupMenu {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyMenu(self.0);
        }
    }
}

struct MenuHover {
    entered_at: Instant,
    cue: HoverCue,
}

fn play_menu_hovers(entries: Receiver<MenuHover>) {
    while let Ok(entry) = entries.recv() {
        if entry.entered_at.elapsed() <= Duration::from_millis(100) {
            sound::hover(entry.cue);
        }
    }
}

fn menu_hover_cue(id: u32) -> Option<HoverCue> {
    let (style, variant) = match id {
        ID_SHOW => (HoverStyle::Navigation, 14),
        ID_SETTINGS => (HoverStyle::Navigation, 35),
        ID_QUIT => (HoverStyle::Dismiss, 50),
        _ => return None,
    };
    Some(HoverCue::with_variant(style, variant))
}

#[derive(Clone, Copy)]
struct MenuPointer {
    owner: HWND,
    menu: HMENU,
    position: POINT,
    item: Option<u32>,
}

impl MenuPointer {
    fn moved(&mut self, position: POINT, item: impl FnOnce() -> Option<u32>) -> Option<HoverCue> {
        if self.position == position {
            return None;
        }
        self.position = position;
        let next = item();
        let previous = std::mem::replace(&mut self.item, next);
        next.filter(|&id| Some(id) != previous)
            .and_then(menu_hover_cue)
    }
}

thread_local! {
    static MENU_POINTER: Cell<Option<MenuPointer>> = const { Cell::new(None) };
}

struct MenuPointerHook(HHOOK);

impl MenuPointerHook {
    unsafe fn install(owner: HWND, menu: HMENU) -> Option<Self> {
        // Observe the menu's native mouse messages. WM_MENUSELECT and owner
        // drawing also run for keyboard selections and repainting.
        let hook = SetWindowsHookExW(
            WH_MSGFILTER,
            Some(menu_pointer_proc),
            None,
            GetCurrentThreadId(),
        )
        .ok()?;
        MENU_POINTER.set(Some(MenuPointer {
            owner,
            menu,
            position: cursor_pos(),
            item: None,
        }));
        Some(Self(hook))
    }
}

impl Drop for MenuPointerHook {
    fn drop(&mut self) {
        MENU_POINTER.set(None);
        unsafe {
            let _ = UnhookWindowsHookEx(self.0);
        }
    }
}

unsafe extern "system" fn menu_pointer_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == MSGF_MENU as i32 {
        // MSGF_MENU supplies a borrowed MSG for this callback only.
        let Some(msg) = (lparam.0 as *const MSG).as_ref() else {
            return CallNextHookEx(None, code, wparam, lparam);
        };
        if matches!(msg.message, WM_MOUSEMOVE | WM_NCMOUSEMOVE) {
            if let Some(mut pointer) = MENU_POINTER.get() {
                let menu = pointer.menu;
                let cue = pointer.moved(msg.pt, || {
                    // A null HWND asks Windows to locate this tracked popup.
                    let position = MenuItemFromPoint(None, menu, msg.pt);
                    if position < 0 {
                        return None;
                    }
                    let mut item = MENUITEMINFOW {
                        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                        fMask: MIIM_ID | MIIM_STATE,
                        ..Default::default()
                    };
                    GetMenuItemInfoW(menu, position as u32, true, &mut item).ok()?;
                    (item.fState.0 & MFS_DISABLED.0 == 0).then_some(item.wID)
                });
                MENU_POINTER.set(Some(pointer));
                if let Some(cue) = cue {
                    let _ = with_context(pointer.owner, |context| {
                        if let Some(entries) = context.menu_hovers.borrow().as_ref() {
                            let _ = entries.try_send(MenuHover {
                                entered_at: Instant::now(),
                                cue,
                            });
                        }
                    });
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

#[repr(C)]
struct MenuRow<'a> {
    // Windows reads this prefix through dwItemData to name owner-drawn rows.
    accessible: MSAAMENUINFO,
    id: u32,
    text: Vec<u16>,
    style: Option<&'a MenuStyle>,
}

impl<'a> MenuRow<'a> {
    fn new(id: u32, label: &str, style: Option<&'a MenuStyle>) -> Self {
        let mut text: Vec<u16> = label.encode_utf16().chain([0]).collect();
        Self {
            accessible: MSAAMENUINFO {
                dwMSAASignature: MSAA_MENU_SIG as u32,
                cchWText: (text.len() - 1) as u32,
                pszWText: PWSTR(text.as_mut_ptr()),
            },
            id,
            text,
            style,
        }
    }

    fn label(&self) -> &[u16] {
        &self.text[..self.text.len() - 1]
    }
}

struct MenuStyle {
    font: HFONT,
    background: HBRUSH,
    padding: i32,
}

impl MenuStyle {
    unsafe fn new(hwnd: HWND) -> Option<Self> {
        let mut contrast = HIGHCONTRASTW {
            cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            Some((&mut contrast as *mut HIGHCONTRASTW).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .ok()?;
        if contrast.dwFlags.contains(HCF_HIGHCONTRASTON) {
            return None;
        }
        let mut metrics = NONCLIENTMETRICSW {
            cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        SystemParametersInfoW(
            SPI_GETNONCLIENTMETRICS,
            metrics.cbSize,
            Some((&mut metrics as *mut NONCLIENTMETRICSW).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .ok()?;

        let dc = GetDC(Some(hwnd));
        if dc.is_invalid() {
            return None;
        }
        let dpi = GetDeviceCaps(Some(dc), LOGPIXELSX).max(96);
        ReleaseDC(Some(hwnd), dc);
        let style = Self {
            font: CreateFontIndirectW(&metrics.lfMenuFont),
            background: CreateSolidBrush(color(ui::SURFACE)),
            padding: (8 * dpi) / 96,
        };
        (!style.font.is_invalid() && !style.background.is_invalid()).then_some(style)
    }
}

impl Drop for MenuStyle {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.font.into());
            let _ = DeleteObject(self.background.into());
        }
    }
}

unsafe fn track_menu(hwnd: HWND, point: POINT, locale: Locale) -> Result<u32> {
    let copy = locale.catalog().tray;
    let style = MenuStyle::new(hwnd);
    let entries = [
        MenuRow::new(ID_SHOW, copy.open, style.as_ref()),
        MenuRow::new(ID_SETTINGS, copy.settings, style.as_ref()),
        MenuRow::new(ID_QUIT, copy.quit, style.as_ref()),
    ];
    // Entries and drawing resources must outlive the native menu.
    let menu = PopupMenu(CreatePopupMenu()?);
    if let Some(style) = &style {
        SetMenuInfo(
            menu.0,
            &MENUINFO {
                cbSize: std::mem::size_of::<MENUINFO>() as u32,
                fMask: MIM_BACKGROUND | MIM_STYLE,
                dwStyle: MNS_NOCHECK,
                hbrBack: style.background,
                ..Default::default()
            },
        )?;
    }
    for row in &entries {
        if style.is_none() && row.id == ID_QUIT {
            AppendMenuW(menu.0, MF_SEPARATOR, 0, PCWSTR::null())?;
        }
        if style.is_some() {
            // Windows retains this address only for the lifetime of the menu.
            let item = MENUITEMINFOW {
                cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_FTYPE | MIIM_ID | MIIM_DATA,
                fType: MFT_OWNERDRAW,
                wID: row.id,
                dwItemData: row as *const MenuRow as usize,
                ..Default::default()
            };
            InsertMenuItemW(menu.0, GetMenuItemCount(Some(menu.0)) as u32, true, &item)?;
        } else {
            let text: Vec<u16> = [u16::from(b'&')]
                .into_iter()
                .chain(row.text.iter().copied())
                .collect();
            AppendMenuW(menu.0, MF_STRING, row.id as usize, PCWSTR(text.as_ptr()))?;
        }
    }

    // A shutdown that arrived while building the menu needs no modal loop.
    if with_context(hwnd, ClientContext::shutdown_requested) != Some(false) {
        return Ok(0);
    }
    let _ = SetForegroundWindow(hwnd);
    let pointer_hook = MenuPointerHook::install(hwnd, menu.0);
    let choice = TrackPopupMenuEx(
        menu.0,
        (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_RIGHTALIGN | TPM_BOTTOMALIGN).0,
        point.x,
        point.y,
        hwnd,
        None,
    );
    drop(pointer_hook);
    // Windows requires a benign post after tracking so the next context
    // menu invocation is not immediately dismissed.
    let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
    Ok(choice.0 as u32)
}

unsafe fn measure_menu_item(lparam: LPARAM) -> LRESULT {
    let Some(item) = (lparam.0 as *mut MEASUREITEMSTRUCT).as_mut() else {
        return LRESULT(0);
    };
    if item.CtlType != ODT_MENU || item.itemData == 0 {
        return LRESULT(0);
    }
    let row = &*(item.itemData as *const MenuRow);
    let Some(style) = row.style else {
        return LRESULT(0);
    };
    let dc = GetDC(None);
    let previous = SelectObject(dc, style.font.into());
    let mut size = SIZE::default();
    let _ = GetTextExtentPoint32W(dc, row.label(), &mut size);
    SelectObject(dc, previous);
    ReleaseDC(None, dc);

    item.itemWidth = (size.cx.max(style.padding * 13) + 4 * style.padding) as u32;
    item.itemHeight = (size.cy + 2 * style.padding) as u32;
    LRESULT(1)
}

unsafe fn draw_menu_item(lparam: LPARAM) -> LRESULT {
    let Some(item) = (lparam.0 as *const DRAWITEMSTRUCT).as_ref() else {
        return LRESULT(0);
    };
    if item.CtlType != ODT_MENU || item.itemData == 0 {
        return LRESULT(0);
    }
    let row = &*(item.itemData as *const MenuRow);
    let Some(style) = row.style else {
        return LRESULT(0);
    };
    let dc = item.hDC;
    let saved = SaveDC(dc);
    if saved == 0 {
        return LRESULT(0);
    }
    let rect = item.rcItem;
    let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
    FillRect(dc, &rect, style.background);
    if item.itemState.0 & ODS_SELECTED.0 != 0 {
        SetDCBrushColor(dc, color(ui::SURFACE_HOVER));
        FillRect(dc, &rect, brush);
        let accent = RECT {
            left: rect.left + style.padding / 2,
            right: rect.left + style.padding / 2 + (style.padding / 4).max(2),
            top: rect.top + style.padding,
            bottom: rect.bottom - style.padding,
        };
        SetDCBrushColor(dc, color(ui::ORANGE));
        FillRect(dc, &accent, brush);
    }
    if row.id == ID_QUIT {
        // A system separator stays bright on a dark owner-drawn menu.
        let line = RECT {
            left: rect.left + style.padding,
            right: rect.right - style.padding,
            top: rect.top,
            bottom: rect.top + 1,
        };
        SetDCBrushColor(dc, color(ui::BORDER_HOVER));
        FillRect(dc, &line, brush);
    }
    SelectObject(dc, style.font.into());
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(
        dc,
        color(if row.id == ID_SHOW {
            ui::ORANGE_HOT
        } else {
            ui::TEXT
        }),
    );
    let mut size = SIZE::default();
    let _ = GetTextExtentPoint32W(dc, row.label(), &mut size);
    let _ = TextOutW(
        dc,
        rect.left + 2 * style.padding,
        rect.top + (rect.bottom - rect.top - size.cy) / 2,
        row.label(),
    );
    let _ = RestoreDC(dc, saved);
    LRESULT(1)
}

fn color(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF))
}

unsafe fn menu_mnemonic(wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let menu = HMENU(lparam.0 as *mut _);
    let Ok(key) = u8::try_from(wparam.0 as u16) else {
        return LRESULT(0);
    };
    for position in 0..GetMenuItemCount(Some(menu)) {
        let mut info = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_DATA,
            ..Default::default()
        };
        if GetMenuItemInfoW(menu, position as u32, true, &mut info).is_ok() {
            if let Some(row) = (info.dwItemData as *const MenuRow).as_ref() {
                if u8::try_from(row.text[0]).is_ok_and(|initial| initial.eq_ignore_ascii_case(&key))
                {
                    return LRESULT(((MNC_EXECUTE << 16) | position as u32) as isize);
                }
            }
        }
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    const LIFECYCLE_CHILD: &str = "ORANGE_TRAY_LIFECYCLE_CHILD";

    #[test]
    fn a_popup_ticks_only_when_the_pointer_enters_an_action_row() {
        // Showing the popup can synthesize a mouse move without a change in
        // screen position; native separators and blank space are not actions.
        let position = |x| POINT { x, y: 1 };
        let mut pointer = MenuPointer {
            owner: HWND::default(),
            menu: HMENU::default(),
            position: position(0),
            item: None,
        };
        let open = Some(HoverCue::with_variant(HoverStyle::Navigation, 14));
        let settings = Some(HoverCue::with_variant(HoverStyle::Navigation, 35));
        let quit = Some(HoverCue::with_variant(HoverStyle::Dismiss, 50));
        assert_eq!(
            pointer.moved(position(0), || panic!("stationary pointer")),
            None
        );
        assert_eq!(pointer.moved(position(1), || Some(ID_SHOW)), open);
        assert_eq!(pointer.moved(position(2), || Some(ID_SHOW)), None);
        assert_eq!(pointer.moved(position(3), || Some(ID_SETTINGS)), settings);
        assert_eq!(pointer.moved(position(4), || Some(0)), None);
        assert_eq!(pointer.moved(position(5), || Some(ID_QUIT)), quit);
        assert_eq!(pointer.moved(position(6), || None), None);
        assert_eq!(pointer.moved(position(7), || Some(ID_QUIT)), quit);
    }

    #[test]
    fn a_show_signal_crosses_the_process_boundary_by_name() {
        // The regression this guards: the first version of this looked the
        // running instance up with FindWindowEx by class name, which returns
        // null for a message-only window created by another process even when
        // handed the correct parent. Nothing failed loudly - a second launch
        // just silently did nothing. Named kernel objects resolve where window
        // names do not, and this pins that.
        //
        // A unique name, so it never contends with a real running orange.
        let name = windows::core::w!("Local\\orange-show-test-7d21e4b8");

        // The running instance's side of the handshake.
        let listener = unsafe {
            windows::Win32::System::Threading::CreateEventW(None, false, false, name).unwrap()
        };

        // Nothing has signalled yet.
        assert_eq!(
            unsafe { WaitForSingleObject(listener, 0) },
            WAIT_TIMEOUT,
            "the event starts unsignalled"
        );

        // The second instance's side: open by name and signal.
        assert!(super::signal_show_event(name), "signalling should succeed");
        assert_eq!(
            unsafe { WaitForSingleObject(listener, 500) },
            WAIT_OBJECT_0,
            "the running instance must observe the signal"
        );

        // Auto-reset: one signal wakes the loop exactly once, so a stale set
        // state cannot make it spin.
        assert_eq!(
            unsafe { WaitForSingleObject(listener, 0) },
            WAIT_TIMEOUT,
            "the event resets itself after one wake"
        );

        unsafe { windows::Win32::Foundation::CloseHandle(listener).unwrap() };

        // Nobody listening is a clean false, not a panic.
        assert!(!super::signal_show_event(windows::core::w!(
            "Local\\orange-show-test-nobody-home"
        )));
    }

    #[test]
    fn the_second_claim_on_a_name_defers_to_the_first() {
        // A distinct name, so this never contends with a real running orange.
        let name = windows::core::w!("Local\\orange-instance-test-3f9a1c04");
        let show = windows::core::w!("Local\\orange-show-test-3f9a1c04");
        let winner = std::sync::OnceLock::new();
        let loser = std::sync::OnceLock::new();

        assert!(
            !super::defer_to_named(name, show, &winner),
            "first claim wins"
        );
        assert!(
            winner.get().is_some(),
            "the winner holds the mutex open, or the next launch starts a second copy"
        );

        assert!(
            super::defer_to_named(name, show, &loser),
            "second claim defers to the first"
        );
        assert!(loser.get().is_none(), "the loser claims nothing");
    }

    #[test]
    fn destroy_retry_checks_identity_only_after_failure() {
        let identity_checks = Cell::new(0);
        assert_eq!(
            retry_error_if_owned(Ok::<(), &str>(()), || {
                identity_checks.set(identity_checks.get() + 1);
                true
            }),
            None
        );
        assert_eq!(identity_checks.get(), 0);

        assert_eq!(retry_error_if_owned(Err("owned"), || true), Some("owned"));
        assert_eq!(retry_error_if_owned(Err("reused"), || false), None);
        assert!(super::SHUTDOWN_TIMEOUT < super::FINAL_SHUTDOWN_TIMEOUT);
    }

    #[test]
    fn owner_shutdown_joins_promptly_and_allows_reinstall() {
        run_lifecycle_child("client::tests::native_lifecycle_child");
    }

    fn run_lifecycle_child(test: &str) {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", test, "--test-threads=1"])
            .env(LIFECYCLE_CHILD, "1")
            .spawn()
            .expect("lifecycle child should start");

        let wait = unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), 5_000) };
        if wait == WAIT_TIMEOUT {
            let kill = child.kill();
            let reap = child.wait();
            panic!("client lifecycle child exceeded five seconds; kill={kill:?}; wait={reap:?}");
        }
        if wait != WAIT_OBJECT_0 {
            let kill = child.kill();
            let reap = child.wait();
            panic!(
                "waiting for client lifecycle child failed: {wait:?}; kill={kill:?}; wait={reap:?}"
            );
        }
        assert!(child.wait().unwrap().success());
    }

    #[test]
    #[ignore = "run in a bounded subprocess by owner_shutdown_joins_promptly_and_allows_reinstall"]
    fn native_lifecycle_child() {
        if std::env::var_os(LIFECYCLE_CHILD).is_none() {
            return;
        }

        let mut first = Client::install_inner(false, None).expect("first client should install");
        assert!(!first.worker.as_ref().unwrap().is_finished());
        let delivered = unsafe {
            SendMessageTimeoutW(
                windows::Win32::Foundation::HWND(first.hwnd as *mut _),
                WAKE_SHUTDOWN,
                WPARAM(0),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                1_000,
                None,
            )
        };
        assert_ne!(delivered.0, 0, "wake message should dispatch");
        assert!(
            !first.worker.as_ref().unwrap().is_finished(),
            "an unsignaled instance event must reject the wake"
        );
        first.shutdown().expect("first client should shut down");
        assert!(first.worker.is_none());
        assert_eq!(
            first.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        );
        first
            .shutdown()
            .expect("repeated shutdown should be harmless");

        let mut second = Client::install_inner(false, None).expect("second client should install");
        let thread_id = unsafe {
            GetWindowThreadProcessId(
                windows::Win32::Foundation::HWND(second.hwnd as *mut _),
                None,
            )
        };
        unsafe {
            PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0))
                .expect("WM_QUIT should post");
        }
        second
            .shutdown()
            .expect("WM_QUIT cleanup should complete and join");
        assert!(second.worker.is_none());
        assert_eq!(
            second.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        );

        let final_owner = std::rc::Rc::new(std::cell::RefCell::new(Some(
            Client::install_inner(false, None).expect("final app client should install"),
        )));
        crate::finish_owned_client(&final_owner).expect("outer app owner should finish shutdown");
        assert!(final_owner.borrow().is_none());

        drop(Client::install_inner(false, None).expect("drop-owned client should install"));
        let mut after_drop =
            Client::install_inner(false, None).expect("install after Drop should succeed");
        after_drop
            .shutdown()
            .expect("post-Drop client should shut down");
    }

    #[test]
    fn shutdown_unwinds_the_native_popup_before_destroying_its_owner() {
        run_lifecycle_child("client::tests::native_popup_child");
    }

    #[test]
    #[ignore = "run in a bounded subprocess by shutdown_unwinds_the_native_popup_before_destroying_its_owner"]
    fn native_popup_child() {
        if std::env::var_os(LIFECYCLE_CHILD).is_none() {
            return;
        }
        // The old wake destroyed the HWND inside TrackPopupMenu, running
        // icon deletion and disconnecting events from a nested callback.
        // No real icon or named show event is created by this worker.
        let (observe, messages) = channel();
        let mut client = Client::install_inner(false, Some(observe)).unwrap();
        let hwnd = HWND(client.hwnd as *mut _);
        let timeout = Duration::from_secs(2);
        open_popup(hwnd, &messages);
        client.request_shutdown().unwrap();
        client.shutdown().unwrap();
        assert_popup_exited_before_owner_destroyed(hwnd, &messages);
        assert_eq!(client.try_recv(), Err(TryRecvError::Disconnected));

        let (observe, messages) = channel();
        let mut client = Client::install_inner(false, Some(observe)).unwrap();
        let hwnd = HWND(client.hwnd as *mut _);
        client.set_locale(Locale::PtBr);
        open_popup(hwnd, &messages);
        unsafe { PostMessageW(Some(hwnd), WM_KEYDOWN, WPARAM(0x1B), LPARAM(0)).unwrap() }; // Escape
        assert_eq!(messages.recv_timeout(timeout).unwrap().0, WM_EXITMENULOOP);
        assert_eq!(client.try_recv(), Err(TryRecvError::Empty));

        for (key, event) in [
            (b'a', ClientEvent::Show),
            (b'c', ClientEvent::Settings),
            (b's', ClientEvent::Quit),
        ] {
            open_popup(hwnd, &messages);
            unsafe {
                PostMessageW(Some(hwnd), WM_CHAR, WPARAM(key as usize), LPARAM(0)).unwrap();
            }
            assert_eq!(client.events.recv_timeout(timeout).unwrap(), event);
            if event != ClientEvent::Quit {
                assert_eq!(messages.recv_timeout(timeout).unwrap().0, WM_EXITMENULOOP);
            }
        }
        // Selecting Quit must stop the worker even if the GPUI thread has not
        // reacted to Quit yet (and has not requested cleanup itself).
        assert!(wait_for_thread(client.worker.as_ref().unwrap(), timeout).unwrap());
        assert_popup_exited_before_owner_destroyed(hwnd, &messages);
        client.shutdown().unwrap();
        assert_eq!(client.try_recv(), Err(TryRecvError::Disconnected));
    }

    fn open_popup(hwnd: HWND, messages: &Receiver<(u32, usize)>) {
        let callback = unsafe { client_message().unwrap() };
        unsafe {
            PostMessageW(
                Some(hwnd),
                callback,
                WPARAM((240 << 16) | 240),
                LPARAM(WM_CONTEXTMENU as isize),
            )
            .unwrap();
        }
        let timeout = Duration::from_secs(2);
        assert_eq!(messages.recv_timeout(timeout).unwrap().0, WM_ENTERMENULOOP);
        let (message, menu) = messages.recv_timeout(timeout).unwrap();
        assert_eq!(message, WM_INITMENUPOPUP);
        // The High Contrast fallback uses one native separator. The themed
        // menu draws the separator itself and exposes only the three actions.
        let count = unsafe { GetMenuItemCount(Some(HMENU(menu as *mut _))) };
        assert!((3..=4).contains(&count));
    }

    fn assert_popup_exited_before_owner_destroyed(hwnd: HWND, messages: &Receiver<(u32, usize)>) {
        let timeout = Duration::from_secs(2);
        assert_eq!(messages.recv_timeout(timeout).unwrap().0, WM_EXITMENULOOP);
        let (message, menu_active) = messages.recv_timeout(timeout).unwrap();
        assert_eq!(message, WM_DESTROY);
        assert_eq!(menu_active, 0, "menu resources have already gone away");
        assert!(!unsafe { IsWindow(Some(hwnd)).as_bool() });
    }
}
