use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tracing::{debug, info, warn};

use crate::app::config::{AppConfig, RepoConfig};
use crate::domain::error::InfraError;
use crate::domain::safety::should_ignore_path;

/// Keeps native filesystem watchers alive for all configured repositories
/// and supports incremental hot-reload without restarting unchanged watchers.
pub struct RepoWatchers {
    watchers: HashMap<String, (PathBuf, RecommendedWatcher)>,
    patterns: Arc<RwLock<Vec<String>>>,
    on_repo_changed: Arc<dyn Fn(&str) + Send + Sync>,
}

impl RepoWatchers {
    pub fn new(on_repo_changed: Arc<dyn Fn(&str) + Send + Sync>) -> Self {
        Self {
            watchers: HashMap::new(),
            patterns: Arc::new(RwLock::new(Vec::new())),
            on_repo_changed,
        }
    }

    pub fn start(
        config: &AppConfig,
        on_repo_changed: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Result<Self, InfraError> {
        let mut instance = Self::new(on_repo_changed);
        instance.reload(config)?;
        Ok(instance)
    }

    /// Incrementally reconcile filesystem watchers against a newly loaded `AppConfig`.
    /// Continues installing watchers for all healthy repositories even if one directory fails.
    pub fn reload(&mut self, config: &AppConfig) -> Result<(), InfraError> {
        if let Ok(mut guard) = self.patterns.write() {
            *guard = config.safety.ignore_patterns.clone();
        }

        let desired: HashMap<&str, &RepoConfig> =
            config.repos.iter().map(|r| (r.name.as_str(), r)).collect();
        let keep_names: HashSet<String> = desired
            .iter()
            .filter_map(|(name, repo)| {
                let (existing_path, watcher) = self.watchers.get(*name)?;
                let still_alive = watcher.watched_paths().is_ok_and(|paths| !paths.is_empty());
                if existing_path == &repo.path && repo.path.is_dir() && still_alive {
                    Some((*name).to_string())
                } else {
                    None
                }
            })
            .collect();

        self.watchers.retain(|name, _| {
            let keep = keep_names.contains(name);
            if !keep {
                info!(repo = %name, "已卸载旧的文件监听器");
            }
            keep
        });

        let mut errors: Vec<String> = Vec::new();
        for repo in &config.repos {
            if self.watchers.contains_key(&repo.name) {
                continue;
            }
            if !repo.path.is_dir() {
                warn!(
                    repo = %repo.name,
                    path = %repo.path.display(),
                    "仓库目录暂不存在或不是有效文件夹，跳过文件监听"
                );
                continue;
            }

            match self.spawn_watcher_for_repo(repo) {
                Ok(watcher) => {
                    info!(repo = %repo.name, path = %repo.path.display(), "已开启文件监听");
                    self.watchers
                        .insert(repo.name.clone(), (repo.path.clone(), watcher));
                }
                Err(err) => {
                    warn!(
                        repo = %repo.name,
                        path = %repo.path.display(),
                        error = %err,
                        "开启仓库文件监听失败，已跳过此仓以保障其余仓库正常监听"
                    );
                    errors.push(format!("{}: {err}", repo.name));
                }
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(InfraError::WatcherInit {
                repo: format!("{} 个仓库", errors.len()),
                message: errors.join("; "),
            })
        }
    }

    fn spawn_watcher_for_repo(&self, repo: &RepoConfig) -> Result<RecommendedWatcher, InfraError> {
        let repo_name = repo.name.clone();
        let repo_root = repo.path.clone();
        let repo_patterns = Arc::clone(&self.patterns);
        let callback = Arc::clone(&self.on_repo_changed);

        let mut watcher =
            notify::recommended_watcher(move |res: notify::Result<Event>| match res {
                Ok(event) => {
                    if event.need_rescan() {
                        warn!(
                            repo = %repo_name,
                            "文件系统监听缓冲区溢出（Rescan），已触发全量脏状态提醒"
                        );
                        callback(&repo_name);
                        return;
                    }
                    let relevant = if let Ok(patterns_guard) = repo_patterns.read() {
                        is_event_relevant(&event, &repo_root, &patterns_guard)
                    } else {
                        is_event_relevant(&event, &repo_root, &[])
                    };
                    if relevant {
                        debug!(repo = %repo_name, kind = ?event.kind, "检测到有效文件变更");
                        callback(&repo_name);
                    }
                }
                Err(e) => {
                    warn!(repo = %repo_name, error = %e, "文件监听事件错误");
                }
            })
            .map_err(|e| InfraError::WatcherInit {
                repo: repo.name.clone(),
                message: e.to_string(),
            })?;

        watcher
            .watch(&repo.path, RecursiveMode::Recursive)
            .map_err(|e| InfraError::WatcherWatch {
                repo: repo.name.clone(),
                path: repo.path.display().to_string(),
                message: e.to_string(),
            })?;

        Ok(watcher)
    }
}

fn is_event_relevant(event: &Event, repo_root: &Path, patterns: &[String]) -> bool {
    if event.need_rescan() {
        return true;
    }
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }
    event
        .paths
        .iter()
        .any(|p| !should_ignore_path(p, repo_root, patterns))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::app::config::{GeneralConfig, SafetyConfig};
    use crate::domain::model::{CommitStrategy, ConflictStrategy};

    static WATCHER_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn reload_skips_missing_or_file_paths_and_watches_healthy_directories() {
        let seq = WATCHER_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!("sync-tool-watch-test-{nanos}-{seq}"));
        let _guard = TempDirGuard(root.clone());

        let healthy = root.join("healthy-repo");
        let not_a_dir = root.join("actually-a-file.txt");
        let missing = root.join("missing-repo");
        fs::create_dir_all(&healthy).expect("create healthy dir");
        fs::write(&not_a_dir, "plain file").expect("create plain file");

        let make_repo = |name: &str, path: PathBuf| RepoConfig {
            name: name.into(),
            path,
            remote: "origin".into(),
            branch: "main".into(),
            strategy: CommitStrategy::Session,
            idle_commit_minutes: 25,
            max_session_minutes: 120,
            schedule_times: Vec::new(),
            remind_dirty_minutes: 60,
            conflict_strategy: ConflictStrategy::BackupBranch,
            commit_message_template: None,
        };

        let cfg = AppConfig {
            general: GeneralConfig::default(),
            safety: SafetyConfig::default(),
            repos: vec![
                make_repo("missing", missing),
                make_repo("file-entry", not_a_dir),
                make_repo("healthy", healthy),
            ],
        };

        let mut watchers = RepoWatchers::new(Arc::new(|_| {}));
        watchers
            .reload(&cfg)
            .expect("missing/file entries are safely skipped while healthy dir succeeds");
        assert!(watchers.watchers.contains_key("healthy"));
        assert!(!watchers.watchers.contains_key("missing"));
        assert!(!watchers.watchers.contains_key("file-entry"));
    }

    #[test]
    fn treats_rescan_flag_with_empty_paths_as_relevant_and_filters_ignored_paths() {
        let root = PathBuf::from(r"C:\Notes");
        let patterns = vec![".git".into(), "*.tmp".into()];

        let mut rescan_evt = Event::new(EventKind::Any);
        rescan_evt.attrs.set_flag(notify::event::Flag::Rescan);
        assert!(is_event_relevant(&rescan_evt, &root, &patterns));

        let ignored_evt = Event::new(EventKind::Modify(notify::event::ModifyKind::Any))
            .add_path(root.join(".git").join("index.lock"));
        assert!(!is_event_relevant(&ignored_evt, &root, &patterns));

        let valid_evt = Event::new(EventKind::Modify(notify::event::ModifyKind::Any))
            .add_path(root.join("notes.md"));
        assert!(is_event_relevant(&valid_evt, &root, &patterns));
    }

    #[test]
    fn live_watcher_triggers_callback_on_real_file_write_and_recovers_after_reload() {
        use std::sync::atomic::AtomicUsize;
        use std::time::{Duration, Instant};

        let seq = WATCHER_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!("sync-tool-watch-live-{nanos}-{seq}"));
        let _guard = TempDirGuard(root.clone());
        let repo_dir = root.join("vault");
        fs::create_dir_all(repo_dir.join(".git")).expect("create vault");

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_cb = Arc::clone(&hits);
        let cfg = AppConfig {
            general: GeneralConfig::default(),
            safety: SafetyConfig::default(),
            repos: vec![RepoConfig {
                name: "vault".into(),
                path: repo_dir.clone(),
                remote: "origin".into(),
                branch: "main".into(),
                strategy: CommitStrategy::Session,
                idle_commit_minutes: 25,
                max_session_minutes: 120,
                schedule_times: Vec::new(),
                remind_dirty_minutes: 60,
                conflict_strategy: ConflictStrategy::BackupBranch,
                commit_message_template: None,
            }],
        };

        let mut watchers = RepoWatchers::start(
            &cfg,
            Arc::new(move |name| {
                if name == "vault" {
                    hits_cb.fetch_add(1, Ordering::AcqRel);
                }
            }),
        )
        .expect("start watcher");

        // Writing ignored temp file should not trigger.
        fs::write(repo_dir.join("scratch.tmp"), "temp").expect("write tmp");
        fs::write(repo_dir.join(".git").join("index.lock"), "lock").expect("write git lock");
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(hits.load(Ordering::Acquire), 0);

        // Writing tracked markdown file triggers callback.
        fs::write(repo_dir.join("chapter.md"), "# Hello").expect("write md");
        let deadline = Instant::now() + Duration::from_secs(3);
        while hits.load(Ordering::Acquire) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            hits.load(Ordering::Acquire) >= 1,
            "expected watcher callback on real markdown write"
        );

        // Reloading after dropping the watcher config cleanly removes it.
        let empty = AppConfig {
            repos: Vec::new(),
            ..cfg
        };
        watchers.reload(&empty).expect("reload empty");
        assert!(watchers.watchers.is_empty());
    }
}
