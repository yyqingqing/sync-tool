use std::sync::{Arc, RwLock};

use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, Sender, unbounded};
use tracing::info;

use crate::app::config::GeneralConfig;
use crate::app::manager::{RepoCommand, RepoManager};

/// Windows session & power lifecycle events that drive editor-agnostic syncing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemEvent {
    SessionLock,
    SessionUnlock,
    Suspend,
    Resume,
    Shutdown,
}

#[cfg(windows)]
mod imp {
    use std::ptr;
    use std::sync::Mutex;

    use anyhow::{Result, bail};
    use crossbeam_channel::Sender;
    use tracing::warn;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::RemoteDesktop::{
        NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, MSG,
        PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND, PostMessageW, PostQuitMessage, RegisterClassW,
        TranslateMessage, WM_DESTROY, WM_POWERBROADCAST, WM_QUERYENDSESSION, WM_WTSSESSION_CHANGE,
        WNDCLASSW, WS_OVERLAPPED, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
    };

    use super::SystemEvent;
    use crate::domain::ports::UiWakePort;

    pub const WM_APP_REFRESH: u32 = 0x8001;
    pub const WM_APP_QUIT: u32 = 0x8002;

    /// Active lifecycle event sender cleared on `SystemEventWindow::drop` so receiver threads exit cleanly.
    static EVENT_TX: Mutex<Option<Sender<SystemEvent>>> = Mutex::new(None);

    /// Thread-safe handle used by worker threads to wake the Win32 UI thread with 0% polling.
    #[derive(Clone, Copy, Debug)]
    pub struct WindowHandle(isize);

    impl WindowHandle {
        pub fn post_quit(self) {
            if self.0 != 0 {
                // SAFETY: `PostMessageW` is documented thread-safe. `SystemEventWindow` outlives
                // the entire UI message loop without being destroyed and recreated, so this HWND
                // is never recycled to an unrelated window while handles are active.
                unsafe {
                    PostMessageW(self.0 as HWND, WM_APP_QUIT, 0, 0);
                }
            }
        }
    }

    impl UiWakePort for WindowHandle {
        fn post_refresh(&self) {
            if self.0 != 0 {
                // SAFETY: `PostMessageW` is thread-safe and posts a private wakeup message to the
                // long-lived hidden event window; if already closing, Windows safely rejects it.
                unsafe {
                    PostMessageW(self.0 as HWND, WM_APP_REFRESH, 0, 0);
                }
            }
        }
    }

    /// Invisible top-level window (NOT `HWND_MESSAGE`) required by Windows to receive
    /// `WM_POWERBROADCAST`, `WM_QUERYENDSESSION`, and `WM_WTSSESSION_CHANGE` broadcasts.
    pub struct SystemEventWindow {
        hwnd: HWND,
    }

    impl SystemEventWindow {
        pub fn create(tx: Sender<SystemEvent>) -> Result<Self> {
            if let Ok(mut slot) = EVENT_TX.lock() {
                *slot = Some(tx);
            }

            let class_name: Vec<u16> = "SyncToolHiddenEventWindow\0".encode_utf16().collect();
            let title: Vec<u16> = "sync-tool\0".encode_utf16().collect();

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

            // SAFETY: Both UTF-16 strings are null-terminated and valid for the duration of the call.
            let hwnd = unsafe {
                CreateWindowExW(
                    0,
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
                if let Ok(mut slot) = EVENT_TX.lock() {
                    *slot = None;
                }
                bail!("创建 Windows 隐藏生命周期监听窗口失败");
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
            WindowHandle(self.hwnd as isize)
        }

        pub fn run_message_loop(&self, mut on_refresh: impl FnMut()) {
            // SAFETY: `MSG` is a plain Win32 C struct where all-zero initialization is valid.
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            // SAFETY: Standard Win32 thread message loop draining messages for this thread.
            while unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) } > 0 {
                if msg.message == WM_APP_REFRESH {
                    on_refresh();
                    continue;
                }
                if msg.message == WM_APP_QUIT {
                    break;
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
            if !self.hwnd.is_null() {
                // SAFETY: `self.hwnd` was registered and created on the same UI thread and is destroyed once.
                unsafe {
                    WTSUnRegisterSessionNotification(self.hwnd);
                    DestroyWindow(self.hwnd);
                }
            }
            if let Ok(mut slot) = EVENT_TX.lock() {
                *slot = None;
            }
        }
    }

    fn emit_event(evt: SystemEvent) {
        if let Ok(slot) = EVENT_TX.lock()
            && let Some(tx) = slot.as_ref()
        {
            let _ = tx.send(evt);
        }
    }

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
                    PBT_APMSUSPEND => emit_event(SystemEvent::Suspend),
                    PBT_APMRESUMEAUTOMATIC => emit_event(SystemEvent::Resume),
                    _ => {}
                }
                1
            }
            WM_QUERYENDSESSION => {
                emit_event(SystemEvent::Shutdown);
                1
            }
            WM_DESTROY => {
                // SAFETY: Signals the current UI thread's `GetMessageW` loop to terminate cleanly.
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

    use super::SystemEvent;
    use crate::domain::ports::UiWakePort;

    #[derive(Clone, Copy, Debug)]
    pub struct WindowHandle;

    impl WindowHandle {
        pub fn post_quit(self) {}
    }

    impl UiWakePort for WindowHandle {
        fn post_refresh(&self) {}
    }

    pub struct SystemEventWindow;

    impl SystemEventWindow {
        pub fn create(_tx: Sender<SystemEvent>) -> Result<Self> {
            Ok(Self)
        }

        pub fn handle(&self) -> WindowHandle {
            WindowHandle
        }

        pub fn run_message_loop(&self, _on_refresh: impl FnMut()) {}
    }
}

pub use imp::{SystemEventWindow, WindowHandle};

pub fn create_system_event_loop() -> Result<(SystemEventWindow, Receiver<SystemEvent>)> {
    let (tx, rx): (Sender<SystemEvent>, Receiver<SystemEvent>) = unbounded();
    let window = SystemEventWindow::create(tx)?;
    Ok((window, rx))
}

/// Bridge Windows lock/unlock/sleep/wake/shutdown events to `RepoManager` using live config flags.
pub fn spawn_lifecycle_bridge(
    rx: Receiver<SystemEvent>,
    manager: Arc<RepoManager>,
    general: Arc<RwLock<GeneralConfig>>,
) -> Result<()> {
    std::thread::Builder::new()
        .name("sys-events".into())
        .spawn(move || {
            while let Ok(evt) = rx.recv() {
                info!(event = ?evt, "收到系统生命周期事件");
                let flags = general.read().map(|g| g.clone()).unwrap_or_default();
                match evt {
                    SystemEvent::SessionLock if flags.sync_on_lock => {
                        manager.broadcast(RepoCommand::SessionFlush);
                    }
                    SystemEvent::Suspend | SystemEvent::Shutdown
                        if flags.sync_on_sleep_or_shutdown =>
                    {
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
        .context("无法启动系统事件处理线程")?;
    Ok(())
}
