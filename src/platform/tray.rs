use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, unbounded};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::domain::model::{RepoStatusKind, RepoStatusSnapshot};
use crate::domain::ports::UiWakePort;

/// User-triggered actions dispatched from the system tray context menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    SyncAll,
    SyncRepo(String),
    TogglePauseRepo(String),
    TogglePauseAll,
    ReloadConfig,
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

struct RepoMenuHandle {
    submenu: Submenu,
    pause_item: MenuItem,
    paused: bool,
}

/// Manages the native Win32 system tray icon and dynamic multi-repo menu.
/// Must live on the Win32 message-loop thread.
pub struct TrayController {
    tray_icon: TrayIcon,
    pause_item: MenuItem,
    repo_handles: HashMap<String, RepoMenuHandle>,
    action_map: Arc<Mutex<HashMap<MenuId, TrayAction>>>,
    all_paused: bool,
    current_visual: TrayVisualState,
}

impl TrayController {
    pub fn build(initial_snapshots: &[RepoStatusSnapshot]) -> Result<Self> {
        let all_paused = are_all_paused(initial_snapshots);
        let action_map = Arc::new(Mutex::new(HashMap::new()));
        let (menu, pause_item, repo_handles, actions) =
            build_menu_tree(initial_snapshots, all_paused)?;
        if let Ok(mut guard) = action_map.lock() {
            *guard = actions;
        }

        let initial_visual = aggregate_visual_state(initial_snapshots, all_paused);
        let icon = build_status_icon(initial_visual)?;
        let tray_icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_icon(icon)
            .with_tooltip(build_tooltip(initial_snapshots, all_paused))
            .build()
            .context("创建 Windows 系统托盘图标失败")?;

        Ok(Self {
            tray_icon,
            pause_item,
            repo_handles,
            action_map,
            all_paused,
            current_visual: initial_visual,
        })
    }

    pub fn spawn_action_listener(
        &self,
        ui_wake: Arc<dyn UiWakePort>,
    ) -> Result<Receiver<TrayAction>> {
        let (tx, rx) = unbounded::<TrayAction>();
        let action_map = Arc::clone(&self.action_map);
        std::thread::Builder::new()
            .name("tray-menu-events".into())
            .spawn(move || {
                let menu_rx = MenuEvent::receiver();
                while let Ok(event) = menu_rx.recv() {
                    let action = action_map
                        .lock()
                        .ok()
                        .and_then(|map| map.get(&event.id).cloned());
                    if let Some(action) = action {
                        let _ = tx.send(action);
                        ui_wake.post_refresh();
                    }
                }
            })
            .context("无法启动托盘菜单监听线程")?;
        Ok(rx)
    }

    pub fn toggle_paused_state(&mut self) -> bool {
        self.all_paused = !self.all_paused;
        let text = if self.all_paused {
            "恢复全部自动同步"
        } else {
            "暂停全部自动同步"
        };
        self.pause_item.set_text(text);
        self.all_paused
    }

    pub fn next_repo_pause_state(&self, repo_name: &str) -> bool {
        self.repo_handles
            .get(repo_name)
            .map(|h| !h.paused)
            .unwrap_or(true)
    }

    /// Rebuild the entire tray menu after hot-reloading `config.toml` (added/removed repos).
    pub fn rebuild_menu(&mut self, snapshots: &[RepoStatusSnapshot]) -> Result<()> {
        self.all_paused = are_all_paused(snapshots);
        let (menu, pause_item, repo_handles, actions) =
            build_menu_tree(snapshots, self.all_paused)?;
        if let Ok(mut guard) = self.action_map.lock() {
            *guard = actions;
        }
        self.tray_icon.set_menu(Some(Box::new(menu)));
        self.pause_item = pause_item;
        self.repo_handles = repo_handles;
        self.refresh(snapshots);
        Ok(())
    }

    pub fn refresh(&mut self, snapshots: &[RepoStatusSnapshot]) {
        for snap in snapshots {
            if let Some(handle) = self.repo_handles.get_mut(&snap.name) {
                handle.submenu.set_text(format_repo_menu_label(snap));
                handle.paused = snap.paused;
                let pause_label = if snap.paused {
                    "恢复此仓库自动同步"
                } else {
                    "暂停此仓库自动同步"
                };
                handle.pause_item.set_text(pause_label);
            }
        }

        let derived_all_paused = are_all_paused(snapshots);
        if derived_all_paused != self.all_paused {
            self.all_paused = derived_all_paused;
            let text = if self.all_paused {
                "恢复全部自动同步"
            } else {
                "暂停全部自动同步"
            };
            self.pause_item.set_text(text);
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

type BuiltMenu = (
    Menu,
    MenuItem,
    HashMap<String, RepoMenuHandle>,
    HashMap<MenuId, TrayAction>,
);

fn build_menu_tree(snapshots: &[RepoStatusSnapshot], all_paused: bool) -> Result<BuiltMenu> {
    let menu = Menu::new();
    let mut action_map = HashMap::new();
    let mut repo_handles = HashMap::new();

    let sync_all = MenuItem::new("全部立即同步", !snapshots.is_empty(), None);
    action_map.insert(sync_all.id().clone(), TrayAction::SyncAll);
    menu.append(&sync_all)?;

    let pause_text = if all_paused {
        "恢复全部自动同步"
    } else {
        "暂停全部自动同步"
    };
    let pause_item = MenuItem::new(pause_text, !snapshots.is_empty(), None);
    action_map.insert(pause_item.id().clone(), TrayAction::TogglePauseAll);
    menu.append(&pause_item)?;

    menu.append(&PredefinedMenuItem::separator())?;

    let repos_submenu = Submenu::new("受管仓库状态", true);
    if snapshots.is_empty() {
        let empty = MenuItem::new("（暂无受管仓库，请编辑配置后点重载）", false, None);
        repos_submenu.append(&empty)?;
    } else {
        for snap in snapshots {
            let repo_sub = Submenu::new(format_repo_menu_label(snap), true);
            let sync_now = MenuItem::new("立即同步此仓库", true, None);
            action_map.insert(
                sync_now.id().clone(),
                TrayAction::SyncRepo(snap.name.clone()),
            );
            repo_sub.append(&sync_now)?;

            let repo_pause_text = if snap.paused {
                "恢复此仓库自动同步"
            } else {
                "暂停此仓库自动同步"
            };
            let repo_pause = MenuItem::new(repo_pause_text, true, None);
            action_map.insert(
                repo_pause.id().clone(),
                TrayAction::TogglePauseRepo(snap.name.clone()),
            );
            repo_sub.append(&repo_pause)?;

            repos_submenu.append(&repo_sub)?;
            repo_handles.insert(
                snap.name.clone(),
                RepoMenuHandle {
                    submenu: repo_sub,
                    pause_item: repo_pause,
                    paused: snap.paused,
                },
            );
        }
    }
    menu.append(&repos_submenu)?;

    menu.append(&PredefinedMenuItem::separator())?;

    let reload_config = MenuItem::new("重载配置文件", true, None);
    action_map.insert(reload_config.id().clone(), TrayAction::ReloadConfig);
    menu.append(&reload_config)?;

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

    Ok((menu, pause_item, repo_handles, action_map))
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

fn are_all_paused(snapshots: &[RepoStatusSnapshot]) -> bool {
    !snapshots.is_empty() && snapshots.iter().all(|s| s.paused)
}

fn is_attention_status(status: RepoStatusKind) -> bool {
    matches!(
        status,
        RepoStatusKind::Conflict
            | RepoStatusKind::FuseTripped
            | RepoStatusKind::NotReady
            | RepoStatusKind::Error
    )
}

fn aggregate_visual_state(snapshots: &[RepoStatusSnapshot], all_paused: bool) -> TrayVisualState {
    if all_paused {
        return TrayVisualState::Paused;
    }
    if snapshots.iter().any(|s| is_attention_status(s.status)) {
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
    if !snapshots.is_empty() && snapshots.iter().all(|s| s.paused) {
        return TrayVisualState::Paused;
    }
    TrayVisualState::Synced
}

fn build_tooltip(snapshots: &[RepoStatusSnapshot], all_paused: bool) -> String {
    if all_paused {
        return "sync-tool: 已暂停全部自动同步".to_string();
    }
    let total = snapshots.len();
    if total == 0 {
        return "sync-tool: 暂无受管仓库".to_string();
    }
    let synced = snapshots
        .iter()
        .filter(|s| s.status == RepoStatusKind::Synced)
        .count();
    let issues = snapshots
        .iter()
        .filter(|s| is_attention_status(s.status))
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
