#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use crossbeam_channel::unbounded;
use tracing::{error, info};
use tray_icon::menu::MenuEvent;

use sync_tool::app::config::AppConfig;
use sync_tool::app::manager::{RepoCommand, RepoManager};
use sync_tool::domain::ports::{GitPort, UiWakePort};
use sync_tool::domain::strategy::ClockSnapshot;
use sync_tool::infra::git_cli::GitCliAdapter;
use sync_tool::infra::logging;
use sync_tool::infra::watcher::RepoWatchers;
use sync_tool::platform::cli::CliArgs;
use sync_tool::platform::single_instance;
use sync_tool::platform::tray::{TrayAction, TrayController, open_with_shell};
use sync_tool::platform::win_events::{self, SystemEvent};

fn main() -> Result<()> {
    let cli = CliArgs::parse();
    let config_path = match cli.config_path {
        Some(p) => p,
        None => AppConfig::default_config_path()?,
    };

    if cli.check_config_only {
        let config = AppConfig::load_from_path(&config_path)?;
        println!(
            "配置校验通过: {}（共 {} 个仓库）",
            config_path.display(),
            config.repos.len()
        );
        return Ok(());
    }

    let _instance_guard = match single_instance::acquire_single_instance()? {
        Some(guard) => guard,
        None => return Ok(()),
    };

    let log_dir = AppConfig::default_log_dir()?;
    let _log_guard = logging::init_logging(&log_dir)?;

    let config = match AppConfig::load_from_path(&config_path) {
        Ok(cfg) => cfg,
        Err(err) => {
            error!(config = %config_path.display(), error = %err, "加载配置文件失败");
            return Err(err);
        }
    };
    info!(config = %config_path.display(), repos = config.repos.len(), "sync-tool 启动");

    let (event_window, sys_event_rx) = win_events::create_system_event_loop()?;
    let ui_handle = event_window.handle();
    let git_timeout = Duration::from_secs(config.general.git_timeout_seconds);

    let manager = Arc::new(RepoManager::start(
        &config,
        |repo| Box::new(GitCliAdapter::new(&repo.path, git_timeout)) as Box<dyn GitPort>,
        Arc::new(ui_handle),
    ));

    let mgr_for_watch = Arc::clone(&manager);
    let _watchers = RepoWatchers::start(
        &config,
        Arc::new(move |repo_name| mgr_for_watch.send_to(repo_name, RepoCommand::FileChanged)),
    )?;

    let mut tray = TrayController::build(&manager.snapshots_ordered())?;
    let action_map = tray.action_map_clone();
    let running = Arc::new(AtomicBool::new(true));

    // Periodic strategy tick (15s) and lightweight remote fetch poll.
    {
        let mgr = Arc::clone(&manager);
        let flag = Arc::clone(&running);
        let poll_interval = Duration::from_secs(config.general.poll_interval_seconds);
        std::thread::Builder::new()
            .name("scheduler-timer".into())
            .spawn(move || {
                let mut last_poll = Instant::now();
                while flag.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_secs(15));
                    if !flag.load(Ordering::Relaxed) {
                        break;
                    }
                    mgr.broadcast(RepoCommand::StrategyTick(ClockSnapshot::current()));
                    if last_poll.elapsed() >= poll_interval {
                        last_poll = Instant::now();
                        mgr.broadcast(RepoCommand::BackgroundPoll);
                    }
                }
            })
            .context("无法启动定时调度线程")?;
    }

    // Windows session & power lifecycle listener.
    {
        let mgr = Arc::clone(&manager);
        let general = config.general.clone();
        std::thread::Builder::new()
            .name("sys-events".into())
            .spawn(move || {
                while let Ok(evt) = sys_event_rx.recv() {
                    info!(event = ?evt, "收到系统生命周期事件");
                    match evt {
                        SystemEvent::SessionLock if general.sync_on_lock => {
                            mgr.broadcast(RepoCommand::SessionFlush);
                        }
                        SystemEvent::Suspend | SystemEvent::Shutdown
                            if general.sync_on_sleep_or_shutdown =>
                        {
                            mgr.broadcast(RepoCommand::SessionFlush);
                        }
                        SystemEvent::SessionUnlock | SystemEvent::Resume
                            if general.pull_on_unlock_or_wake =>
                        {
                            mgr.broadcast(RepoCommand::BackgroundPoll);
                        }
                        _ => {}
                    }
                }
            })
            .context("无法启动系统事件处理线程")?;
    }

    // Blocking tray menu event forwarder waking the Win32 UI loop with 0% polling.
    let (tray_action_tx, tray_action_rx) = unbounded::<TrayAction>();
    std::thread::Builder::new()
        .name("tray-menu-events".into())
        .spawn(move || {
            let menu_rx = MenuEvent::receiver();
            while let Ok(event) = menu_rx.recv() {
                if let Some(action) = action_map.get(&event.id).cloned() {
                    let _ = tray_action_tx.send(action);
                    ui_handle.post_refresh();
                }
            }
        })
        .context("无法启动托盘菜单监听线程")?;

    event_window.run_message_loop(|| {
        while let Ok(action) = tray_action_rx.try_recv() {
            match action {
                TrayAction::SyncAll => manager.broadcast(RepoCommand::ManualSync),
                TrayAction::SyncRepo(name) => manager.send_to(&name, RepoCommand::ManualSync),
                TrayAction::TogglePauseAll => {
                    let paused = tray.toggle_paused_state();
                    manager.broadcast(RepoCommand::SetPaused(paused));
                }
                TrayAction::OpenConfig => open_with_shell(&config_path),
                TrayAction::OpenLogs => open_with_shell(&log_dir),
                TrayAction::Quit => {
                    running.store(false, Ordering::Relaxed);
                    manager.broadcast(RepoCommand::Shutdown);
                    ui_handle.post_quit();
                    return;
                }
            }
        }
        tray.refresh(&manager.snapshots_ordered());
    });

    running.store(false, Ordering::Relaxed);
    manager.broadcast(RepoCommand::Shutdown);
    info!("sync-tool 已安全退出");
    Ok(())
}
