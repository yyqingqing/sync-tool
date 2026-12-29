use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tracing::{debug, info, warn};

use crate::app::config::AppConfig;
use crate::domain::safety::should_ignore_path;

/// Keeps native filesystem watchers alive for all configured repositories.
pub struct RepoWatchers {
    _watchers: Vec<RecommendedWatcher>,
}

impl RepoWatchers {
    pub fn start(
        config: &AppConfig,
        on_repo_changed: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Result<Self> {
        let mut watchers = Vec::with_capacity(config.repos.len());
        let patterns = Arc::new(config.safety.ignore_patterns.clone());

        for repo in &config.repos {
            if !repo.path.exists() {
                warn!(repo = %repo.name, path = %repo.path.display(), "仓库目录暂不存在，跳过文件监听");
                continue;
            }

            let repo_name = repo.name.clone();
            let repo_root: PathBuf = repo.path.clone();
            let repo_patterns = Arc::clone(&patterns);
            let callback = Arc::clone(&on_repo_changed);

            let mut watcher =
                notify::recommended_watcher(move |res: notify::Result<Event>| match res {
                    Ok(event) => {
                        if matches!(event.kind, EventKind::Access(_)) {
                            return;
                        }
                        let relevant = event
                            .paths
                            .iter()
                            .any(|p| !should_ignore_path(p, &repo_root, &repo_patterns));
                        if relevant {
                            debug!(repo = %repo_name, kind = ?event.kind, "检测到有效文件变更");
                            callback(&repo_name);
                        }
                    }
                    Err(e) => {
                        warn!(repo = %repo_name, error = %e, "文件监听事件错误");
                    }
                })
                .with_context(|| format!("无法为仓库 {} 创建文件监听器", repo.name))?;

            watcher
                .watch(&repo.path, RecursiveMode::Recursive)
                .with_context(|| {
                    format!("无法监听仓库 {} 的目录: {}", repo.name, repo.path.display())
                })?;

            info!(repo = %repo.name, path = %repo.path.display(), "已开启文件监听");
            watchers.push(watcher);
        }

        Ok(Self {
            _watchers: watchers,
        })
    }
}
