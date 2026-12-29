#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Context, Result};
use tracing::{error, info};

use sync_tool::app::config::AppConfig;
use sync_tool::app::manager::{GitFactory, RepoCommand, RepoManager};
use sync_tool::domain::ports::GitPort;
use sync_tool::infra::git_cli::GitCliAdapter;
use sync_tool::infra::logging;
use sync_tool::infra::state_store::TomlStateStore;
use sync_tool::infra::watcher::RepoWatchers;
use sync_tool::platform::cli::CliArgs;
use sync_tool::platform::single_instance;
use sync_tool::platform::tray::{TrayAction, TrayController, open_with_shell};
use sync_tool::platform::win_events;

fn main() -> Result<()> {
    let cli = CliArgs::parse();
    let custom_config = cli.config_path.is_some();
    let config_path = match cli.config_path {
        Some(p) => p,
        None => AppConfig::default_config_path()?,
    };

    if cli.check_config_only {
        let (config, created) = AppConfig::load_or_create_default(&config_path)?;
        if created {
            println!("已自动生成默认配置文件: {}", config_path.display());
        }
        if config.repos.is_empty() {
            println!(
                "配置校验通过: {}（当前共有 0 个受管仓库，可编辑配置或在界面中添加）",
                config_path.display()
            );
        } else {
            println!(
                "配置校验通过: {}（共 {} 个仓库）",
                config_path.display(),
                config.repos.len()
            );
        }
        return Ok(());
    }

    let _instance_guard = match single_instance::acquire_single_instance()? {
        Some(guard) => guard,
        None => return Ok(()),
    };

    let log_dir = AppConfig::default_log_dir()?;
    // `_log_ring` is retained for M3 Tauri live log view integration.
    let (_log_guard, _log_ring) = logging::init_logging(&log_dir)?;

    let (config, created) = match AppConfig::load_or_create_default(&config_path) {
        Ok(pair) => pair,
        Err(err) => {
            error!(config = %config_path.display(), error = %err, "加载配置文件失败");
            return Err(err.into());
        }
    };
    if created {
        info!(config = %config_path.display(), "首次启动已自动生成默认配置文件");
    }
    info!(config = %config_path.display(), repos = config.repos.len(), "sync-tool 启动");

    let state_path = if custom_config {
        config_path.with_file_name("state.toml")
    } else {
        AppConfig::default_state_path()?
    };
    let state_store = Arc::new(TomlStateStore::new(state_path));

    let (event_window, sys_event_rx) = win_events::create_system_event_loop()?;
    let ui_handle = event_window.handle();
    let general_flags = Arc::new(RwLock::new(config.general.clone()));

    let git_factory: GitFactory = Arc::new(|repo, general| {
        let timeout = Duration::from_secs(general.git_timeout_seconds);
        Arc::new(GitCliAdapter::with_git_bin(
            &repo.path,
            timeout,
            general.git_path.clone(),
        )) as Arc<dyn GitPort>
    });

    let manager = Arc::new(RepoManager::start(
        &config,
        git_factory,
        state_store,
        Arc::new(ui_handle),
    ));

    let mgr_for_watch = Arc::clone(&manager);
    let mut watchers = RepoWatchers::start(
        &config,
        Arc::new(move |repo_name| mgr_for_watch.send_to(repo_name, RepoCommand::FileChanged)),
    )?;

    let mut tray = TrayController::build(&manager.snapshots_ordered())?;
    let tray_action_rx = tray.spawn_action_listener(Arc::new(ui_handle))?;

    let scheduler = manager.spawn_scheduler().context("无法启动定时调度线程")?;
    win_events::spawn_lifecycle_bridge(
        sys_event_rx,
        Arc::clone(&manager),
        Arc::clone(&general_flags),
    )?;

    event_window.run_message_loop(|| {
        while let Ok(action) = tray_action_rx.try_recv() {
            match action {
                TrayAction::SyncAll => manager.broadcast(RepoCommand::ManualSync),
                TrayAction::SyncRepo(name) => manager.send_to(&name, RepoCommand::ManualSync),
                TrayAction::TogglePauseRepo(name) => {
                    let next_paused = tray.next_repo_pause_state(&name);
                    manager.set_repo_paused(&name, next_paused);
                }
                TrayAction::TogglePauseAll => {
                    let paused = tray.toggle_paused_state();
                    manager.broadcast(RepoCommand::SetPaused(paused));
                }
                TrayAction::ReloadConfig => match AppConfig::load_from_path(&config_path) {
                    Ok(new_cfg) => {
                        if let Ok(mut guard) = general_flags.write() {
                            *guard = new_cfg.general.clone();
                        }
                        manager.reload_config(&new_cfg);
                        if let Err(err) = watchers.reload(&new_cfg) {
                            error!(error = %err, "重载文件监听器失败");
                        }
                        if let Err(err) = tray.rebuild_menu(&manager.snapshots_ordered()) {
                            error!(error = %err, "重建托盘菜单失败");
                        }
                        info!(repos = new_cfg.repos.len(), "已热重载配置文件");
                    }
                    Err(err) => error!(error = %err, "热重载配置文件校验失败，保持原配置运行"),
                },
                TrayAction::OpenConfig => open_with_shell(&config_path),
                TrayAction::OpenLogs => open_with_shell(&log_dir),
                TrayAction::Quit => {
                    ui_handle.post_quit();
                    return;
                }
            }
        }
        tray.refresh(&manager.snapshots_ordered());
    });

    drop(watchers);
    scheduler.stop_and_join();
    manager.shutdown_and_join();
    drop(event_window);
    info!("sync-tool 已安全退出");
    Ok(())
}
