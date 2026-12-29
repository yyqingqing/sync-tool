use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use tray_icon::menu::{Menu, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::domain::model::{RepoStatusKind, RepoStatusSnapshot};

/// User-triggered actions dispatched from the system tray context menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    SyncAll,
    SyncRepo(String),
    TogglePauseAll,
    OpenConfig,
    OpenLogs,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayVisualState {
    Synced,
    Dirty,
    Syncing,
    Error,
    Paused,
}

/// Manages the native Win32 system tray icon and dynamic multi-repo menu.
/// Must live on the Win32 message-loop thread.
pub struct TrayController {
    tray_icon: TrayIcon,
    pause_item: MenuItem,
    repo_items: HashMap<String, MenuItem>,
    action_map: HashMap<MenuId, TrayAction>,
    all_paused: bool,
    current_visual: TrayVisualState,
}

impl TrayController {
    pub fn build(initial_snapshots: &[RepoStatusSnapshot]) -> Result<Self> {
        let menu = Menu::new();
        let mut action_map = HashMap::new();
        let mut repo_items = HashMap::new();

        let sync_all = MenuItem::new("全部立即同步", true, None);
        action_map.insert(sync_all.id().clone(), TrayAction::SyncAll);
        menu.append(&sync_all)?;

        let pause_item = MenuItem::new("暂停自动同步", true, None);
        action_map.insert(pause_item.id().clone(), TrayAction::TogglePauseAll);
        menu.append(&pause_item)?;

        menu.append(&PredefinedMenuItem::separator())?;

        let repos_submenu = Submenu::new("受管仓库状态（点击单仓同步）", true);
        for snap in initial_snapshots {
            let label = format_repo_menu_label(snap);
            let item = MenuItem::new(label, true, None);
            action_map.insert(item.id().clone(), TrayAction::SyncRepo(snap.name.clone()));
            repos_submenu.append(&item)?;
            repo_items.insert(snap.name.clone(), item);
        }
        menu.append(&repos_submenu)?;

        menu.append(&PredefinedMenuItem::separator())?;

        let open_config = MenuItem::new("打开配置文件", true, None);
        action_map.insert(open_config.id().clone(), TrayAction::OpenConfig);
        menu.append(&open_config)?;

        let open_logs = MenuItem::new("打开日志目录", true, None);
        action_map.insert(open_logs.id().clone(), TrayAction::OpenLogs);
        menu.append(&open_logs)?;

        menu.append(&PredefinedMenuItem::separator())?;

        let quit = MenuItem::new("退出 sync-tool", true, None);
        action_map.insert(quit.id().clone(), TrayAction::Quit);
        menu.append(&quit)?;

        let icon = build_status_icon(TrayVisualState::Synced)?;
        let tray_icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_icon(icon)
            .with_tooltip("sync-tool: Git 多仓库自动同步")
            .build()
            .context("创建 Windows 系统托盘图标失败")?;

        Ok(Self {
            tray_icon,
            pause_item,
            repo_items,
            action_map,
            all_paused: false,
            current_visual: TrayVisualState::Synced,
        })
    }

    pub fn action_map_clone(&self) -> HashMap<MenuId, TrayAction> {
        self.action_map.clone()
    }

    pub fn toggle_paused_state(&mut self) -> bool {
        self.all_paused = !self.all_paused;
        let text = if self.all_paused {
            "恢复自动同步"
        } else {
            "暂停自动同步"
        };
        self.pause_item.set_text(text);
        self.all_paused
    }

    pub fn refresh(&mut self, snapshots: &[RepoStatusSnapshot]) {
        for snap in snapshots {
            if let Some(item) = self.repo_items.get(&snap.name) {
                item.set_text(format_repo_menu_label(snap));
            }
        }

        let next_visual = aggregate_visual_state(snapshots, self.all_paused);
        if next_visual != self.current_visual
            && let Ok(icon) = build_status_icon(next_visual)
        {
            let _ = self.tray_icon.set_icon(Some(icon));
            self.current_visual = next_visual;
        }

        let summary = build_tooltip(snapshots, self.all_paused);
        let _ = self.tray_icon.set_tooltip(Some(summary));
    }
}

/// Open a file or directory using the OS default shell association without flashing a console.
pub fn open_with_shell(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if let Err(e) = Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(path)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
        {
            tracing::error!(path = %path.display(), error = %e, "打开路径失败");
        }
    }
    #[cfg(not(windows))]
    {
        tracing::warn!(path = %path.display(), "非 Windows 环境暂未实现打开路径");
    }
}

fn format_repo_menu_label(snap: &RepoStatusSnapshot) -> String {
    format!(
        "[{}] {} · {} ({})",
        snap.status.label(),
        snap.name,
        snap.strategy_label,
        snap.detail
    )
}

fn aggregate_visual_state(snapshots: &[RepoStatusSnapshot], all_paused: bool) -> TrayVisualState {
    if all_paused {
        return TrayVisualState::Paused;
    }
    if snapshots.iter().any(|s| {
        matches!(
            s.status,
            RepoStatusKind::Conflict | RepoStatusKind::FuseTripped | RepoStatusKind::Error
        )
    }) {
        return TrayVisualState::Error;
    }
    if snapshots
        .iter()
        .any(|s| matches!(s.status, RepoStatusKind::Syncing))
    {
        return TrayVisualState::Syncing;
    }
    if snapshots.iter().any(|s| {
        matches!(
            s.status,
            RepoStatusKind::Dirty | RepoStatusKind::OfflinePending
        )
    }) {
        return TrayVisualState::Dirty;
    }
    TrayVisualState::Synced
}

fn build_tooltip(snapshots: &[RepoStatusSnapshot], all_paused: bool) -> String {
    if all_paused {
        return "sync-tool: 已暂停自动同步".to_string();
    }
    let total = snapshots.len();
    let synced = snapshots
        .iter()
        .filter(|s| s.status == RepoStatusKind::Synced)
        .count();
    let issues = snapshots
        .iter()
        .filter(|s| {
            matches!(
                s.status,
                RepoStatusKind::Conflict | RepoStatusKind::FuseTripped | RepoStatusKind::Error
            )
        })
        .count();

    if issues > 0 {
        format!("sync-tool: {issues}/{total} 个仓库需要关注")
    } else {
        format!("sync-tool: {synced}/{total} 个仓库已同步")
    }
}

/// Generate a crisp 16x16 anti-aliased RGBA circle icon in memory (zero external asset files).
fn build_status_icon(state: TrayVisualState) -> Result<Icon> {
    let (r, g, b) = match state {
        TrayVisualState::Synced => (34u8, 197u8, 94u8),
        TrayVisualState::Dirty => (245u8, 158u8, 11u8),
        TrayVisualState::Syncing => (59u8, 130u8, 246u8),
        TrayVisualState::Error => (239u8, 68u8, 68u8),
        TrayVisualState::Paused => (156u8, 163u8, 175u8),
    };

    const SIZE: u32 = 16;
    let center = (SIZE as f32 - 1.0) / 2.0;
    let radius = 6.2f32;
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);

    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let alpha = if dist <= radius - 0.8 {
                255u8
            } else if dist <= radius + 0.6 {
                let t = 1.0 - (dist - (radius - 0.8)) / 1.4;
                (t.clamp(0.0, 1.0) * 255.0) as u8
            } else {
                0u8
            };
            rgba.extend_from_slice(&[r, g, b, alpha]);
        }
    }

    Icon::from_rgba(rgba, SIZE, SIZE).context("生成托盘状态图标失败")
}
