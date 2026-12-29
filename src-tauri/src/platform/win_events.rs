use std::sync::{Arc, RwLock};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use tracing::info;

use crate::app::config::GeneralConfig;
use crate::app::manager::{RepoCommand, RepoManager};

/// Bounded synchronous flush callback executed on Windows suspend/shutdown broadcasts.
pub type BoundedFlushFn = Arc<dyn Fn(Duration) + Send + Sync>;

/// Synchronous power & session-end callbacks executed on Windows broadcasts.
#[derive(Clone)]
pub struct PowerLifecycleHooks {
    /// Fast non-blocking check whether sleep/shutdown flush is enabled and has work to do.
    pub has_flush_work: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Bounded synchronous flush invoked before suspend or shutdown proceeds.
    pub on_bounded_flush: BoundedFlushFn,
    /// Invoked when Windows confirms session end (`WM_ENDSESSION` with `wparam != 0`).
    pub on_end_session: Arc<dyn Fn() + Send + Sync>,
}

/// Windows session & power lifecycle events that drive editor-agnostic syncing,
/// plus single-instance wakeup requests to show the main dashboard window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemEvent {
    SessionLock,
    SessionUnlock,
    Resume,
    ShowMainWindow,
}

#[cfg(windows)]
mod imp {
    use std::ptr;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use anyhow::{Result, bail};
    use crossbeam_channel::Sender;
    use tracing::{info, warn};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::RemoteDesktop::{
        NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
    };
    use windows_sys::Win32::System::Shutdown::{
        ShutdownBlockReasonCreate, ShutdownBlockReasonDestroy,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DestroyWindow,
        DispatchMessageW, FindWindowW, GetMessageW, MB_ICONERROR, MB_OK, MSG, MSGFLT_ALLOW,
        MessageBoxW, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND, PostMessageW, PostQuitMessage,
        RegisterClassW, TranslateMessage, WM_CLOSE, WM_DESTROY, WM_ENDSESSION, WM_POWERBROADCAST,
        WM_QUERYENDSESSION, WM_WTSSESSION_CHANGE, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_OVERLAPPED, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
    };

    use super::{PowerLifecycleHooks, SystemEvent};

    const BASE_WINDOW_CLASS_NAME: &str = "SyncToolHiddenEventWindow";
    const SHUTDOWN_FLUSH_BUDGET: Duration = Duration::from_secs(4);
    const SUSPEND_FLUSH_BUDGET: Duration = Duration::from_millis(1800);

    pub const WM_APP_QUIT: u32 = 0x8002;
    pub const WM_APP_SHOW_MAIN: u32 = 0x8003;

    fn window_class_wide(scope: Option<&str>) -> Vec<u16> {
        let name = match scope {
            Some(id) => format!("{BASE_WINDOW_CLASS_NAME}_{id}"),
            None => BASE_WINDOW_CLASS_NAME.to_string(),
        };
        name.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Attach to the parent console (if any) so `--check-config` prints output even in Windows
    /// release builds compiled with `windows_subsystem = "windows"`.
    pub fn attach_parent_console() {
        // SAFETY: `AttachConsole(ATTACH_PARENT_PROCESS)` is a safe Win32 call that returns 0 if
        // launched without a parent console (e.g., from Explorer).
        unsafe {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }

    /// Display a native Win32 error dialog for fatal interactive startup errors in GUI builds.
    pub fn show_fatal_error_dialog(title: &str, message: &str) {
        let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let msg_w: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: Both `title_w` and `msg_w` are null-terminated UTF-16 buffers valid across the call.
        unsafe {
            MessageBoxW(
                ptr::null_mut(),
                msg_w.as_ptr(),
                title_w.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }

    /// Active HWND cleared atomically on `WM_DESTROY` / `Drop` so neither double-destroy nor
    /// stale `PostMessageW` to a recycled handle can ever occur.
    static ACTIVE_HWND: AtomicIsize = AtomicIsize::new(0);
    /// Active lifecycle event sender cleared on `SystemEventWindow::drop` so bridge threads exit cleanly.
    static EVENT_TX: Mutex<Option<Sender<SystemEvent>>> = Mutex::new(None);
    /// Active power/shutdown callbacks cleared on `SystemEventWindow::drop` so no Arc leaks on exit.
    static POWER_HOOKS: Mutex<Option<PowerLifecycleHooks>> = Mutex::new(None);

    /// Thread-safe handle used to stop the dedicated hidden Win32 lifecycle event loop on exit.
    #[derive(Clone, Copy, Debug)]
    pub struct WindowHandle;

    impl WindowHandle {
        pub fn post_quit(self) {
            let hwnd = ACTIVE_HWND.load(Ordering::Acquire);
            if hwnd != 0 {
                // SAFETY: `ACTIVE_HWND` is cleared atomically before `DestroyWindow` and inside
                // `WM_DESTROY`, so a non-zero value points to our live hidden window; `PostMessageW`
                // is documented thread-safe.
                unsafe {
                    PostMessageW(hwnd as HWND, WM_APP_QUIT, 0, 0);
                }
            }
        }
    }

    /// Notify an already-running `sync-tool` instance (matching `scope`) to open or focus its window.
    pub fn signal_existing_instance_show_main(scope: Option<&str>) -> bool {
        let class_name = window_class_wide(scope);
        // SAFETY: `class_name` is null-terminated UTF-16 valid for the call; `FindWindowW` returns
        // a valid HWND or null, and `PostMessageW` safely ignores invalid/closing handles.
        unsafe {
            let hwnd = FindWindowW(class_name.as_ptr(), ptr::null());
            if hwnd.is_null() {
                return false;
            }
            PostMessageW(hwnd, WM_APP_SHOW_MAIN, 0, 0) != 0
        }
    }

    /// Invisible top-level window (NOT `HWND_MESSAGE`) required by Windows to receive
    /// `WM_POWERBROADCAST`, `WM_QUERYENDSESSION`, and `WM_WTSSESSION_CHANGE` broadcasts.
    pub struct SystemEventWindow {
        hwnd: HWND,
    }

    impl SystemEventWindow {
        pub fn create(
            scope: Option<&str>,
            tx: Sender<SystemEvent>,
            hooks: PowerLifecycleHooks,
        ) -> Result<Self> {
            if let Ok(mut slot) = EVENT_TX.lock() {
                *slot = Some(tx);
            }
            if let Ok(mut slot) = POWER_HOOKS.lock() {
                *slot = Some(hooks);
            }

            let class_name = window_class_wide(scope);
            let title: Vec<u16> = "sync-tool-lifecycle\0".encode_utf16().collect();

            // SAFETY: Null module name returns the current executable's HINSTANCE.
            let hinstance = unsafe { GetModuleHandleW(ptr::null()) };
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: ptr::null_mut(),
                hCursor: ptr::null_mut(),
                hbrBackground: ptr::null_mut(),
                lpszMenuName: ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };

            // SAFETY: `wc` points to valid UTF-16 `class_name` and a valid `wnd_proc` function;
            // duplicate registration returns 0 with `ERROR_CLASS_ALREADY_EXISTS` and is harmless.
            unsafe {
                RegisterClassW(&wc);
            }

            // SAFETY: Both UTF-16 strings are null-terminated and valid for the duration of the call;
            // `WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` ensures the invisible window never appears in Alt-Tab.
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    class_name.as_ptr(),
                    title.as_ptr(),
                    WS_OVERLAPPED,
                    0,
                    0,
                    0,
                    0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    hinstance,
                    ptr::null(),
                )
            };

            if hwnd.is_null() {
                clear_static_callbacks();
                bail!("创建 Windows 隐藏生命周期监听窗口失败");
            }
            ACTIVE_HWND.store(hwnd as isize, Ordering::Release);

            // SAFETY: `hwnd` is a valid top-level window created on this thread; allows cross-IL
            // single-instance wakeup messages (`WM_APP_SHOW_MAIN`) through Windows UIPI.
            unsafe {
                ChangeWindowMessageFilterEx(hwnd, WM_APP_SHOW_MAIN, MSGFLT_ALLOW, ptr::null_mut());
            }

            // SAFETY: `hwnd` is a valid top-level window created on this thread.
            let registered =
                unsafe { WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) };
            if registered == 0 {
                warn!("WTSRegisterSessionNotification 注册失败，锁屏/解锁事件可能无法触发");
            }

            Ok(Self { hwnd })
        }

        pub fn handle(&self) -> WindowHandle {
            let _ = self.hwnd;
            WindowHandle
        }

        pub fn run_message_loop(&self) {
            // SAFETY: `MSG` is a plain Win32 C struct where all-zero initialization is valid.
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            // SAFETY: Standard Win32 thread message loop blocking in kernel at 0% idle CPU.
            while unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) } > 0 {
                if msg.message == WM_APP_QUIT {
                    break;
                }
                if msg.message == WM_APP_SHOW_MAIN {
                    emit_event(SystemEvent::ShowMainWindow);
                    continue;
                }
                // SAFETY: `msg` was populated by `GetMessageW` above.
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }

    impl Drop for SystemEventWindow {
        fn drop(&mut self) {
            let active = ACTIVE_HWND.swap(0, Ordering::AcqRel);
            if active != 0 {
                let hwnd = active as HWND;
                // SAFETY: `active` was swapped from non-zero to 0 once on the owning thread,
                // guaranteeing `WTSUnRegisterSessionNotification` and `DestroyWindow` run at most once.
                unsafe {
                    WTSUnRegisterSessionNotification(hwnd);
                    DestroyWindow(hwnd);
                }
            }
            clear_static_callbacks();
        }
    }

    fn clear_static_callbacks() {
        if let Ok(mut slot) = EVENT_TX.lock() {
            *slot = None;
        }
        if let Ok(mut slot) = POWER_HOOKS.lock() {
            *slot = None;
        }
    }

    fn emit_event(evt: SystemEvent) {
        if let Ok(slot) = EVENT_TX.lock()
            && let Some(tx) = slot.as_ref()
        {
            let _ = tx.send(evt);
        }
    }

    fn has_pending_power_flush() -> bool {
        let check = POWER_HOOKS
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(|h| Arc::clone(&h.has_flush_work)));
        check.is_some_and(|f| f())
    }

    fn invoke_bounded_flush(budget: Duration) {
        let cb = POWER_HOOKS
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(|h| Arc::clone(&h.on_bounded_flush)));
        if let Some(flush) = cb {
            flush(budget);
        }
    }

    fn invoke_end_session() {
        let cb = POWER_HOOKS
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(|h| Arc::clone(&h.on_end_session)));
        if let Some(end_session) = cb {
            end_session();
        }
    }

    // SAFETY: Win32 window procedure callback invoked exclusively by Windows on the thread that
    // created `hwnd`; every FFI call inside is individually guarded by an unsafe block.
    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_WTSSESSION_CHANGE => {
                match wparam as u32 {
                    WTS_SESSION_LOCK => emit_event(SystemEvent::SessionLock),
                    WTS_SESSION_UNLOCK => emit_event(SystemEvent::SessionUnlock),
                    _ => {}
                }
                0
            }
            WM_POWERBROADCAST => {
                match wparam as u32 {
                    PBT_APMSUSPEND => {
                        if has_pending_power_flush() {
                            info!("收到 Windows 休眠广播，执行限时收尾同步");
                            invoke_bounded_flush(SUSPEND_FLUSH_BUDGET);
                        }
                    }
                    PBT_APMRESUMEAUTOMATIC => emit_event(SystemEvent::Resume),
                    _ => {}
                }
                1
            }
            WM_QUERYENDSESSION => {
                if has_pending_power_flush() {
                    info!("收到 Windows 关机/注销广播，执行限时收尾同步");
                    let reason: Vec<u16> = "sync-tool 正在安全保存并同步 Git 更改\0"
                        .encode_utf16()
                        .collect();
                    // SAFETY: `hwnd` is our valid top-level hidden window and `reason` is null-terminated UTF-16.
                    let blocked = unsafe { ShutdownBlockReasonCreate(hwnd, reason.as_ptr()) } != 0;
                    invoke_bounded_flush(SHUTDOWN_FLUSH_BUDGET);
                    if blocked {
                        // SAFETY: Releases the shutdown block reason registered on `hwnd` above before returning TRUE.
                        unsafe {
                            ShutdownBlockReasonDestroy(hwnd);
                        }
                    }
                }
                1
            }
            WM_ENDSESSION => {
                if wparam != 0 {
                    info!("收到 Windows 会话结束通知（WM_ENDSESSION），放行应用退出");
                    invoke_end_session();
                }
                0
            }
            WM_APP_SHOW_MAIN => {
                emit_event(SystemEvent::ShowMainWindow);
                0
            }
            WM_CLOSE => {
                // Ignore stray external `WM_CLOSE` so the background lifecycle listener cannot be
                // prematurely destroyed outside explicit app shutdown.
                0
            }
            WM_DESTROY => {
                let prev = ACTIVE_HWND.swap(0, Ordering::AcqRel);
                if prev != 0 {
                    // SAFETY: `prev` is this window's still-valid HWND being destroyed once on its owning thread.
                    unsafe {
                        WTSUnRegisterSessionNotification(prev as HWND);
                    }
                }
                // SAFETY: Signals the current lifecycle thread's `GetMessageW` loop to terminate.
                unsafe {
                    PostQuitMessage(0);
                }
                0
            }
            // SAFETY: Forwards unhandled messages to the default Win32 window procedure.
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use anyhow::Result;
    use crossbeam_channel::Sender;

    use super::{PowerLifecycleHooks, SystemEvent};

    #[derive(Clone, Copy, Debug)]
    pub struct WindowHandle;

    impl WindowHandle {
        pub fn post_quit(self) {}
    }

    pub fn attach_parent_console() {}

    pub fn show_fatal_error_dialog(_title: &str, _message: &str) {}

    pub fn signal_existing_instance_show_main(_scope: Option<&str>) -> bool {
        false
    }

    pub struct SystemEventWindow;

    impl SystemEventWindow {
        pub fn create(
            _scope: Option<&str>,
            _tx: Sender<SystemEvent>,
            _hooks: PowerLifecycleHooks,
        ) -> Result<Self> {
            Ok(Self)
        }

        pub fn handle(&self) -> WindowHandle {
            WindowHandle
        }

        pub fn run_message_loop(&self) {}
    }
}

pub use imp::{
    SystemEventWindow, WindowHandle, attach_parent_console, show_fatal_error_dialog,
    signal_existing_instance_show_main,
};

/// Owns the dedicated Win32 hidden lifecycle message-loop thread and joins it cleanly on shutdown.
pub struct SystemEventLoopHandle {
    window_handle: WindowHandle,
    loop_thread: Option<JoinHandle<()>>,
    bridge_thread: Option<JoinHandle<()>>,
}

impl SystemEventLoopHandle {
    pub fn attach_bridge(&mut self, bridge_thread: JoinHandle<()>) {
        self.bridge_thread = Some(bridge_thread);
    }

    pub fn stop_and_join(mut self) {
        self.window_handle.post_quit();
        if let Some(handle) = self.loop_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.bridge_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for SystemEventLoopHandle {
    fn drop(&mut self) {
        if self.loop_thread.is_some() {
            self.window_handle.post_quit();
        }
    }
}

/// Spawn a dedicated Win32 message-loop thread hosting the invisible top-level event window
/// so it coexists cleanly with Tauri's main UI event loop at 0% idle CPU.
pub fn spawn_system_event_loop(
    scope: Option<String>,
    power_hooks: PowerLifecycleHooks,
) -> Result<(SystemEventLoopHandle, Receiver<SystemEvent>)> {
    let (evt_tx, evt_rx): (Sender<SystemEvent>, Receiver<SystemEvent>) = unbounded();
    let (ready_tx, ready_rx) = bounded::<Result<WindowHandle>>(1);

    let loop_thread = std::thread::Builder::new()
        .name("win-lifecycle-events".into())
        .spawn(
            move || match SystemEventWindow::create(scope.as_deref(), evt_tx, power_hooks) {
                Ok(window) => {
                    let handle = window.handle();
                    let _ = ready_tx.send(Ok(handle));
                    window.run_message_loop();
                }
                Err(err) => {
                    let _ = ready_tx.send(Err(err));
                }
            },
        )
        .context("无法启动 Windows 生命周期监听线程")?;

    let window_handle = ready_rx
        .recv()
        .context("等待 Windows 生命周期监听窗口初始化失败")??;

    Ok((
        SystemEventLoopHandle {
            window_handle,
            loop_thread: Some(loop_thread),
            bridge_thread: None,
        },
        evt_rx,
    ))
}

/// Bridge asynchronous Windows lock/unlock/wake and single-instance wakeup events.
pub fn spawn_lifecycle_bridge(
    rx: Receiver<SystemEvent>,
    manager: Arc<RepoManager>,
    general: Arc<RwLock<GeneralConfig>>,
    on_show_main: Arc<dyn Fn() + Send + Sync>,
) -> Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("sys-events".into())
        .spawn(move || {
            while let Ok(evt) = rx.recv() {
                info!(event = ?evt, "收到系统生命周期事件");
                if evt == SystemEvent::ShowMainWindow {
                    on_show_main();
                    continue;
                }
                let flags = general.read().map(|g| g.clone()).unwrap_or_default();
                match evt {
                    SystemEvent::SessionLock if flags.sync_on_lock => {
                        manager.broadcast(RepoCommand::SessionFlush);
                    }
                    SystemEvent::SessionUnlock | SystemEvent::Resume
                        if flags.pull_on_unlock_or_wake =>
                    {
                        manager.broadcast(RepoCommand::BackgroundPoll);
                    }
                    _ => {}
                }
            }
        })
        .context("无法启动系统事件处理线程")
}
