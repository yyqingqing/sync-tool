use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::domain::error::StateStoreError;
use crate::domain::model::AppStateLedger;
use crate::domain::ports::StateStorePort;

static STATE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Atomic TOML persistence adapter for the external cross-restart state ledger (`state.toml`).
#[derive(Debug, Clone)]
pub struct TomlStateStore {
    path: PathBuf,
}

impl TomlStateStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl StateStorePort for TomlStateStore {
    fn load(&self) -> Result<AppStateLedger, StateStoreError> {
        if !self.path.exists() {
            return Ok(AppStateLedger::default());
        }
        let content =
            fs::read_to_string(&self.path).map_err(|source| StateStoreError::ReadFailed {
                path: self.path.display().to_string(),
                source,
            })?;
        toml::from_str(&content).map_err(|e| StateStoreError::ParseFailed {
            path: self.path.display().to_string(),
            message: e.to_string(),
        })
    }

    fn save(&self, ledger: &AppStateLedger) -> Result<(), StateStoreError> {
        let rendered = toml::to_string_pretty(ledger)
            .map_err(|e| StateStoreError::SerializeFailed(e.to_string()))?;

        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| StateStoreError::WriteFailed {
                path: parent.display().to_string(),
                source,
            })?;
        }

        let seq = STATE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(
            ".{}.tmp.{}.{seq}",
            self.path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("state.toml"),
            std::process::id()
        );
        let tmp_path = self.path.with_file_name(tmp_name);
        fs::write(&tmp_path, rendered).map_err(|source| StateStoreError::WriteFailed {
            path: tmp_path.display().to_string(),
            source,
        })?;
        if let Err(source) = fs::rename(&tmp_path, &self.path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(StateStoreError::WriteFailed {
                path: self.path.display().to_string(),
                source,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::model::RepoPersistedState;

    #[test]
    fn loads_empty_when_missing_and_roundtrips_atomically() {
        let dir = std::env::temp_dir().join(format!("sync-tool-state-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = TomlStateStore::new(dir.join("state.toml"));

        let empty = store.load().expect("missing file yields empty ledger");
        assert!(empty.repos.is_empty());

        let mut ledger = AppStateLedger::default();
        ledger.repos.insert(
            "notes".into(),
            RepoPersistedState {
                last_auto_commit_at: Some("2026-12-29 20:30:00".into()),
                last_scheduled_slot: Some("2026-12-29 18:00".into()),
                paused: true,
                pause_reason: Some("安全熔断暂停".into()),
            },
        );
        store.save(&ledger).expect("save succeeds");

        let reloaded = store.load().expect("reload succeeds");
        assert_eq!(reloaded, ledger);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reports_parse_error_on_corrupted_state_file() {
        let dir =
            std::env::temp_dir().join(format!("sync-tool-state-corrupt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("state.toml");
        fs::write(&path, "[[[not valid toml").expect("write broken file");

        let store = TomlStateStore::new(&path);
        assert!(matches!(
            store.load(),
            Err(StateStoreError::ParseFailed { .. })
        ));

        let _ = fs::remove_dir_all(&dir);
    }
}
