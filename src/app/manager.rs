use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crossbeam_channel::{Receiver, Sender, unbounded};
use tracing::{info, warn};

use crate::app::config::{AppConfig, RepoConfig};
use crate::app::sync_service::execute_linear_sync;
use crate::domain::model::{RepoStatusKind, RepoStatusSnapshot};
use crate::domain::ports::{GitPort, UiWakePort};
use crate::domain::safety::SafetyRules;
use crate::domain::strategy::{ClockSnapshot, StrategyAction, StrategyTracker};

/// Commands dispatched to a single repository's serial worker thread.
#[derive(Debug, Clone)]
pub enum RepoCommand {
    FileChanged,
    StrategyTick(ClockSnapshot),
    BackgroundPoll,
    SessionFlush,
    ManualSync,
    SetPaused(bool),
    Shutdown,
}

/// Coordinates independent serial worker threads for every configured repository.
pub struct RepoManager {
    repo_order: Vec<String>,
    workers: HashMap<String, Sender<RepoCommand>>,
    snapshots: Arc<Mutex<HashMap<String, RepoStatusSnapshot>>>,
}

impl RepoManager {
    pub fn start<F>(config: &AppConfig, git_factory: F, ui_wake: Arc<dyn UiWakePort>) -> Self
    where
        F: Fn(&RepoConfig) -> Box<dyn GitPort>,
    {
        let machine_name = config.effective_machine_name();
        let safety_rules = config.safety.to_rules();

        let snapshots = Arc::new(Mutex::new(HashMap::new()));
        let mut workers = HashMap::new();
        let mut repo_order = Vec::with_capacity(config.repos.len());

        for repo in &config.repos {
            let initial = RepoStatusSnapshot {
                name: repo.name.clone(),
                strategy_label: repo.strategy.display_name(),
                status: RepoStatusKind::Synced,
                detail: "等待同步".to_string(),
            };
            if let Ok(mut map) = snapshots.lock() {
                map.insert(repo.name.clone(), initial);
            }
            repo_order.push(repo.name.clone());

            let (tx, rx) = unbounded::<RepoCommand>();
            workers.insert(repo.name.clone(), tx);

            let worker = RepoWorker {
                repo: repo.clone(),
                safety_rules: safety_rules.clone(),
                machine_name: machine_name.clone(),
                git: git_factory(repo),
                tracker: StrategyTracker::new(repo.to_strategy_policy()),
                paused: false,
                snapshots: Arc::clone(&snapshots),
                ui_wake: Arc::clone(&ui_wake),
            };

            let thread_name = format!("repo-{}", repo.name);
            let _ = std::thread::Builder::new()
                .name(thread_name)
                .spawn(move || worker.run_loop(rx));
        }

        Self {
            repo_order,
            workers,
            snapshots,
        }
    }

    pub fn send_to(&self, repo_name: &str, cmd: RepoCommand) {
        if let Some(tx) = self.workers.get(repo_name) {
            let _ = tx.send(cmd);
        }
    }

    pub fn broadcast(&self, cmd: RepoCommand) {
        for tx in self.workers.values() {
            let _ = tx.send(cmd.clone());
        }
    }

    pub fn snapshots_ordered(&self) -> Vec<RepoStatusSnapshot> {
        let Ok(guard) = self.snapshots.lock() else {
            return Vec::new();
        };
        self.repo_order
            .iter()
            .filter_map(|name| guard.get(name).cloned())
            .collect()
    }
}

struct RepoWorker {
    repo: RepoConfig,
    safety_rules: SafetyRules,
    machine_name: String,
    git: Box<dyn GitPort>,
    tracker: StrategyTracker,
    paused: bool,
    snapshots: Arc<Mutex<HashMap<String, RepoStatusSnapshot>>>,
    ui_wake: Arc<dyn UiWakePort>,
}

impl RepoWorker {
    fn run_loop(mut self, rx: Receiver<RepoCommand>) {
        info!(repo = %self.repo.name, path = %self.repo.path.display(), "仓库同步工作线程启动");

        // Initial lightweight pull/check on startup.
        self.run_sync(false);

        while let Ok(cmd) = rx.recv() {
            match cmd {
                RepoCommand::Shutdown => {
                    info!(repo = %self.repo.name, "收到退出指令，仓库线程结束");
                    break;
                }
                RepoCommand::SetPaused(paused) => {
                    self.paused = paused;
                    if paused {
                        self.set_status(RepoStatusKind::Paused, "用户已暂停自动同步");
                    } else {
                        self.set_status(RepoStatusKind::Synced, "已恢复自动同步");
                        self.run_sync(false);
                    }
                }
                RepoCommand::FileChanged => {
                    self.tracker.mark_dirty(Instant::now());
                    if !self.paused {
                        self.set_status(
                            RepoStatusKind::Dirty,
                            format!(
                                "检测到本地改动（策略：{}）",
                                self.tracker.strategy().display_name()
                            ),
                        );
                    }
                }
                RepoCommand::StrategyTick(clock) => {
                    if self.paused {
                        continue;
                    }
                    match self.tracker.on_tick(clock) {
                        StrategyAction::None => {}
                        StrategyAction::CommitAndSync => self.run_sync(true),
                        StrategyAction::PullOrPushManual => self.run_sync(false),
                        StrategyAction::RemindDirty => {
                            warn!(repo = %self.repo.name, "assist 策略：存在长期未提交改动，等待用户手动提交");
                            self.set_status(
                                RepoStatusKind::Dirty,
                                "存在未提交改动（只拉推模式，请手动提交）",
                            );
                        }
                    }
                }
                RepoCommand::BackgroundPoll => {
                    if !self.paused {
                        self.run_sync(false);
                    }
                }
                RepoCommand::SessionFlush => {
                    if self.paused {
                        continue;
                    }
                    match self.tracker.on_session_flush(Instant::now()) {
                        StrategyAction::CommitAndSync => self.run_sync(true),
                        StrategyAction::PullOrPushManual => self.run_sync(false),
                        StrategyAction::RemindDirty => {
                            warn!(repo = %self.repo.name, "会话结束提醒：仓库存在未提交改动");
                            self.set_status(
                                RepoStatusKind::Dirty,
                                "离开前提醒：存在未提交改动（请手动提交）",
                            );
                        }
                        StrategyAction::None => {}
                    }
                }
                RepoCommand::ManualSync => {
                    if self.paused {
                        self.paused = false;
                    }
                    let allow_auto_commit =
                        matches!(self.tracker.on_manual_sync(), StrategyAction::CommitAndSync);
                    self.run_sync(allow_auto_commit);
                }
            }
        }
    }

    fn run_sync(&mut self, allow_auto_commit: bool) {
        self.set_status(RepoStatusKind::Syncing, "正在检查状态与同步...");
        let outcome = execute_linear_sync(
            self.git.as_ref(),
            &self.repo,
            &self.safety_rules,
            &self.machine_name,
            allow_auto_commit,
        );
        if outcome.working_tree_clean {
            self.tracker.mark_clean();
        }
        if outcome.should_pause {
            self.paused = true;
        }
        self.set_status(outcome.status, outcome.detail);
    }

    fn set_status(&self, status: RepoStatusKind, detail: impl Into<String>) {
        if let Ok(mut map) = self.snapshots.lock()
            && let Some(entry) = map.get_mut(&self.repo.name)
        {
            entry.status = status;
            entry.detail = detail.into();
        }
        self.ui_wake.post_refresh();
    }
}
