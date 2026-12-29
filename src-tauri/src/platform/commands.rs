use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_autostart::ManagerExt;
use tracing::{error, info};
use tracing_appender::non_blocking::WorkerGuard;

use crate::app::config::{AppConfig, GeneralConfig};
use crate::app::manager::{RepoCommand, RepoManager, SchedulerHandle};
use crate::domain::error::ConfigError;
use crate::domain::model::{LogEntry, RepoInspection, RepoStatusSnapshot};
use crate::domain::ports::UiWakePort;
use crate::domain::safety::is_unc_path;
use crate::infra::git_cli::GitCliAdapter;
use crate::infra::logging::LogRingBuffer;
use crate::infra::watcher::RepoWatchers;
use crate::platform::notifications::TauriNotifier;
use crate::platform::tray::{
    MAIN_WINDOW_LABEL, TrayState, open_directory_with_shell, open_file_with_shell,
};
use crate::platform::win_events::SystemEventLoopHandle;

pub const EVENT_SNAPSHOTS_UPDATED: &str = "sync://snapshots-updated";
pub const EVENT_CONFIG_RELOADED: &str = "sync://config-reloaded";

const MAX_LOG_QUERY_LIMIT: usize = 500;

/// Structured error DTO returned by every Tauri command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    pub code: String,
    pub message: String,
}

impl ApiError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn from_config_error(err: ConfigError) -> Self {
        let code = match err {
            ConfigError::Validation(_) | ConfigError::ParseFailed { .. } => "CONFIG_VALIDATION",
            ConfigError::ReadFailed { .. }
            | ConfigError::WriteFailed { .. }
            | ConfigError::AppDirUnavailable
            | ConfigError::SerializeFailed(_) => "CONFIG_IO",
        };
        Self::new(code, err.to_string())
    }
}

/// Whitelisted local paths openable from the UI (eliminates arbitrary path traversal).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ManagedPathTarget {
    ConfigFile,
    ConfigDir,
    LogDir,
    RepoDir { name: String },
}

/// Read-only runtime environment metadata displayed on the Settings page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeInfo {
    pub config_path: String,
    pub state_path: String,
    pub log_dir: String,
    pub effective_machine_name: String,
    pub app_version: String,
}

/// Background thread handles joined gracefully on explicit Tray Quit.
pub struct RuntimeHandles {
    pub scheduler: Option<SchedulerHandle>,
    pub win_events: Option<SystemEventLoopHandle>,
}

/// Shared Tauri managed application state bridging backend engines and IPC commands.
pub struct AppState {
    pub config_path: PathBuf,
    pub state_path: PathBuf,
    pub log_dir: PathBuf,
    pub config: RwLock<AppConfig>,
    pub general_flags: Arc<RwLock<GeneralConfig>>,
    pub manager: Arc<RepoManager>,
    pub watchers: Mutex<Option<RepoWatchers>>,
    pub log_ring: LogRingBuffer,
    pub log_guard: Mutex<Option<WorkerGuard>>,
    pub notifier: Arc<TauriNotifier>,
    pub tray: Mutex<TrayState>,
    pub config_op_lock: Mutex<()>,
    pub runtime_handles: Mutex<Option<RuntimeHandles>>,
    pub shutting_down: AtomicBool,
    pub allow_exit: Arc<AtomicBool>,
}

impl AppState {
    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::Acquire)
    }

    pub fn current_config(&self) -> AppConfig {
        self.config.read().map(|c| c.clone()).unwrap_or_default()
    }

    pub fn runtime_info(&self) -> RuntimeInfo {
        let cfg = self.current_config();
        RuntimeInfo {
            config_path: self.config_path.display().to_string(),
            state_path: self.state_path.display().to_string(),
            log_dir: self.log_dir.display().to_string(),
            effective_machine_name: cfg.effective_machine_name(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }

    pub fn refresh_tray(&self, snapshots: &[RepoStatusSnapshot]) {
        if let Ok(mut tray) = self.tray.lock() {
            tray.refresh(snapshots);
        }
    }

    pub fn open_managed_path_sync(&self, target: &ManagedPathTarget) -> Result<(), ApiError> {
        let cfg = self.current_config();
        let resolved = resolve_managed_path(&self.config_path, &self.log_dir, &cfg, target)?;
        match target {
            ManagedPathTarget::ConfigFile => {
                if !resolved.is_file() {
                    return Err(ApiError::new(
                        "PATH_NOT_FOUND",
                        format!("目标配置文件不存在或不是普通文件：{}", resolved.display()),
                    ));
                }
                open_file_with_shell(&resolved)
                    .map_err(|msg| ApiError::new("OPEN_PATH_FAILED", msg))
            }
            ManagedPathTarget::ConfigDir
            | ManagedPathTarget::LogDir
            | ManagedPathTarget::RepoDir { .. } => {
                if !resolved.is_dir() {
                    return Err(ApiError::new(
                        "PATH_NOT_FOUND",
                        format!("目标目录不存在或不是文件夹：{}", resolved.display()),
                    ));
                }
                open_directory_with_shell(&resolved)
                    .map_err(|msg| ApiError::new("OPEN_PATH_FAILED", msg))
            }
        }
    }

    pub fn save_and_reload_blocking(
        &self,
        app: &AppHandle,
        new_cfg: AppConfig,
    ) -> Result<AppConfig, ApiError> {
        if self.is_shutting_down() {
            return Err(ApiError::new(
                "SHUTTING_DOWN",
                "应用正在退出，已取消保存配置",
            ));
        }
        let _guard = self
            .config_op_lock
            .lock()
            .map_err(|_| ApiError::new("INTERNAL_ERROR", "配置操作锁状态异常"))?;
        if self.is_shutting_down() {
            return Err(ApiError::new(
                "SHUTTING_DOWN",
                "应用正在退出，已取消保存配置",
            ));
        }

        new_cfg
            .save_to_path(&self.config_path)
            .map_err(ApiError::from_config_error)?;
        self.apply_loaded_config(app, new_cfg.clone())?;
        info!(repos = new_cfg.repos.len(), "已保存配置并完成全链路热重载");
        Ok(new_cfg)
    }

    pub fn reload_config_from_disk_blocking(&self, app: &AppHandle) -> Result<AppConfig, ApiError> {
        if self.is_shutting_down() {
            return Err(ApiError::new(
                "SHUTTING_DOWN",
                "应用正在退出，已取消重载配置",
            ));
        }
        let _guard = self
            .config_op_lock
            .lock()
            .map_err(|_| ApiError::new("INTERNAL_ERROR", "配置操作锁状态异常"))?;
        if self.is_shutting_down() {
            return Err(ApiError::new(
                "SHUTTING_DOWN",
                "应用正在退出，已取消重载配置",
            ));
        }

        let new_cfg =
            AppConfig::load_from_path(&self.config_path).map_err(ApiError::from_config_error)?;
        self.apply_loaded_config(app, new_cfg.clone())?;
        info!(repos = new_cfg.repos.len(), "已从磁盘热重载配置文件");
        Ok(new_cfg)
    }

    fn apply_loaded_config(&self, app: &AppHandle, new_cfg: AppConfig) -> Result<(), ApiError> {
        if let Ok(mut guard) = self.general_flags.write() {
            *guard = new_cfg.general.clone();
        }
        if let Ok(mut guard) = self.config.write() {
            *guard = new_cfg.clone();
        }

        self.manager.reload_config(&new_cfg);

        let mut watcher_err = None;
        if let Ok(mut guard) = self.watchers.lock()
            && let Some(watchers) = guard.as_mut()
            && let Err(err) = watchers.reload(&new_cfg)
        {
            error!(error = %err, "重载文件监听器失败");
            watcher_err = Some(ApiError::new(
                "WATCHER_RELOAD_FAILED",
                format!("配置已保存并应用到同步引擎，但文件监听器重载失败：{err}"),
            ));
        }

        let snapshots = self.manager.snapshots_ordered();
        let app_for_tray = app.clone();
        let _ = app.run_on_main_thread(move || {
            if let Some(st) = app_for_tray.try_state::<AppState>()
                && !st.is_shutting_down()
                && let Ok(mut tray) = st.tray.lock()
            {
                let fresh_snaps = st.manager.snapshots_ordered();
                if let Err(err) = tray.rebuild_menu(&app_for_tray, &fresh_snaps) {
                    error!(error = %err, "重建托盘菜单失败");
                }
            }
        });

        if app.get_webview_window(MAIN_WINDOW_LABEL).is_some() {
            let _ = app.emit_to(MAIN_WINDOW_LABEL, EVENT_CONFIG_RELOADED, &new_cfg);
            let _ = app.emit_to(MAIN_WINDOW_LABEL, EVENT_SNAPSHOTS_UPDATED, &snapshots);
        }
        if let Some(err) = watcher_err {
            return Err(err);
        }
        Ok(())
    }

    /// Gracefully shut down watchers, scheduler, repo workers, and Win32 lifecycle thread
    /// off the UI thread before allowing Tauri to exit.
    pub fn initiate_graceful_shutdown(&self, app: AppHandle) {
        if self.shutting_down.swap(true, Ordering::AcqRel) {
            return;
        }
        info!("收到托盘退出指令，开始执行安全停机...");

        if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
            let _ = window.close();
        }
        if let Ok(tray) = self.tray.lock() {
            tray.set_shutting_down_tooltip();
        }

        let _ = std::thread::Builder::new()
            .name("shutdown-worker".into())
            .spawn(move || {
                let state = app.state::<AppState>();
                if let Ok(mut guard) = state.watchers.lock() {
                    let _ = guard.take();
                }
                let handles = state
                    .runtime_handles
                    .lock()
                    .ok()
                    .and_then(|mut guard| guard.take());
                if let Some(handles) = handles {
                    if let Some(scheduler) = handles.scheduler {
                        scheduler.stop_and_join();
                    }
                    state.manager.shutdown_and_join();
                    if let Some(win_events) = handles.win_events {
                        win_events.stop_and_join();
                    }
                } else {
                    state.manager.shutdown_and_join();
                }
                state.allow_exit.store(true, Ordering::Release);
                info!("sync-tool 已安全退出");
                // Explicitly drop the non-blocking log worker guard before `app.exit(0)` so final
                // shutdown entries flush to disk cleanly.
                if let Ok(mut guard) = state.log_guard.lock() {
                    let _ = guard.take();
                }
                app.exit(0);
            });
    }

    /// Bounded synchronous cleanup executed on Windows `WM_ENDSESSION` (`wparam != 0`) from the
    /// Win32 lifecycle thread: stops watchers & scheduler, drains in-flight repo workers up to
    /// 1.5s without self-joining the lifecycle thread, flushes logs, then exits Tauri cleanly.
    pub fn perform_session_end_cleanup(&self, app: &AppHandle) {
        self.allow_exit.store(true, Ordering::Release);
        if self.shutting_down.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Ok(mut guard) = self.watchers.lock() {
            let _ = guard.take();
        }
        let scheduler = self
            .runtime_handles
            .lock()
            .ok()
            .and_then(|mut guard| guard.as_mut().and_then(|h| h.scheduler.take()));
        if let Some(scheduler) = scheduler {
            scheduler.stop_and_join();
        }
        self.manager
            .shutdown_with_timeout(Duration::from_millis(1500));
        info!("已响应 Windows 会话结束并完成限时资源回收");
        if let Ok(mut guard) = self.log_guard.lock() {
            let _ = guard.take();
        }
        app.exit(0);
    }
}

/// Pure path resolver enforcing the managed-path whitelist (unit-testable without Tauri runtime).
pub fn resolve_managed_path(
    config_path: &Path,
    log_dir: &Path,
    config: &AppConfig,
    target: &ManagedPathTarget,
) -> Result<PathBuf, ApiError> {
    match target {
        ManagedPathTarget::ConfigFile => Ok(config_path.to_path_buf()),
        ManagedPathTarget::ConfigDir => config_path
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| ApiError::new("PATH_NOT_FOUND", "无法解析配置文件所在目录")),
        ManagedPathTarget::LogDir => Ok(log_dir.to_path_buf()),
        ManagedPathTarget::RepoDir { name } => config
            .repos
            .iter()
            .find(|r| r.name == *name)
            .map(|r| r.path.clone())
            .ok_or_else(|| ApiError::new("NOT_FOUND", format!("未找到名为 {name} 的受管仓库"))),
    }
}

/// Implements `UiWakePort` for Tauri: coalesces refreshes, updates the system tray on the main
/// thread, and emits IPC events ONLY while the `"main"` WebviewWindow exists.
pub struct TauriUiWake {
    app_handle: AppHandle,
    refresh_pending: Arc<AtomicBool>,
}

impl TauriUiWake {
    pub fn new(app_handle: AppHandle) -> Self {
        Self {
            app_handle,
            refresh_pending: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl UiWakePort for TauriUiWake {
    fn post_refresh(&self) {
        if self
            .refresh_pending
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let app = self.app_handle.clone();
        let pending = Arc::clone(&self.refresh_pending);
        if self
            .app_handle
            .run_on_main_thread(move || {
                pending.store(false, Ordering::Release);
                let Some(state) = app.try_state::<AppState>() else {
                    return;
                };
                if state.is_shutting_down() {
                    return;
                }
                let snapshots = state.manager.snapshots_ordered();
                state.refresh_tray(&snapshots);
                if app.get_webview_window(MAIN_WINDOW_LABEL).is_some() {
                    let _ = app.emit_to(MAIN_WINDOW_LABEL, EVENT_SNAPSHOTS_UPDATED, &snapshots);
                }
            })
            .is_err()
        {
            self.refresh_pending.store(false, Ordering::Release);
        }
    }
}

#[tauri::command]
pub fn get_repo_snapshots(state: State<'_, AppState>) -> Result<Vec<RepoStatusSnapshot>, ApiError> {
    Ok(state.manager.snapshots_ordered())
}

#[tauri::command]
pub fn get_app_config(state: State<'_, AppState>) -> Result<AppConfig, ApiError> {
    Ok(state.current_config())
}

#[tauri::command]
pub fn get_runtime_info(state: State<'_, AppState>) -> Result<RuntimeInfo, ApiError> {
    Ok(state.runtime_info())
}

#[tauri::command]
pub async fn save_app_config(app: AppHandle, config: AppConfig) -> Result<AppConfig, ApiError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state.save_and_reload_blocking(&app, config)
    })
    .await
    .map_err(|err| ApiError::new("INTERNAL_ERROR", format!("保存配置后台任务异常: {err}")))?
}

#[tauri::command]
pub async fn reload_config_from_disk(app: AppHandle) -> Result<AppConfig, ApiError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state.reload_config_from_disk_blocking(&app)
    })
    .await
    .map_err(|err| ApiError::new("INTERNAL_ERROR", format!("重载配置后台任务异常: {err}")))?
}

#[tauri::command]
pub async fn inspect_repo_path(app: AppHandle, path: String) -> Result<RepoInspection, ApiError> {
    let trimmed = path.trim().to_string();
    if trimmed.is_empty() {
        return Err(ApiError::new("INVALID_PATH", "请先输入或选择本地仓库目录"));
    }
    let candidate = PathBuf::from(&trimmed);
    if is_unc_path(&candidate) {
        return Err(ApiError::new(
            "INVALID_PATH",
            "暂不支持探测网络共享（UNC）路径，请选择本地磁盘目录",
        ));
    }

    let (timeout, git_path) = {
        let state = app.state::<AppState>();
        let general = state
            .general_flags
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        (
            Duration::from_secs(general.git_timeout_seconds.min(15)),
            general.git_path,
        )
    };

    tauri::async_runtime::spawn_blocking(move || {
        GitCliAdapter::inspect_path(candidate, timeout, git_path)
            .map_err(|err| ApiError::new("GIT_INSPECT_FAILED", err.to_string()))
    })
    .await
    .map_err(|err| ApiError::new("INTERNAL_ERROR", format!("探测仓库目录后台任务异常: {err}")))?
}

#[tauri::command]
pub fn sync_all(state: State<'_, AppState>) -> Result<(), ApiError> {
    state.manager.broadcast(RepoCommand::ManualSync);
    Ok(())
}

#[tauri::command]
pub fn sync_repo(state: State<'_, AppState>, name: String) -> Result<(), ApiError> {
    ensure_repo_exists(&state.current_config(), &name)?;
    state.manager.send_to(&name, RepoCommand::ManualSync);
    Ok(())
}

#[tauri::command]
pub fn set_repo_paused(
    state: State<'_, AppState>,
    name: String,
    paused: bool,
) -> Result<(), ApiError> {
    ensure_repo_exists(&state.current_config(), &name)?;
    state.manager.set_repo_paused(&name, paused);
    Ok(())
}

#[tauri::command]
pub fn set_all_paused(state: State<'_, AppState>, paused: bool) -> Result<(), ApiError> {
    state.manager.broadcast(RepoCommand::SetPaused(paused));
    Ok(())
}

#[tauri::command]
pub fn get_recent_logs(
    state: State<'_, AppState>,
    limit: Option<usize>,
) -> Result<Vec<LogEntry>, ApiError> {
    let clamped = limit.unwrap_or(200).clamp(1, MAX_LOG_QUERY_LIMIT);
    Ok(state.log_ring.recent(clamped))
}

#[tauri::command]
pub async fn open_managed_path(app: AppHandle, target: ManagedPathTarget) -> Result<(), ApiError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state.open_managed_path_sync(&target)
    })
    .await
    .map_err(|err| ApiError::new("INTERNAL_ERROR", format!("打开路径后台任务异常: {err}")))?
}

#[tauri::command]
pub async fn get_autostart_enabled(app: AppHandle) -> Result<bool, ApiError> {
    tauri::async_runtime::spawn_blocking(move || {
        app.autolaunch()
            .is_enabled()
            .map_err(|err| ApiError::new("AUTOSTART_ERROR", format!("读取开机自启状态失败: {err}")))
    })
    .await
    .map_err(|err| ApiError::new("INTERNAL_ERROR", format!("读取自启后台任务异常: {err}")))?
}

#[tauri::command]
pub async fn set_autostart_enabled(app: AppHandle, enabled: bool) -> Result<bool, ApiError> {
    tauri::async_runtime::spawn_blocking(move || {
        let manager = app.autolaunch();
        let op = if enabled {
            manager.enable()
        } else {
            manager.disable()
        };
        op.map_err(|err| ApiError::new("AUTOSTART_ERROR", format!("更新开机自启设置失败: {err}")))?;
        manager
            .is_enabled()
            .map_err(|err| ApiError::new("AUTOSTART_ERROR", format!("核验开机自启状态失败: {err}")))
    })
    .await
    .map_err(|err| ApiError::new("INTERNAL_ERROR", format!("设置自启后台任务异常: {err}")))?
}

#[tauri::command]
pub async fn send_test_notification(app: AppHandle) -> Result<(), ApiError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state
            .notifier
            .send_test()
            .map_err(|msg| ApiError::new("NOTIFICATION_ERROR", msg))
    })
    .await
    .map_err(|err| ApiError::new("INTERNAL_ERROR", format!("测试通知后台任务异常: {err}")))?
}

fn ensure_repo_exists(config: &AppConfig, name: &str) -> Result<(), ApiError> {
    if config.repos.iter().any(|r| r.name == name) {
        Ok(())
    } else {
        Err(ApiError::new(
            "NOT_FOUND",
            format!("未找到名为 {name} 的受管仓库"),
        ))
    }
}
