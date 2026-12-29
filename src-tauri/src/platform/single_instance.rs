use std::path::Path;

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

/// Compute a deterministic 16-hex-char scope suffix for a custom `--config` path so separate
/// config files can run isolated instances without silently waking the default instance.
pub fn config_scope_id(config_path: &Path) -> String {
    let raw = config_path.to_string_lossy().replace('/', "\\");
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let normalized = if cfg!(windows) {
        stripped.to_ascii_lowercase()
    } else {
        stripped.to_string()
    };
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in normalized.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Acquire the per-user Windows named mutex to prevent duplicate tray instances for the same scope.
pub fn acquire_single_instance(scope: Option<&str>) -> Result<Option<SingleInstanceGuard>> {
    let name = match scope {
        Some(id) => format!("Local\\SyncToolSingleInstanceMutex_{id}"),
        None => "Local\\SyncToolSingleInstanceMutex".to_string(),
    };
    SingleInstanceGuard::acquire(&name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_id_is_deterministic_and_normalizes_separators() {
        let a = config_scope_id(Path::new(r"D:\Profiles\Work\config.toml"));
        let b = config_scope_id(Path::new("d:/profiles/work/config.toml"));
        let c = config_scope_id(Path::new(r"D:\Profiles\Personal\config.toml"));
        assert_eq!(a.len(), 16);
        assert_eq!(a, b);
        assert_ne!(a, c);
    }
}
