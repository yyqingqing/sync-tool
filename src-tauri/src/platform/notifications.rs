use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use tauri::AppHandle;
use tauri_plugin_notification::NotificationExt;
use tracing::warn;

use crate::app::config::GeneralConfig;
use crate::domain::model::{AlertKind, UserAlert};
use crate::domain::ports::NotificationPort;

/// Pure per-repository alert deduplicator preventing repeated notifications across background polls.
#[derive(Debug, Default)]
pub struct AlertDeduplicator {
    last_alerted: HashMap<String, AlertKind>,
}

impl AlertDeduplicator {
    pub fn should_emit(&mut self, repo: &str, kind: AlertKind) -> bool {
        // `RemindDirty` is already rate-limited by `StrategyTracker::remind_dirty_minutes`,
        // so periodic and lock-screen assist reminders must not be permanently suppressed
        // or overwrite poll-driven error deduplication state.
        if kind == AlertKind::RemindDirty {
            return true;
        }
        if self.last_alerted.get(repo).copied() == Some(kind) {
            return false;
        }
        self.last_alerted.insert(repo.to_string(), kind);
        true
    }

    /// Roll back a recorded alert if OS delivery fails so a transient startup error
    /// does not permanently suppress future delivery of the same alert.
    pub fn rollback_if_matches(&mut self, repo: &str, kind: AlertKind) {
        if self.last_alerted.get(repo).copied() == Some(kind) {
            self.last_alerted.remove(repo);
        }
    }

    pub fn clear(&mut self, repo: &str) {
        self.last_alerted.remove(repo);
    }
}

/// Tauri v2 native OS notification adapter implementing `NotificationPort`.
pub struct TauriNotifier {
    app_handle: AppHandle,
    general_flags: Arc<RwLock<GeneralConfig>>,
    dedup: Mutex<AlertDeduplicator>,
}

impl TauriNotifier {
    pub fn new(app_handle: AppHandle, general_flags: Arc<RwLock<GeneralConfig>>) -> Self {
        Self {
            app_handle,
            general_flags,
            dedup: Mutex::new(AlertDeduplicator::default()),
        }
    }

    pub fn send_test(&self) -> Result<(), String> {
        self.app_handle
            .notification()
            .builder()
            .title("sync-tool · 系统通知测试")
            .body("通知通道正常。后续仅在冲突、安全熔断、未就绪、异常或 assist 未提交提醒时弹出。")
            .show()
            .map_err(|err| format!("发送系统通知失败: {err}"))
    }
}

impl NotificationPort for TauriNotifier {
    fn notify(&self, alert: &UserAlert) {
        let enabled = self
            .general_flags
            .read()
            .map(|g| g.notifications_enabled)
            .unwrap_or(true);
        if !enabled {
            return;
        }

        let should_send = self
            .dedup
            .lock()
            .map(|mut dedup| dedup.should_emit(&alert.repo, alert.kind))
            .unwrap_or(false);
        if !should_send {
            return;
        }

        if let Err(err) = self
            .app_handle
            .notification()
            .builder()
            .title(&alert.title)
            .body(&alert.body)
            .show()
        {
            if let Ok(mut dedup) = self.dedup.lock() {
                dedup.rollback_if_matches(&alert.repo, alert.kind);
            }
            warn!(repo = %alert.repo, kind = ?alert.kind, error = %err, "发送 Windows 系统通知失败");
        }
    }

    fn clear_repo_alert(&self, repo: &str) {
        if let Ok(mut dedup) = self.dedup.lock() {
            dedup.clear(repo);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduplicator_suppresses_repeated_same_alert_and_resets_on_clear() {
        let mut dedup = AlertDeduplicator::default();
        assert!(dedup.should_emit("notes", AlertKind::NotReady));
        assert!(!dedup.should_emit("notes", AlertKind::NotReady));
        assert!(dedup.should_emit("notes", AlertKind::Conflict));
        assert!(!dedup.should_emit("notes", AlertKind::Conflict));

        assert!(dedup.should_emit("docs", AlertKind::NotReady));

        dedup.clear("notes");
        assert!(dedup.should_emit("notes", AlertKind::Conflict));
    }

    #[test]
    fn deduplicator_allows_periodic_remind_dirty_and_supports_failure_rollback() {
        let mut dedup = AlertDeduplicator::default();
        assert!(dedup.should_emit("code", AlertKind::RemindDirty));
        assert!(dedup.should_emit("code", AlertKind::RemindDirty));

        assert!(dedup.should_emit("code", AlertKind::NotReady));
        assert!(!dedup.should_emit("code", AlertKind::NotReady));
        // RemindDirty must not clobber poll-driven alert deduplication.
        assert!(dedup.should_emit("code", AlertKind::RemindDirty));
        assert!(!dedup.should_emit("code", AlertKind::NotReady));

        // Delivery failure rollback allows retrying the exact same alert kind.
        dedup.rollback_if_matches("code", AlertKind::Conflict);
        assert!(!dedup.should_emit("code", AlertKind::NotReady));
        dedup.rollback_if_matches("code", AlertKind::NotReady);
        assert!(dedup.should_emit("code", AlertKind::NotReady));
    }
}
