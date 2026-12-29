use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::Context;
use tauri::{App, Manager};
use tracing::{info, warn};
use tracing_appender::non_blocking::WorkerGuard;

use crate::app::config::AppConfig;
use crate::app::manager::{GitFactory, ManagerPorts, RepoCommand, RepoManager};
use crate::domain::ports::{GitPort, NotificationPort};
use crate::domain::strategy::ClockSnapshot;
use crate::infra::git_cli::GitCliAdapter;
use crate::infra::logging::LogRingBuffer;
use crate::infra::state_store::TomlStateStore;
use crate::infra::watcher::RepoWatchers;
use crate::platform::commands::{AppState, RuntimeHandles, TauriUiWake};
use crate::platform::notifications::TauriNotifier;
use crate::platform::tray::{TrayState, open_or_focus_main_window};
use crate::platform::win_events::{self, PowerLifecycleHooks};

/// Startup parameters passed into Tauri's `.setup` hook.
pub struct BootContext {
    pub config_path: PathBuf,
    pub state_path: PathBuf,
    pub log_dir: PathBuf,
    pub config: AppConfig,
    pub log_guard: WorkerGuard,
    pub log_ring: LogRingBuffer,
    pub instance_scope: Option<String>,
    pub minimized: bool,
    pub allow_exit: Arc<AtomicBool>,
}

/// Wire up the core sync engine, filesystem watchers, dedicated Win32 lifecycle loop,
/// native notifications, Tauri system tray, and optional initial main window.
pub fn setup_app(app: &mut App, ctx: BootContext) -> Result<(), Box<dyn std::error::Error>> {
    let app_handle = app.handle().clone();
    let state_store = Arc::new(TomlStateStore::new(ctx.state_path.clone()));
    let general_flags = Arc::new(RwLock::new(ctx.config.general.clone()));
    let ui_wake = Arc::new(TauriUiWake::new(app_handle.clone()));
    let notifier = Arc::new(TauriNotifier::new(
        app_handle.clone(),
        Arc::clone(&general_flags),
    ));

    let git_factory: GitFactory = Arc::new(|repo, general| {
        let timeout = Duration::from_secs(general.git_timeout_seconds);
        Arc::new(GitCliAdapter::with_git_bin(
            &repo.path,
            timeout,
            general.git_path.clone(),
        )) as Arc<dyn GitPort>
    });

    let manager = Arc::new(RepoManager::start_with_ports(
        &ctx.config,
        ManagerPorts {
            git_factory,
            state_store,
            ui_wake,
            notifier: Arc::clone(&notifier) as Arc<dyn NotificationPort>,
        },
        ClockSnapshot::current(),
    ));

    let mgr_for_watch = Arc::clone(&manager);
    let mut watchers = RepoWatchers::new(Arc::new(move |repo_name| {
        mgr_for_watch.send_to(repo_name, RepoCommand::FileChanged)
    }));
    if let Err(err) = watchers.reload(&ctx.config) {
        warn!(error = %err, "部分仓库文件监听器启动失败，已跳过异常目录并继续启动");
    }

    let scheduler = manager.spawn_scheduler().context("无法启动定时调度线程")?;

    let mgr_for_check = Arc::clone(&manager);
    let flags_for_check = Arc::clone(&general_flags);
    let mgr_for_flush = Arc::clone(&manager);
    let app_for_end = app_handle.clone();
    let allow_exit_for_end = Arc::clone(&ctx.allow_exit);
    let power_hooks = PowerLifecycleHooks {
        has_flush_work: Arc::new(move || {
            let enabled = flags_for_check
                .read()
                .map(|g| g.sync_on_sleep_or_shutdown)
                .unwrap_or(true);
            enabled && mgr_for_check.has_pending_flush_work()
        }),
        on_bounded_flush: Arc::new(move |budget| {
            let report = mgr_for_flush.flush_dirty_with_timeout(budget);
            info!(
                budget_ms = budget.as_millis() as u64,
                total = report.total,
                completed = report.completed,
                timed_out = report.timed_out,
                "电源/关机限时收尾同步结束"
            );
        }),
        on_end_session: Arc::new(move || {
            allow_exit_for_end.store(true, Ordering::Release);
            if let Some(st) = app_for_end.try_state::<AppState>() {
                st.perform_session_end_cleanup(&app_for_end);
            } else {
                app_for_end.exit(0);
            }
        }),
    };

    let (mut win_events_handle, sys_event_rx) =
        win_events::spawn_system_event_loop(ctx.instance_scope, power_hooks)?;
    let app_for_show = app_handle.clone();
    let bridge_handle = win_events::spawn_lifecycle_bridge(
        sys_event_rx,
        Arc::clone(&manager),
        Arc::clone(&general_flags),
        Arc::new(move || {
            let h = app_for_show.clone();
            let _ = app_for_show.run_on_main_thread(move || {
                open_or_focus_main_window(&h);
            });
        }),
    )?;
    win_events_handle.attach_bridge(bridge_handle);

    let initial_snapshots = manager.snapshots_ordered();
    let tray = TrayState::build(&app_handle, &initial_snapshots)?;

    let app_state = AppState {
        config_path: ctx.config_path,
        state_path: ctx.state_path,
        log_dir: ctx.log_dir,
        config: RwLock::new(ctx.config),
        general_flags,
        manager,
        watchers: Mutex::new(Some(watchers)),
        log_ring: ctx.log_ring,
        log_guard: Mutex::new(Some(ctx.log_guard)),
        notifier,
        tray: Mutex::new(tray),
        config_op_lock: Mutex::new(()),
        runtime_handles: Mutex::new(Some(RuntimeHandles {
            scheduler: Some(scheduler),
            win_events: Some(win_events_handle),
        })),
        shutting_down: AtomicBool::new(false),
        allow_exit: ctx.allow_exit,
    };

    app.manage(app_state);
    // Sync any startup status updates that finished before `app.manage` registered `AppState`.
    let managed = app.state::<AppState>();
    managed.refresh_tray(&managed.manager.snapshots_ordered());

    if !ctx.minimized {
        open_or_focus_main_window(&app_handle);
    }

    Ok(())
}
