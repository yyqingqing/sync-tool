use anyhow::Result;
use crossbeam_channel::{Receiver, Sender, unbounded};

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
    use std::sync::OnceLock;

    use anyhow::{Result, bail};
    use crossbeam_channel::Sender;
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

    static EVENT_TX: OnceLock<Sender<SystemEvent>> = OnceLock::new();

    /// Thread-safe handle used by worker threads to wake the Win32 UI thread with 0% polling.
    #[derive(Clone, Copy, Debug)]
    pub struct WindowHandle(isize);

    impl WindowHandle {
        pub fn post_quit(self) {
            if self.0 != 0 {
                // SAFETY: `PostMessageW` is documented thread-safe; an invalidated HWND is rejected safely by Windows.
                unsafe {
                    PostMessageW(self.0 as HWND, WM_APP_QUIT, 0, 0);
                }
            }
        }
    }

    impl UiWakePort for WindowHandle {
        fn post_refresh(&self) {
            if self.0 != 0 {
                // SAFETY: `PostMessageW` is thread-safe and posts a user-defined wakeup message.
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
            let _ = EVENT_TX.set(tx);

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

            // SAFETY: `wc` points to valid UTF-16 `class_name` and a valid `wnd_proc` function.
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
                bail!("创建 Windows 隐藏生命周期监听窗口失败");
            }

            // SAFETY: `hwnd` is a valid top-level window created on this thread.
            unsafe {
                WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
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
                if let Some(tx) = EVENT_TX.get() {
                    match wparam as u32 {
                        WTS_SESSION_LOCK => {
                            let _ = tx.send(SystemEvent::SessionLock);
                        }
                        WTS_SESSION_UNLOCK => {
                            let _ = tx.send(SystemEvent::SessionUnlock);
                        }
                        _ => {}
                    }
                }
                0
            }
            WM_POWERBROADCAST => {
                if let Some(tx) = EVENT_TX.get() {
                    match wparam as u32 {
                        PBT_APMSUSPEND => {
                            let _ = tx.send(SystemEvent::Suspend);
                        }
                        PBT_APMRESUMEAUTOMATIC => {
                            let _ = tx.send(SystemEvent::Resume);
                        }
                        _ => {}
                    }
                }
                1
            }
            WM_QUERYENDSESSION => {
                if let Some(tx) = EVENT_TX.get() {
                    let _ = tx.send(SystemEvent::Shutdown);
                }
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
