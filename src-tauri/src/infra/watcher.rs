use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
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
    pub fn start(
        config: &AppConfig,
        on_repo_changed: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Result<Self, InfraError> {
        let mut instance = Self {
            watchers: HashMap::new(),
            patterns: Arc::new(RwLock::new(config.safety.ignore_patterns.clone())),
            on_repo_changed,
        };
        instance.reload(config)?;
        Ok(instance)
    }

    /// Incrementally reconcile filesystem watchers against a newly loaded `AppConfig`.
    pub fn reload(&mut self, config: &AppConfig) -> Result<(), InfraError> {
        if let Ok(mut guard) = self.patterns.write() {
            *guard = config.safety.ignore_patterns.clone();
        }

        let desired: HashMap<&str, &RepoConfig> =
            config.repos.iter().map(|r| (r.name.as_str(), r)).collect();
        let keep_names: HashSet<String> = desired
            .iter()
            .filter_map(|(name, repo)| {
                let existing_path = self.watchers.get(*name).map(|(p, _)| p);
                if existing_path == Some(&repo.path) && repo.path.exists() {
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

        for repo in &config.repos {
            if self.watchers.contains_key(&repo.name) {
                continue;
            }
            if !repo.path.exists() {
                warn!(
                    repo = %repo.name,
                    path = %repo.path.display(),
                    "仓库目录暂不存在，跳过文件监听"
                );
                continue;
            }

            let watcher = self.spawn_watcher_for_repo(repo)?;
            info!(repo = %repo.name, path = %repo.path.display(), "已开启文件监听");
            self.watchers
                .insert(repo.name.clone(), (repo.path.clone(), watcher));
        }

        Ok(())
    }

    fn spawn_watcher_for_repo(&self, repo: &RepoConfig) -> Result<RecommendedWatcher, InfraError> {
        let repo_name = repo.name.clone();
        let repo_root = repo.path.clone();
        let repo_patterns = Arc::clone(&self.patterns);
        let callback = Arc::clone(&self.on_repo_changed);

        let mut watcher =
            notify::recommended_watcher(move |res: notify::Result<Event>| match res {
                Ok(event) => {
                    if matches!(event.kind, EventKind::Access(_)) {
                        return;
                    }
                    let relevant = if let Ok(patterns_guard) = repo_patterns.read() {
                        event
                            .paths
                            .iter()
                            .any(|p| !should_ignore_path(p, &repo_root, &patterns_guard))
                    } else {
                        event
                            .paths
                            .iter()
                            .any(|p| !should_ignore_path(p, &repo_root, &[]))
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
