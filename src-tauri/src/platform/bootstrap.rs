use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::Context;
use tauri::{App, Manager};

use crate::app::config::AppConfig;
use crate::app::manager::{GitFactory, RepoCommand, RepoManager};
use crate::domain::ports::GitPort;
use crate::infra::git_cli::GitCliAdapter;
use crate::infra::logging::LogRingBuffer;
use crate::infra::state_store::TomlStateStore;
use crate::infra::watcher::RepoWatchers;
use crate::platform::commands::{AppState, RuntimeHandles, TauriUiWake};
use crate::platform::tray::{TrayState, open_or_focus_main_window};
use crate::platform::win_events;

/// Startup parameters passed into Tauri's `.setup` hook.
pub struct BootContext {
    pub config_path: PathBuf,
    pub state_path: PathBuf,
    pub log_dir: PathBuf,
    pub config: AppConfig,
    pub log_ring: LogRingBuffer,
    pub minimized: bool,
    pub allow_exit: Arc<AtomicBool>,
}

/// Wire up the core sync engine, filesystem watchers, dedicated Win32 lifecycle loop,
/// Tauri system tray, and optional initial main window.
pub fn setup_app(app: &mut App, ctx: BootContext) -> Result<(), Box<dyn std::error::Error>> {
    let app_handle = app.handle().clone();
    let state_store = Arc::new(TomlStateStore::new(ctx.state_path.clone()));
    let general_flags = Arc::new(RwLock::new(ctx.config.general.clone()));
    let ui_wake = Arc::new(TauriUiWake::new(app_handle.clone()));

    let git_factory: GitFactory = Arc::new(|repo, general| {
        let timeout = Duration::from_secs(general.git_timeout_seconds);
        Arc::new(GitCliAdapter::with_git_bin(
            &repo.path,
            timeout,
            general.git_path.clone(),
        )) as Arc<dyn GitPort>
    });

    let manager = Arc::new(RepoManager::start(
        &ctx.config,
        git_factory,
        state_store,
        ui_wake,
    ));

    let mgr_for_watch = Arc::clone(&manager);
    let watchers = RepoWatchers::start(
        &ctx.config,
        Arc::new(move |repo_name| mgr_for_watch.send_to(repo_name, RepoCommand::FileChanged)),
    )?;

    let scheduler = manager.spawn_scheduler().context("无法启动定时调度线程")?;

    let (mut win_events_handle, sys_event_rx) = win_events::spawn_system_event_loop()?;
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
        tray: Mutex::new(tray),
        config_op_lock: Mutex::new(()),
        runtime_handles: Mutex::new(Some(RuntimeHandles {
            scheduler,
            win_events: win_events_handle,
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
