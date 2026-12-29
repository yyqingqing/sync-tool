pub mod app;
pub mod domain;
pub mod infra;
pub mod platform;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result};
use tracing::{error, info};

use crate::app::config::AppConfig;
use crate::infra::logging;
use crate::platform::bootstrap::{BootContext, setup_app};
use crate::platform::cli::CliArgs;
use crate::platform::commands;
use crate::platform::single_instance;
use crate::platform::tray::handle_run_event;
use crate::platform::win_events;

/// Application assembly root invoked by `main.rs`.
pub fn run() -> Result<()> {
    let cli = CliArgs::parse();
    let custom_config = cli.config_path.is_some();
    let config_path = match cli.config_path {
        Some(p) => resolve_absolute_path(p)?,
        None => AppConfig::default_config_path()?,
    };

    if cli.check_config_only {
        let (config, created) = AppConfig::load_or_create_default(&config_path)?;
        if created {
            println!("已自动生成默认配置文件: {}", config_path.display());
        }
        if config.repos.is_empty() {
            println!(
                "配置校验通过: {}（当前共有 0 个受管仓库，可编辑配置或在管理面板中添加）",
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
        None => {
            if !cli.minimized {
                let _ = win_events::signal_existing_instance_show_main();
            }
            return Ok(());
        }
    };

    let log_dir = AppConfig::default_log_dir()?;
    let (_log_guard, log_ring) = logging::init_logging(&log_dir)?;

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
    info!(
        config = %config_path.display(),
        repos = config.repos.len(),
        minimized = cli.minimized,
        "sync-tool 启动"
    );

    let state_path = if custom_config {
        config_path.with_file_name("state.toml")
    } else {
        AppConfig::default_state_path()?
    };

    let autostart_args: Vec<String> = if custom_config {
        vec![
            "--minimized".to_string(),
            "--config".to_string(),
            config_path.to_string_lossy().into_owned(),
        ]
    } else {
        vec!["--minimized".to_string()]
    };

    let allow_exit = Arc::new(AtomicBool::new(false));
    let boot_ctx = BootContext {
        config_path,
        state_path,
        log_dir,
        config,
        log_ring,
        minimized: cli.minimized,
        allow_exit: Arc::clone(&allow_exit),
    };

    let tauri_app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .args(autostart_args)
                .build(),
        )
        .setup(move |app| setup_app(app, boot_ctx))
        .invoke_handler(tauri::generate_handler![
            commands::get_repo_snapshots,
            commands::get_app_config,
            commands::get_runtime_info,
            commands::save_app_config,
            commands::reload_config_from_disk,
            commands::inspect_repo_path,
            commands::sync_all,
            commands::sync_repo,
            commands::set_repo_paused,
            commands::set_all_paused,
            commands::get_recent_logs,
            commands::open_managed_path,
            commands::get_autostart_enabled,
            commands::set_autostart_enabled,
            commands::send_test_notification,
        ])
        .build(tauri::generate_context!())
        .context("初始化 Tauri 应用上下文失败")?;

    tauri_app.run(move |_app_handle, event| {
        handle_run_event(&event, &allow_exit);
    });

    Ok(())
}

fn resolve_absolute_path(path: PathBuf) -> Result<PathBuf> {
    std::path::absolute(&path)
        .with_context(|| format!("无法解析配置文件绝对路径: {}", path.display()))
}
