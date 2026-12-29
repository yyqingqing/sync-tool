use anyhow::Result;

#[cfg(windows)]
mod imp {
    use std::ptr;

    use anyhow::{Result, bail};
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    pub struct SingleInstanceGuard {
        handle: HANDLE,
    }

    impl SingleInstanceGuard {
        pub fn acquire(name: &str) -> Result<Option<Self>> {
            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: `wide` is null-terminated UTF-16 and lives across the Win32 call;
            // null security attributes use default per-user token security.
            let handle = unsafe { CreateMutexW(ptr::null(), 1, wide.as_ptr()) };
            if handle.is_null() {
                // SAFETY: `GetLastError` reads thread-local Win32 error state set by `CreateMutexW`.
                let err = unsafe { GetLastError() };
                bail!("CreateMutexW 失败，Win32 错误码: {err}");
            }

            // SAFETY: `GetLastError` inspects whether the named mutex already existed.
            let last_error = unsafe { GetLastError() };
            if last_error == ERROR_ALREADY_EXISTS {
                // SAFETY: `handle` is a valid non-null kernel handle returned by `CreateMutexW`.
                unsafe {
                    CloseHandle(handle);
                }
                return Ok(None);
            }

            Ok(Some(Self { handle }))
        }
    }

    impl Drop for SingleInstanceGuard {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                // SAFETY: `self.handle` is owned exclusively by this guard and closed once on drop.
                unsafe {
                    CloseHandle(self.handle);
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use anyhow::Result;

    pub struct SingleInstanceGuard;

    impl SingleInstanceGuard {
        pub fn acquire(_name: &str) -> Result<Option<Self>> {
            Ok(Some(Self))
        }
    }
}

pub use imp::SingleInstanceGuard;

/// Acquire the per-user Windows named mutex to prevent duplicate tray instances.
pub fn acquire_single_instance() -> Result<Option<SingleInstanceGuard>> {
    SingleInstanceGuard::acquire("Local\\SyncToolSingleInstanceMutex")
}
