use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use tauri::image::Image;
use tauri::menu::{Menu, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, Wry};
use tracing::error;

use crate::app::manager::RepoCommand;
use crate::domain::model::{RepoStatusKind, RepoStatusSnapshot};
use crate::platform::commands::{AppState, ManagedPathTarget};

pub const MAIN_WINDOW_LABEL: &str = "main";
const TRAY_ID: &str = "sync-tool-tray";

/// User-triggered actions dispatched from the Tauri system tray context menu.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TrayAction {
    OpenDashboard,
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
    submenu: Submenu<Wry>,
    pause_item: MenuItem<Wry>,
}

/// Manages the native Tauri v2 system tray icon and dynamic multi-repo menu.
pub struct TrayState {
    tray_icon: TrayIcon<Wry>,
    pause_item: MenuItem<Wry>,
    repo_handles: HashMap<String, RepoMenuHandle>,
    action_map: Arc<Mutex<HashMap<MenuId, TrayAction>>>,
    all_paused: bool,
    current_visual: TrayVisualState,
}

impl TrayState {
    pub fn build(app: &AppHandle, initial_snapshots: &[RepoStatusSnapshot]) -> Result<Self> {
        let all_paused = are_all_paused(initial_snapshots);
        let action_map = Arc::new(Mutex::new(HashMap::new()));
        let (menu, pause_item, repo_handles, actions) =
            build_menu_tree(app, initial_snapshots, all_paused)?;
        if let Ok(mut guard) = action_map.lock() {
            *guard = actions;
        }

        let initial_visual = aggregate_visual_state(initial_snapshots, all_paused);
        let icon = build_status_icon(initial_visual);
        let action_map_cb = Arc::clone(&action_map);

        let tray_icon = TrayIconBuilder::with_id(TRAY_ID)
            .icon(icon)
            .menu(&menu)
            .tooltip(build_tooltip(initial_snapshots, all_paused))
            .show_menu_on_left_click(false)
            .on_tray_icon_event(|tray, event| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    open_or_focus_main_window(tray.app_handle());
                }
            })
            .on_menu_event(move |app_handle, event| {
                handle_menu_event(app_handle, &action_map_cb, event.id());
            })
            .build(app)
            .context("创建 Tauri 系统托盘图标失败")?;

        Ok(Self {
            tray_icon,
            pause_item,
            repo_handles,
            action_map,
            all_paused,
            current_visual: initial_visual,
        })
    }

    pub fn set_shutting_down_tooltip(&self) {
        let _ = self
            .tray_icon
            .set_tooltip(Some("sync-tool: 正在完成后台同步收尾并退出..."));
    }

    /// Rebuild the tray menu after configuration hot-reload (added/removed/renamed repos).
    pub fn rebuild_menu(
        &mut self,
        app: &AppHandle,
        snapshots: &[RepoStatusSnapshot],
    ) -> Result<()> {
        let next_all_paused = are_all_paused(snapshots);
        let (menu, pause_item, repo_handles, actions) =
            build_menu_tree(app, snapshots, next_all_paused)?;
        self.tray_icon
            .set_menu(Some(menu))
            .context("更新托盘菜单失败")?;
        // Only swap action routing and menu handles after `set_menu` succeeds.
        if let Ok(mut guard) = self.action_map.lock() {
            *guard = actions;
        }
        self.all_paused = next_all_paused;
        self.pause_item = pause_item;
        self.repo_handles = repo_handles;
        self.refresh(snapshots);
        Ok(())
    }

    pub fn refresh(&mut self, snapshots: &[RepoStatusSnapshot]) {
        for snap in snapshots {
            if let Some(handle) = self.repo_handles.get(&snap.name) {
                let _ = handle.submenu.set_text(format_repo_menu_label(snap));
                let pause_label = if snap.paused {
                    "恢复此仓库自动同步"
                } else {
                    "暂停此仓库自动同步"
                };
                let _ = handle.pause_item.set_text(pause_label);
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
            let _ = self.pause_item.set_text(text);
        }

        let next_visual = aggregate_visual_state(snapshots, self.all_paused);
        if next_visual != self.current_visual {
            let icon = build_status_icon(next_visual);
            if self.tray_icon.set_icon(Some(icon)).is_ok() {
                self.current_visual = next_visual;
            }
        }

        let summary = build_tooltip(snapshots, self.all_paused);
        let _ = self.tray_icon.set_tooltip(Some(summary));
    }
}

/// Open the management window on demand, or unminimize & focus it if already open.
pub fn open_or_focus_main_window(app: &AppHandle) {
    if app
        .try_state::<AppState>()
        .is_some_and(|st| st.is_shutting_down())
    {
        return;
    }
    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }

    match WebviewWindowBuilder::new(app, MAIN_WINDOW_LABEL, WebviewUrl::App("index.html".into()))
        .title("sync-tool · 多仓库 Git 自动同步")
        .inner_size(1060.0, 700.0)
        .min_inner_size(860.0, 580.0)
        .center()
        .build()
    {
        Ok(window) => {
            let _ = window.set_focus();
        }
        Err(err) => {
            error!(error = %err, "按需创建主管理窗口失败");
        }
    }
}

/// Keep background daemon alive after closing/destroying the main WebviewWindow until explicit Quit.
pub fn handle_run_event(event: &RunEvent, allow_exit: &AtomicBool) {
    if let RunEvent::ExitRequested { api, .. } = event
        && !allow_exit.load(Ordering::Acquire)
    {
        api.prevent_exit();
    }
}

/// Open a local directory in Windows Explorer via `ShellExecuteW` with the `"explore"` verb
/// so non-directory executables/scripts can never be executed accidentally.
pub fn open_directory_with_shell(path: &Path) -> Result<(), String> {
    if !path.is_dir() {
        return Err(format!("路径不是有效目录：{}", path.display()));
    }
    shell_execute_with_verb(path, "explore")
}

/// Open a managed local file (e.g. `config.toml`) via Windows `ShellExecuteW` (`"open"`).
pub fn open_file_with_shell(path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Err(format!("路径不是有效文件：{}", path.display()));
    }
    shell_execute_with_verb(path, "open")
}

fn shell_execute_with_verb(path: &Path, verb_str: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::ptr;

        use windows_sys::Win32::Foundation::{S_FALSE, S_OK};
        use windows_sys::Win32::System::Com::{
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
        };
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        struct ComStaGuard {
            should_uninit: bool,
        }

        impl ComStaGuard {
            fn enter() -> Self {
                // SAFETY: Initializes COM STA on this worker thread per Microsoft's documented
                // `ShellExecuteW` contract; `CoUninitialize` is paired only on `S_OK`/`S_FALSE`.
                let hr = unsafe {
                    CoInitializeEx(
                        ptr::null(),
                        (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
                    )
                };
                Self {
                    should_uninit: hr == S_OK || hr == S_FALSE,
                }
            }
        }

        impl Drop for ComStaGuard {
            fn drop(&mut self) {
                if self.should_uninit {
                    // SAFETY: Matches the successful `CoInitializeEx` call on the same thread.
                    unsafe {
                        CoUninitialize();
                    }
                }
            }
        }

        let _com_guard = ComStaGuard::enter();
        let verb: Vec<u16> = verb_str.encode_utf16().chain(std::iter::once(0)).collect();
        let target: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        // SAFETY: `verb` and `target` are valid null-terminated UTF-16 buffers for the duration
        // of the Win32 `ShellExecuteW` call; null pointers use default parameters and working dir.
        let result = unsafe {
            ShellExecuteW(
                ptr::null_mut(),
                verb.as_ptr(),
                target.as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        let code = result as usize;
        if code <= 32 {
            return Err(format!(
                "无法打开路径 {}（Win32 错误码 {code}）",
                path.display()
            ));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (path, verb_str);
        Err("非 Windows 环境暂未实现打开本地路径".to_string())
    }
}

fn handle_menu_event(
    app: &AppHandle,
    action_map: &Arc<Mutex<HashMap<MenuId, TrayAction>>>,
    menu_id: &MenuId,
) {
    let action = action_map
        .lock()
        .ok()
        .and_then(|map| map.get(menu_id).cloned());
    let Some(action) = action else {
        return;
    };

    let Some(state) = app.try_state::<AppState>() else {
        if matches!(action, TrayAction::OpenDashboard) {
            open_or_focus_main_window(app);
        }
        return;
    };
    if state.is_shutting_down() {
        return;
    }
    if matches!(action, TrayAction::OpenDashboard) {
        open_or_focus_main_window(app);
        return;
    }

    match action {
        TrayAction::OpenDashboard => {}
        TrayAction::SyncAll => state.manager.broadcast(RepoCommand::ManualSync),
        TrayAction::SyncRepo(name) => state.manager.send_to(&name, RepoCommand::ManualSync),
        TrayAction::TogglePauseRepo(name) => {
            let currently_paused = state
                .manager
                .snapshots_ordered()
                .iter()
                .find(|s| s.name == name)
                .is_some_and(|s| s.paused);
            state.manager.set_repo_paused(&name, !currently_paused);
        }
        TrayAction::TogglePauseAll => {
            let snaps = state.manager.snapshots_ordered();
            let next_paused = !are_all_paused(&snaps);
            state.manager.broadcast(RepoCommand::SetPaused(next_paused));
        }
        TrayAction::ReloadConfig => {
            let app_clone = app.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let st = app_clone.state::<AppState>();
                if let Err(err) = st.reload_config_from_disk_blocking(&app_clone) {
                    error!(code = %err.code, message = %err.message, "托盘热重载配置失败");
                }
            });
        }
        TrayAction::OpenConfig => {
            let app_clone = app.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let st = app_clone.state::<AppState>();
                if let Err(err) = st.open_managed_path_sync(&ManagedPathTarget::ConfigFile) {
                    error!(code = %err.code, message = %err.message, "打开配置文件失败");
                }
            });
        }
        TrayAction::OpenLogs => {
            let app_clone = app.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let st = app_clone.state::<AppState>();
                if let Err(err) = st.open_managed_path_sync(&ManagedPathTarget::LogDir) {
                    error!(code = %err.code, message = %err.message, "打开日志目录失败");
                }
            });
        }
        TrayAction::Quit => state.initiate_graceful_shutdown(app.clone()),
    }
}

type BuiltMenu = (
    Menu<Wry>,
    MenuItem<Wry>,
    HashMap<String, RepoMenuHandle>,
    HashMap<MenuId, TrayAction>,
);

fn build_menu_tree(
    app: &AppHandle,
    snapshots: &[RepoStatusSnapshot],
    all_paused: bool,
) -> Result<BuiltMenu> {
    let menu = Menu::new(app).context("创建托盘根菜单失败")?;
    let mut action_map = HashMap::new();
    let mut repo_handles = HashMap::new();

    let open_dashboard = MenuItem::new(app, "打开管理面板", true, None::<&str>)?;
    action_map.insert(open_dashboard.id().clone(), TrayAction::OpenDashboard);
    menu.append(&open_dashboard)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;

    let sync_all = MenuItem::new(app, "全部立即同步", !snapshots.is_empty(), None::<&str>)?;
    action_map.insert(sync_all.id().clone(), TrayAction::SyncAll);
    menu.append(&sync_all)?;

    let pause_text = if all_paused {
        "恢复全部自动同步"
    } else {
        "暂停全部自动同步"
    };
    let pause_item = MenuItem::new(app, pause_text, !snapshots.is_empty(), None::<&str>)?;
    action_map.insert(pause_item.id().clone(), TrayAction::TogglePauseAll);
    menu.append(&pause_item)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;

    let repos_submenu = build_repos_submenu(app, snapshots, &mut action_map, &mut repo_handles)?;
    menu.append(&repos_submenu)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;

    let reload_config = MenuItem::new(app, "重载配置文件", true, None::<&str>)?;
    action_map.insert(reload_config.id().clone(), TrayAction::ReloadConfig);
    menu.append(&reload_config)?;

    let open_config = MenuItem::new(app, "打开配置文件", true, None::<&str>)?;
    action_map.insert(open_config.id().clone(), TrayAction::OpenConfig);
    menu.append(&open_config)?;

    let open_logs = MenuItem::new(app, "打开日志目录", true, None::<&str>)?;
    action_map.insert(open_logs.id().clone(), TrayAction::OpenLogs);
    menu.append(&open_logs)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;

    let quit = MenuItem::new(app, "退出 sync-tool", true, None::<&str>)?;
    action_map.insert(quit.id().clone(), TrayAction::Quit);
    menu.append(&quit)?;

    Ok((menu, pause_item, repo_handles, action_map))
}

fn build_repos_submenu(
    app: &AppHandle,
    snapshots: &[RepoStatusSnapshot],
    action_map: &mut HashMap<MenuId, TrayAction>,
    repo_handles: &mut HashMap<String, RepoMenuHandle>,
) -> Result<Submenu<Wry>> {
    let repos_submenu = Submenu::new(app, "受管仓库状态", true)?;
    if snapshots.is_empty() {
        let empty = MenuItem::new(
            app,
            "（暂无受管仓库，点击“打开管理面板”添加）",
            false,
            None::<&str>,
        )?;
        repos_submenu.append(&empty)?;
        return Ok(repos_submenu);
    }

    for snap in snapshots {
        let repo_sub = Submenu::new(app, format_repo_menu_label(snap), true)?;
        let sync_now = MenuItem::new(app, "立即同步此仓库", true, None::<&str>)?;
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
        let repo_pause = MenuItem::new(app, repo_pause_text, true, None::<&str>)?;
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
            },
        );
    }
    Ok(repos_submenu)
}

fn sanitize_tray_menu_text(input: &str, max_chars: usize) -> String {
    let collapsed = input.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let mut truncated: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        truncated.push('…');
    }
    truncated.replace('&', "&&")
}

fn format_repo_menu_label(snap: &RepoStatusSnapshot) -> String {
    let name = sanitize_tray_menu_text(&snap.name, 32);
    let detail = sanitize_tray_menu_text(&snap.detail, 60);
    format!(
        "[{}] {} · {} ({})",
        snap.status.label(),
        name,
        snap.strategy_label,
        detail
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
    TrayVisualState::Synced
}

fn build_tooltip(snapshots: &[RepoStatusSnapshot], all_paused: bool) -> String {
    if all_paused {
        return "sync-tool: 已暂停全部自动同步".to_string();
    }
    let total = snapshots.len();
    if total == 0 {
        return "sync-tool: 暂无受管仓库（左键点击打开管理面板）".to_string();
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

/// Generate a crisp 32x32 HiDPI anti-aliased RGBA status ring icon in memory.
fn build_status_icon(state: TrayVisualState) -> Image<'static> {
    let (r, g, b) = match state {
        TrayVisualState::Synced => (16u8, 185u8, 129u8),
        TrayVisualState::Dirty => (245u8, 158u8, 11u8),
        TrayVisualState::Syncing => (37u8, 99u8, 235u8),
        TrayVisualState::Error => (239u8, 68u8, 68u8),
        TrayVisualState::Paused => (148u8, 163u8, 184u8),
    };

    const SIZE: u32 = 32;
    let center = (SIZE as f32 - 1.0) / 2.0;
    let outer_radius = 12.6f32;
    let inner_dot_radius = 3.8f32;
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);

    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let alpha = if dist <= outer_radius - 1.0 {
                255u8
            } else if dist <= outer_radius + 0.8 {
                let t = 1.0 - (dist - (outer_radius - 1.0)) / 1.8;
                (t.clamp(0.0, 1.0) * 255.0) as u8
            } else {
                0u8
            };

            let inner_t = ((inner_dot_radius + 0.6 - dist) / 1.2).clamp(0.0, 1.0);
            let pr = (f32::from(r) * (1.0 - inner_t) + 255.0 * inner_t) as u8;
            let pg = (f32::from(g) * (1.0 - inner_t) + 255.0 * inner_t) as u8;
            let pb = (f32::from(b) * (1.0 - inner_t) + 255.0 * inner_t) as u8;
            rgba.extend_from_slice(&[pr, pg, pb, alpha]);
        }
    }

    Image::new_owned(rgba, SIZE, SIZE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::model::CommitStrategy;

    fn sample_snap(
        name: &str,
        status: RepoStatusKind,
        paused: bool,
        detail: &str,
    ) -> RepoStatusSnapshot {
        RepoStatusSnapshot {
            name: name.into(),
            path: r"D:\Notes".into(),
            remote: "origin".into(),
            branch: "main".into(),
            strategy: CommitStrategy::Session,
            strategy_label: "停笔打包".into(),
            status,
            paused,
            detail: detail.into(),
            last_sync_at: None,
        }
    }

    #[test]
    fn tray_menu_label_escapes_ampersands_flattens_newlines_and_truncates() {
        let long_detail = format!("第一行 & 第二行\r\n\t{}", "超长错误详情".repeat(20));
        let snap = sample_snap("R&D 笔记", RepoStatusKind::Error, false, &long_detail);
        let label = format_repo_menu_label(&snap);

        assert!(label.contains("R&&D 笔记"));
        assert!(!label.contains('\n'));
        assert!(!label.contains('\r'));
        assert!(!label.contains('\t'));
        assert!(label.contains("&&"));
        assert!(label.contains('…'));
    }

    #[test]
    fn tray_visual_state_and_tooltip_prioritize_attention_and_pause() {
        assert_eq!(aggregate_visual_state(&[], false), TrayVisualState::Synced);
        assert!(build_tooltip(&[], false).contains("暂无受管仓库"));

        let paused = vec![sample_snap("a", RepoStatusKind::Paused, true, "暂停")];
        assert!(are_all_paused(&paused));
        assert_eq!(
            aggregate_visual_state(&paused, true),
            TrayVisualState::Paused
        );
        assert!(build_tooltip(&paused, true).contains("已暂停"));

        let mixed = vec![
            sample_snap("ok", RepoStatusKind::Synced, false, "已是最新"),
            sample_snap("bad", RepoStatusKind::Conflict, false, "冲突"),
        ];
        assert_eq!(
            aggregate_visual_state(&mixed, false),
            TrayVisualState::Error
        );
        assert_eq!(
            build_tooltip(&mixed, false),
            "sync-tool: 1/2 个仓库需要关注"
        );
    }
}
