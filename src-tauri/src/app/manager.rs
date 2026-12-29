use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded, unbounded};
use tracing::{error, info, warn};

use crate::app::config::{AppConfig, GeneralConfig, RepoConfig};
use crate::app::sync_service::{SyncContext, execute_linear_sync};
use crate::domain::model::{
    AlertKind, AppStateLedger, RepoPersistedState, RepoStatusKind, RepoStatusSnapshot, UserAlert,
};
use crate::domain::ports::{
    GitPort, NoopNotificationPort, NotificationPort, StateStorePort, UiWakePort,
};
use crate::domain::safety::SafetyRules;
use crate::domain::strategy::{ClockSnapshot, StrategyAction, StrategyTracker};

/// Factory creating a `GitPort` adapter for a managed repository.
pub type GitFactory = Arc<dyn Fn(&RepoConfig, &GeneralConfig) -> Arc<dyn GitPort> + Send + Sync>;

/// Bundled outbound ports injected into `RepoManager`.
pub struct ManagerPorts {
    pub git_factory: GitFactory,
    pub state_store: Arc<dyn StateStorePort>,
    pub ui_wake: Arc<dyn UiWakePort>,
    pub notifier: Arc<dyn NotificationPort>,
}

/// Summary returned by [`RepoManager::flush_dirty_with_timeout`] during power/shutdown transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlushReport {
    pub total: usize,
    pub completed: usize,
    pub timed_out: usize,
}

/// Payload bundled for in-band hot-reload updates without bloating `RepoCommand`.
#[derive(Clone)]
pub struct RuntimeUpdate {
    pub repo: RepoConfig,
    pub general: GeneralConfig,
    pub safety: SafetyRules,
    pub machine_name: String,
    pub new_git: Option<Arc<dyn GitPort>>,
}

/// Commands dispatched to a single repository's serial worker thread.
#[derive(Clone)]
pub enum RepoCommand {
    FileChanged,
    StrategyTick(ClockSnapshot),
    BackgroundPoll,
    SessionFlush,
    PowerFlushWithAck {
        ack: Sender<()>,
        cancelled: Arc<AtomicBool>,
    },
    ManualSync,
    SetPaused(bool),
    UpdateRuntime(Box<RuntimeUpdate>),
    Shutdown,
}

/// Handle returned by [`RepoManager::spawn_scheduler`] supporting immediate wakeup on exit.
pub struct SchedulerHandle {
    stop_tx: Sender<()>,
    handle: Option<JoinHandle<()>>,
}

impl SchedulerHandle {
    pub fn stop_and_join(mut self) {
        let _ = self.stop_tx.try_send(());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for SchedulerHandle {
    fn drop(&mut self) {
        let _ = self.stop_tx.try_send(());
    }
}

struct ManagedWorker {
    config: RepoConfig,
    tx: Sender<RepoCommand>,
    pending_dirty: Arc<AtomicBool>,
    pending_poll: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

struct FileChangeRoute {
    tx: Sender<RepoCommand>,
    pending_dirty: Arc<AtomicBool>,
}

struct ManagerState {
    repo_order: Vec<String>,
    workers: HashMap<String, ManagedWorker>,
    general: GeneralConfig,
    safety_rules: SafetyRules,
    machine_name: String,
}

/// Coordinates independent serial worker threads for every configured repository,
/// supporting graceful incremental hot-reload and cross-restart ledger persistence.
pub struct RepoManager {
    state: Mutex<ManagerState>,
    file_change_routes: RwLock<HashMap<String, FileChangeRoute>>,
    snapshots: Arc<Mutex<HashMap<String, RepoStatusSnapshot>>>,
    ledger: Arc<Mutex<AppStateLedger>>,
    state_store: Arc<dyn StateStorePort>,
    git_factory: GitFactory,
    ui_wake: Arc<dyn UiWakePort>,
    notifier: Arc<dyn NotificationPort>,
    poll_interval_secs: Arc<AtomicU64>,
}

impl RepoManager {
    pub fn start(
        config: &AppConfig,
        git_factory: GitFactory,
        state_store: Arc<dyn StateStorePort>,
        ui_wake: Arc<dyn UiWakePort>,
    ) -> Self {
        Self::start_with_ports(
            config,
            ManagerPorts {
                git_factory,
                state_store,
                ui_wake,
                notifier: Arc::new(NoopNotificationPort),
            },
            ClockSnapshot::current(),
        )
    }

    pub fn start_with_clock(
        config: &AppConfig,
        git_factory: GitFactory,
        state_store: Arc<dyn StateStorePort>,
        ui_wake: Arc<dyn UiWakePort>,
        startup_clock: ClockSnapshot,
    ) -> Self {
        Self::start_with_ports(
            config,
            ManagerPorts {
                git_factory,
                state_store,
                ui_wake,
                notifier: Arc::new(NoopNotificationPort),
            },
            startup_clock,
        )
    }

    pub fn start_with_ports(
        config: &AppConfig,
        ports: ManagerPorts,
        startup_clock: ClockSnapshot,
    ) -> Self {
        let initial_ledger = match ports.state_store.load() {
            Ok(l) => l,
            Err(err) => {
                warn!(error = %err, "加载 state.toml 失败，将使用空状态账本继续启动");
                AppStateLedger::default()
            }
        };

        let ledger = Arc::new(Mutex::new(initial_ledger));
        let snapshots = Arc::new(Mutex::new(HashMap::new()));
        let poll_interval_secs = Arc::new(AtomicU64::new(config.general.poll_interval_seconds));

        let manager = Self {
            state: Mutex::new(ManagerState {
                repo_order: Vec::new(),
                workers: HashMap::new(),
                general: config.general.clone(),
                safety_rules: config.safety.to_rules(),
                machine_name: config.effective_machine_name(),
            }),
            file_change_routes: RwLock::new(HashMap::new()),
            snapshots,
            ledger,
            state_store: ports.state_store,
            git_factory: ports.git_factory,
            ui_wake: ports.ui_wake,
            notifier: ports.notifier,
            poll_interval_secs,
        };

        manager.spawn_initial_workers(config, startup_clock);
        manager
    }

    fn spawn_initial_workers(&self, config: &AppConfig, startup_clock: ClockSnapshot) {
        let Ok(mut st) = self.state.lock() else {
            return;
        };
        for repo in &config.repos {
            let worker = self.spawn_worker(
                repo,
                &st.general,
                &st.safety_rules,
                &st.machine_name,
                startup_clock,
            );
            st.repo_order.push(repo.name.clone());
            if let Ok(mut routes) = self.file_change_routes.write() {
                routes.insert(
                    repo.name.clone(),
                    FileChangeRoute {
                        tx: worker.tx.clone(),
                        pending_dirty: Arc::clone(&worker.pending_dirty),
                    },
                );
            }
            st.workers.insert(repo.name.clone(), worker);
        }
    }

    fn spawn_worker(
        &self,
        repo: &RepoConfig,
        general: &GeneralConfig,
        safety_rules: &SafetyRules,
        machine_name: &str,
        startup_clock: ClockSnapshot,
    ) -> ManagedWorker {
        let persisted = self
            .ledger
            .lock()
            .ok()
            .and_then(|l| l.repos.get(&repo.name).cloned())
            .unwrap_or_default();

        let initial_status = if persisted.paused {
            RepoStatusKind::Paused
        } else {
            RepoStatusKind::Synced
        };
        let initial_detail = if persisted.paused {
            persisted
                .pause_reason
                .clone()
                .unwrap_or_else(|| "已暂停自动同步".to_string())
        } else {
            "等待同步".to_string()
        };

        let initial_snapshot = RepoStatusSnapshot {
            name: repo.name.clone(),
            path: repo.path.display().to_string(),
            remote: repo.remote.clone(),
            branch: repo.branch.clone(),
            strategy: repo.strategy,
            strategy_label: repo.strategy.display_name().to_string(),
            status: initial_status,
            paused: persisted.paused,
            detail: initial_detail,
            last_sync_at: persisted.last_auto_commit_at.clone(),
        };
        if let Ok(mut map) = self.snapshots.lock() {
            map.insert(repo.name.clone(), initial_snapshot);
        }

        let (tx, rx) = unbounded::<RepoCommand>();
        let pending_dirty = Arc::new(AtomicBool::new(false));
        let pending_poll = Arc::new(AtomicBool::new(false));
        let worker = RepoWorker {
            repo: repo.clone(),
            general: general.clone(),
            safety_rules: safety_rules.clone(),
            machine_name: machine_name.to_string(),
            git: (self.git_factory)(repo, general),
            tracker: StrategyTracker::new(repo.to_strategy_policy())
                .with_last_scheduled_slot(persisted.last_scheduled_slot),
            paused: persisted.paused,
            pause_reason: persisted.pause_reason,
            pending_dirty: Arc::clone(&pending_dirty),
            pending_poll: Arc::clone(&pending_poll),
            snapshots: Arc::clone(&self.snapshots),
            ledger: Arc::clone(&self.ledger),
            state_store: Arc::clone(&self.state_store),
            ui_wake: Arc::clone(&self.ui_wake),
            notifier: Arc::clone(&self.notifier),
        };

        let thread_name = format!("repo-{}", repo.name);
        let handle = match std::thread::Builder::new()
            .name(thread_name)
            .spawn(move || worker.run_loop(rx, startup_clock))
        {
            Ok(h) => Some(h),
            Err(err) => {
                error!(repo = %repo.name, error = %err, "无法启动仓库同步工作线程");
                if let Ok(mut map) = self.snapshots.lock()
                    && let Some(entry) = map.get_mut(&repo.name)
                {
                    entry.status = RepoStatusKind::Error;
                    entry.detail = format!("工作线程启动失败: {err}");
                }
                None
            }
        };

        ManagedWorker {
            config: repo.clone(),
            tx,
            pending_dirty,
            pending_poll,
            handle,
        }
    }

    /// Gracefully hot-reload configuration:
    /// - Unchanged repos keep their live worker thread and dirty timers uninterrupted.
    /// - Modified repos receive `UpdateRuntime` in-band on their serial queue.
    /// - Added repos spin up new threads; removed repos shut down and prune ledger orphans.
    pub fn reload_config(&self, new_config: &AppConfig) {
        self.reload_config_with_clock(new_config, ClockSnapshot::current());
    }

    pub fn reload_config_with_clock(&self, new_config: &AppConfig, clock: ClockSnapshot) {
        self.poll_interval_secs
            .store(new_config.general.poll_interval_seconds, Ordering::Relaxed);

        // Phase 1: Detach and shut down removed repos first, then join them outside the state lock
        // so renaming or re-adding a repo on the same path never races on `.git/index.lock`.
        let (removed_names, removed_handles) = self.detach_removed_workers(new_config);
        for handle in removed_handles {
            let _ = handle.join();
        }
        if !removed_names.is_empty() {
            self.prune_ledger_entries(&removed_names);
            for name in &removed_names {
                self.notifier.clear_repo_alert(name);
            }
        }

        // Phase 2: Update surviving workers in-band and spawn newly added workers.
        self.apply_updated_and_added_workers(new_config, clock);
        self.ui_wake.post_refresh();
    }

    fn detach_removed_workers(&self, new_config: &AppConfig) -> (Vec<String>, Vec<JoinHandle<()>>) {
        let Ok(mut st) = self.state.lock() else {
            return (Vec::new(), Vec::new());
        };
        let new_names: HashSet<&str> = new_config.repos.iter().map(|r| r.name.as_str()).collect();
        let removed_names: Vec<String> = st
            .workers
            .keys()
            .filter(|name| !new_names.contains(name.as_str()))
            .cloned()
            .collect();

        let mut removed_handles = Vec::new();
        for name in &removed_names {
            if let Ok(mut routes) = self.file_change_routes.write() {
                routes.remove(name);
            }
            if let Some(mut worker) = st.workers.remove(name) {
                let _ = worker.tx.send(RepoCommand::Shutdown);
                if let Some(handle) = worker.handle.take() {
                    removed_handles.push(handle);
                }
            }
            if let Ok(mut snaps) = self.snapshots.lock() {
                snaps.remove(name);
            }
        }
        (removed_names, removed_handles)
    }

    fn apply_updated_and_added_workers(&self, new_config: &AppConfig, clock: ClockSnapshot) {
        let Ok(mut st) = self.state.lock() else {
            return;
        };

        let new_general = new_config.general.clone();
        let new_safety = new_config.safety.to_rules();
        let new_machine = new_config.effective_machine_name();
        let global_changed = st.general != new_general
            || st.safety_rules != new_safety
            || st.machine_name != new_machine;
        let git_env_changed = st.general.git_timeout_seconds != new_general.git_timeout_seconds
            || st.general.git_path != new_general.git_path;

        let mut new_order = Vec::with_capacity(new_config.repos.len());
        for repo in &new_config.repos {
            new_order.push(repo.name.clone());
            if let Some(existing) = st.workers.get_mut(&repo.name) {
                let repo_changed = existing.config != *repo;
                if repo_changed || global_changed {
                    let path_changed = existing.config.path != repo.path;
                    let new_git = if path_changed || git_env_changed {
                        Some((self.git_factory)(repo, &new_general))
                    } else {
                        None
                    };
                    existing.config = repo.clone();
                    let _ = existing
                        .tx
                        .send(RepoCommand::UpdateRuntime(Box::new(RuntimeUpdate {
                            repo: repo.clone(),
                            general: new_general.clone(),
                            safety: new_safety.clone(),
                            machine_name: new_machine.clone(),
                            new_git,
                        })));
                }
            } else {
                let worker =
                    self.spawn_worker(repo, &new_general, &new_safety, &new_machine, clock);
                if let Ok(mut routes) = self.file_change_routes.write() {
                    routes.insert(
                        repo.name.clone(),
                        FileChangeRoute {
                            tx: worker.tx.clone(),
                            pending_dirty: Arc::clone(&worker.pending_dirty),
                        },
                    );
                }
                st.workers.insert(repo.name.clone(), worker);
            }
        }

        st.repo_order = new_order;
        st.general = new_general;
        st.safety_rules = new_safety;
        st.machine_name = new_machine;
    }

    fn prune_ledger_entries(&self, removed_names: &[String]) {
        let Ok(mut ledger) = self.ledger.lock() else {
            return;
        };
        let mut changed = false;
        for name in removed_names {
            if ledger.repos.remove(name).is_some() {
                changed = true;
            }
        }
        if changed && let Err(err) = self.state_store.save(&ledger) {
            warn!(error = %err, "清理已移除仓库的 state.toml 记录失败");
        }
    }

    pub fn send_to(&self, repo_name: &str, cmd: RepoCommand) {
        if matches!(cmd, RepoCommand::FileChanged) {
            if let Ok(routes) = self.file_change_routes.read()
                && let Some(route) = routes.get(repo_name)
                && route
                    .pending_dirty
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                let _ = route.tx.send(RepoCommand::FileChanged);
            }
            return;
        }
        if let Ok(st) = self.state.lock()
            && let Some(worker) = st.workers.get(repo_name)
        {
            if matches!(cmd, RepoCommand::BackgroundPoll)
                && worker
                    .pending_poll
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
            {
                return;
            }
            let _ = worker.tx.send(cmd);
        }
    }

    pub fn set_repo_paused(&self, repo_name: &str, paused: bool) {
        self.send_to(repo_name, RepoCommand::SetPaused(paused));
    }

    pub fn broadcast(&self, cmd: RepoCommand) {
        if let Ok(st) = self.state.lock() {
            for worker in st.workers.values() {
                if matches!(cmd, RepoCommand::BackgroundPoll)
                    && worker
                        .pending_poll
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                        .is_err()
                {
                    continue;
                }
                let _ = worker.tx.send(cmd.clone());
            }
        }
    }

    /// Fast, non-blocking check whether any unpaused repository currently has pending flush work
    /// (dirty local edits or unpushed offline commits) for sleep/shutdown protection.
    pub fn has_pending_flush_work(&self) -> bool {
        let Ok(st) = self.state.lock() else {
            return false;
        };
        let Ok(snaps) = self.snapshots.lock() else {
            return false;
        };
        st.workers.iter().any(|(name, worker)| {
            let Some(snap) = snaps.get(name) else {
                return false;
            };
            if snap.paused {
                return false;
            }
            if snap.status == RepoStatusKind::OfflinePending {
                return true;
            }
            worker.pending_dirty.load(Ordering::Acquire)
                || matches!(snap.status, RepoStatusKind::Dirty | RepoStatusKind::Syncing)
        })
    }

    /// Dispatch a bounded power/shutdown flush across all repos and wait up to `timeout`.
    /// Clean or paused repos acknowledge immediately without running Git or network calls;
    /// any still-queued flushes after timeout are marked cancelled so they do not fire after wake.
    pub fn flush_dirty_with_timeout(&self, timeout: Duration) -> FlushReport {
        let senders: Vec<Sender<RepoCommand>> = match self.state.lock() {
            Ok(st) => st.workers.values().map(|w| w.tx.clone()).collect(),
            Err(_) => {
                return FlushReport {
                    total: 0,
                    completed: 0,
                    timed_out: 0,
                };
            }
        };
        if senders.is_empty() {
            return FlushReport {
                total: 0,
                completed: 0,
                timed_out: 0,
            };
        }

        let (ack_tx, ack_rx) = bounded::<()>(senders.len());
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut total = 0usize;
        for tx in senders {
            if tx
                .send(RepoCommand::PowerFlushWithAck {
                    ack: ack_tx.clone(),
                    cancelled: Arc::clone(&cancelled),
                })
                .is_ok()
            {
                total += 1;
            }
        }
        drop(ack_tx);

        let deadline = Instant::now() + timeout;
        let mut completed = 0usize;
        while completed < total {
            match ack_rx.recv_deadline(deadline) {
                Ok(()) => completed += 1,
                Err(_) => break,
            }
        }
        if completed < total {
            cancelled.store(true, Ordering::Release);
        }
        FlushReport {
            total,
            completed,
            timed_out: total.saturating_sub(completed),
        }
    }

    /// Gracefully stop all repository worker threads and wait for in-flight Git/state writes.
    pub fn shutdown_and_join(&self) {
        let handles = self.send_shutdown_to_all();
        for handle in handles {
            let _ = handle.join();
        }
    }

    /// Bounded shutdown used during Windows `WM_ENDSESSION`: signals all workers to stop and waits
    /// up to `timeout` for in-flight writes to drain cleanly without stalling OS termination.
    pub fn shutdown_with_timeout(&self, timeout: Duration) {
        let handles = self.send_shutdown_to_all();
        if handles.is_empty() {
            return;
        }
        let deadline = Instant::now() + timeout;
        let mut remaining = handles;
        while !remaining.is_empty() && Instant::now() < deadline {
            let mut still_running = Vec::new();
            for handle in remaining {
                if handle.is_finished() {
                    let _ = handle.join();
                } else {
                    still_running.push(handle);
                }
            }
            remaining = still_running;
            if !remaining.is_empty() {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    fn send_shutdown_to_all(&self) -> Vec<JoinHandle<()>> {
        if let Ok(mut routes) = self.file_change_routes.write() {
            routes.clear();
        }
        let Ok(mut st) = self.state.lock() else {
            return Vec::new();
        };
        st.workers
            .values_mut()
            .filter_map(|worker| {
                let _ = worker.tx.send(RepoCommand::Shutdown);
                worker.handle.take()
            })
            .collect()
    }

    pub fn snapshots_ordered(&self) -> Vec<RepoStatusSnapshot> {
        let order = match self.state.lock() {
            Ok(st) => st.repo_order.clone(),
            Err(_) => return Vec::new(),
        };
        let Ok(guard) = self.snapshots.lock() else {
            return Vec::new();
        };
        order
            .iter()
            .filter_map(|name| guard.get(name).cloned())
            .collect()
    }

    pub fn ledger_snapshot(&self) -> AppStateLedger {
        self.ledger.lock().map(|l| l.clone()).unwrap_or_default()
    }

    /// Start the periodic 15s strategy tick and dynamic background fetch poll timer thread.
    /// Uses a stop channel so shutdown wakes immediately without sleeping up to 15 seconds.
    pub fn spawn_scheduler(self: &Arc<Self>) -> std::io::Result<SchedulerHandle> {
        let (stop_tx, stop_rx) = bounded::<()>(1);
        let mgr = Arc::clone(self);
        let poll_secs = Arc::clone(&self.poll_interval_secs);
        let handle = std::thread::Builder::new()
            .name("scheduler-timer".into())
            .spawn(move || {
                let mut last_poll = Instant::now();
                loop {
                    match stop_rx.recv_timeout(Duration::from_secs(15)) {
                        Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                        Err(RecvTimeoutError::Timeout) => {}
                    }
                    mgr.broadcast(RepoCommand::StrategyTick(ClockSnapshot::current()));
                    let poll_interval = Duration::from_secs(poll_secs.load(Ordering::Relaxed));
                    if last_poll.elapsed() >= poll_interval {
                        last_poll = Instant::now();
                        mgr.broadcast(RepoCommand::BackgroundPoll);
                    }
                }
            })?;
        Ok(SchedulerHandle {
            stop_tx,
            handle: Some(handle),
        })
    }
}

struct RepoWorker {
    repo: RepoConfig,
    general: GeneralConfig,
    safety_rules: SafetyRules,
    machine_name: String,
    git: Arc<dyn GitPort>,
    tracker: StrategyTracker,
    paused: bool,
    pause_reason: Option<String>,
    pending_dirty: Arc<AtomicBool>,
    pending_poll: Arc<AtomicBool>,
    snapshots: Arc<Mutex<HashMap<String, RepoStatusSnapshot>>>,
    ledger: Arc<Mutex<AppStateLedger>>,
    state_store: Arc<dyn StateStorePort>,
    ui_wake: Arc<dyn UiWakePort>,
    notifier: Arc<dyn NotificationPort>,
}

struct AckOnDrop(Option<Sender<()>>);

impl Drop for AckOnDrop {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.try_send(());
        }
    }
}

impl RepoWorker {
    fn run_loop(mut self, rx: Receiver<RepoCommand>, startup_clock: ClockSnapshot) {
        info!(repo = %self.repo.name, path = %self.repo.path.display(), "仓库同步工作线程启动");

        self.handle_startup(startup_clock);

        while let Ok(cmd) = rx.recv() {
            match cmd {
                RepoCommand::Shutdown => {
                    info!(repo = %self.repo.name, "收到退出指令，仓库线程结束");
                    break;
                }
                RepoCommand::UpdateRuntime(update) => {
                    let RuntimeUpdate {
                        repo,
                        general,
                        safety,
                        machine_name,
                        new_git,
                    } = *update;
                    self.handle_update_runtime(repo, general, safety, machine_name, new_git);
                }
                RepoCommand::SetPaused(paused) => self.handle_set_paused(paused),
                RepoCommand::FileChanged => self.handle_file_changed(),
                RepoCommand::StrategyTick(clock) => self.handle_strategy_tick(clock),
                RepoCommand::BackgroundPoll => {
                    self.pending_poll.store(false, Ordering::Release);
                    if !self.paused {
                        let _ = self.run_sync(false, ClockSnapshot::current(), false);
                    }
                }
                RepoCommand::SessionFlush => self.handle_session_flush(),
                RepoCommand::PowerFlushWithAck { ack, cancelled } => {
                    self.handle_power_flush(ack, cancelled);
                }
                RepoCommand::ManualSync => self.handle_manual_sync(),
            }
        }
    }

    fn handle_startup(&mut self, startup_clock: ClockSnapshot) {
        if self.paused {
            let detail = self
                .pause_reason
                .clone()
                .unwrap_or_else(|| "已暂停自动同步".to_string());
            self.set_status(RepoStatusKind::Paused, detail, false);
            return;
        }

        // Probe whether leftover uncommitted edits exist from before restart.
        let startup_dirty = !self.git.is_in_broken_git_state()
            && self.git.status().is_ok_and(|changes| !changes.is_empty());

        if startup_dirty {
            let action = self
                .tracker
                .on_startup_dirty(startup_clock, self.general.catch_up_missed_schedule);
            self.persist_scheduled_slot_if_changed();
            match action {
                StrategyAction::CommitAndSync => {
                    info!(repo = %self.repo.name, "启动检测到残留改动且已错过最近定点，自动补打 1 次");
                    let _ = self.run_sync(true, startup_clock, false);
                    return;
                }
                _ => {
                    info!(repo = %self.repo.name, "启动检测到残留未提交改动，已接管脏状态");
                }
            }
        } else if self.tracker.advance_clean_slot(startup_clock).is_some() {
            self.persist_scheduled_slot_if_changed();
        }

        let _ = self.run_sync(false, startup_clock, false);
    }

    fn handle_update_runtime(
        &mut self,
        repo: RepoConfig,
        general: GeneralConfig,
        safety: SafetyRules,
        machine_name: String,
        new_git: Option<Arc<dyn GitPort>>,
    ) {
        let path_changed = self.repo.path != repo.path;
        let ref_or_env_changed = path_changed
            || self.repo.remote != repo.remote
            || self.repo.branch != repo.branch
            || new_git.is_some();

        self.tracker.update_policy(repo.to_strategy_policy());
        self.repo = repo;
        self.general = general;
        self.safety_rules = safety;
        self.machine_name = machine_name;
        if let Some(git) = new_git {
            self.git = git;
        }
        if let Ok(mut map) = self.snapshots.lock()
            && let Some(entry) = map.get_mut(&self.repo.name)
        {
            entry.path = self.repo.path.display().to_string();
            entry.remote = self.repo.remote.clone();
            entry.branch = self.repo.branch.clone();
            entry.strategy = self.repo.strategy;
            entry.strategy_label = self.repo.strategy.display_name().to_string();
        }
        self.notifier.clear_repo_alert(&self.repo.name);

        if path_changed {
            self.tracker.mark_clean();
            self.paused = false;
            self.pause_reason = None;
            self.update_ledger(|entry| {
                entry.paused = false;
                entry.pause_reason = None;
            });
            info!(repo = %self.repo.name, "仓库路径已变更，重置计时器并重新探测");
            self.handle_startup(ClockSnapshot::current());
            return;
        }

        info!(repo = %self.repo.name, "已热更新仓库运行时配置（保留计时器状态）");
        self.ui_wake.post_refresh();
        if ref_or_env_changed && !self.paused {
            let _ = self.run_sync(false, ClockSnapshot::current(), false);
        }
    }

    fn handle_set_paused(&mut self, paused: bool) {
        self.paused = paused;
        if paused {
            let reason = "用户已暂停自动同步".to_string();
            self.pause_reason = Some(reason.clone());
            self.update_ledger(|entry| {
                entry.paused = true;
                entry.pause_reason = Some(reason.clone());
            });
            self.set_status(RepoStatusKind::Paused, reason, false);
        } else {
            self.pause_reason = None;
            self.notifier.clear_repo_alert(&self.repo.name);
            self.update_ledger(|entry| {
                entry.paused = false;
                entry.pause_reason = None;
            });
            self.set_status(RepoStatusKind::Synced, "已恢复自动同步", false);
            let _ = self.run_sync(false, ClockSnapshot::current(), false);
        }
    }

    fn handle_file_changed(&mut self) {
        self.pending_dirty.store(false, Ordering::Release);
        self.tracker.mark_dirty(Instant::now());
        if self.paused {
            return;
        }
        // Preserve high-severity alert statuses so edits on a broken/wrong branch don't hide them.
        let preserve_alert = self.snapshots.lock().ok().is_some_and(|map| {
            map.get(&self.repo.name).is_some_and(|snap| {
                matches!(
                    snap.status,
                    RepoStatusKind::NotReady
                        | RepoStatusKind::Conflict
                        | RepoStatusKind::FuseTripped
                )
            })
        });
        if !preserve_alert {
            self.set_status(
                RepoStatusKind::Dirty,
                format!(
                    "检测到本地改动（策略：{}）",
                    self.tracker.strategy().display_name()
                ),
                false,
            );
        }
    }

    fn handle_strategy_tick(&mut self, clock: ClockSnapshot) {
        if self.paused {
            return;
        }
        let prev_slot = self.tracker.last_scheduled_slot().map(str::to_string);
        let action = self.tracker.on_tick(clock);
        if self.tracker.last_scheduled_slot() != prev_slot.as_deref() {
            self.persist_scheduled_slot_if_changed();
        }
        match action {
            StrategyAction::None => {}
            StrategyAction::CommitAndSync => {
                let _ = self.run_sync(true, clock, false);
            }
            StrategyAction::PullOrPushManual => {
                let _ = self.run_sync(false, clock, false);
            }
            StrategyAction::RemindDirty => {
                // Verify real working-tree state and push any manual commits first so committed
                // assist repos do not emit false reminders and `NotReady`/`Conflict` are preserved.
                let status = self.run_sync(false, clock, false);
                if status == RepoStatusKind::Dirty {
                    let detail = "存在未提交改动（只拉推模式，请手动提交）";
                    warn!(repo = %self.repo.name, "assist 策略：存在长期未提交改动，等待用户手动提交");
                    self.set_status(RepoStatusKind::Dirty, detail, false);
                    self.notifier.notify(&UserAlert {
                        repo: self.repo.name.clone(),
                        kind: AlertKind::RemindDirty,
                        title: format!("sync-tool · {} 有未提交改动", self.repo.name),
                        body: detail.to_string(),
                    });
                }
            }
        }
    }

    fn handle_session_flush(&mut self) {
        if self.paused {
            return;
        }
        let clock = ClockSnapshot::current();
        match self.tracker.on_session_flush(clock.now) {
            StrategyAction::CommitAndSync => {
                let _ = self.run_sync(true, clock, false);
            }
            StrategyAction::PullOrPushManual => {
                let _ = self.run_sync(false, clock, false);
            }
            StrategyAction::RemindDirty => {
                let status = self.run_sync(false, clock, false);
                if status == RepoStatusKind::Dirty {
                    let detail = "离开前提醒：存在未提交改动（请手动提交）";
                    warn!(repo = %self.repo.name, "会话结束提醒：仓库存在未提交改动");
                    self.set_status(RepoStatusKind::Dirty, detail, false);
                    self.notifier.notify(&UserAlert {
                        repo: self.repo.name.clone(),
                        kind: AlertKind::RemindDirty,
                        title: format!("sync-tool · {} 离开前未提交提醒", self.repo.name),
                        body: detail.to_string(),
                    });
                }
            }
            StrategyAction::None => {}
        }
    }

    /// Bounded sleep/shutdown flush: skips clean/paused repos with zero Git or network calls,
    /// skips expired commands after timeout, pushes manual commits on assist repos, and suppresses
    /// transient desktop toasts while powering off.
    fn handle_power_flush(&mut self, ack: Sender<()>, cancelled: Arc<AtomicBool>) {
        let _ack_guard = AckOnDrop(Some(ack));
        if self.paused || cancelled.load(Ordering::Acquire) {
            return;
        }

        let is_dirty = self.tracker.is_dirty();
        let is_offline_pending = self.current_status() == Some(RepoStatusKind::OfflinePending);
        if !is_dirty && !is_offline_pending {
            return;
        }

        let clock = ClockSnapshot::current();
        if is_dirty {
            match self.tracker.on_session_flush(clock.now) {
                StrategyAction::CommitAndSync => {
                    let _ = self.run_sync(true, clock, true);
                }
                StrategyAction::PullOrPushManual => {
                    let _ = self.run_sync(false, clock, true);
                }
                StrategyAction::RemindDirty => {
                    // Never auto-commit assist repos; still push any manual commits made before sleep/shutdown.
                    let status = self.run_sync(false, clock, true);
                    if status == RepoStatusKind::Dirty {
                        warn!(repo = %self.repo.name, "关机/休眠前检测到 assist 仓库存在未提交改动");
                    }
                }
                StrategyAction::None => {}
            }
        } else if is_offline_pending {
            let _ = self.run_sync(false, clock, true);
        }
    }

    fn current_status(&self) -> Option<RepoStatusKind> {
        self.snapshots
            .lock()
            .ok()
            .and_then(|map| map.get(&self.repo.name).map(|s| s.status))
    }

    fn handle_manual_sync(&mut self) {
        if self.paused {
            self.paused = false;
            self.pause_reason = None;
            self.update_ledger(|entry| {
                entry.paused = false;
                entry.pause_reason = None;
            });
        }
        self.notifier.clear_repo_alert(&self.repo.name);
        let allow_auto_commit =
            matches!(self.tracker.on_manual_sync(), StrategyAction::CommitAndSync);
        let _ = self.run_sync(allow_auto_commit, ClockSnapshot::current(), false);
    }

    fn persist_scheduled_slot_if_changed(&self) {
        let Some(slot) = self.tracker.last_scheduled_slot().map(str::to_string) else {
            return;
        };
        let needs_write = self.ledger.lock().ok().is_none_or(|l| {
            l.repos
                .get(&self.repo.name)
                .and_then(|e| e.last_scheduled_slot.as_deref())
                != Some(slot.as_str())
        });
        if needs_write {
            self.update_ledger(|entry| {
                entry.last_scheduled_slot = Some(slot);
            });
        }
    }

    fn run_sync(
        &mut self,
        allow_auto_commit: bool,
        clock: ClockSnapshot,
        suppress_notifications: bool,
    ) -> RepoStatusKind {
        self.set_status(RepoStatusKind::Syncing, "正在检查状态与同步...", false);
        let ctx = SyncContext {
            repo: &self.repo,
            safety: &self.safety_rules,
            machine_name: &self.machine_name,
            commit_template: self.repo.effective_commit_template(&self.general),
            include_commit_body: self.general.include_commit_body,
            clock,
            allow_auto_commit,
        };
        let outcome = execute_linear_sync(self.git.as_ref(), &ctx);

        if outcome.working_tree_clean {
            self.tracker.mark_clean();
        } else if outcome.status != RepoStatusKind::NotReady && !self.tracker.is_dirty() {
            // Ensure dirty changes discovered on resume or background poll start countdown timers.
            self.tracker.mark_dirty(clock.now);
        }

        if outcome.committed {
            self.tracker.confirm_commit();
            let stamp = clock.timestamp_string();
            let slot = self.tracker.last_scheduled_slot().map(str::to_string);
            self.update_ledger(|entry| {
                entry.last_auto_commit_at = Some(stamp);
                if slot.is_some() {
                    entry.last_scheduled_slot = slot;
                }
            });
        } else {
            self.tracker.discard_pending_slot();
        }

        if outcome.should_pause {
            self.paused = true;
            self.pause_reason = Some(outcome.detail.clone());
            let reason = outcome.detail.clone();
            self.update_ledger(|entry| {
                entry.paused = true;
                entry.pause_reason = Some(reason);
            });
        }

        let record_sync_time = outcome.status == RepoStatusKind::Synced || outcome.committed;
        let status = outcome.status;
        let detail = outcome.detail;
        self.set_status(status, detail.clone(), record_sync_time);

        if !suppress_notifications {
            if status == RepoStatusKind::Synced {
                self.notifier.clear_repo_alert(&self.repo.name);
            } else if let Some(alert) = build_status_alert(&self.repo.name, status, &detail) {
                self.notifier.notify(&alert);
            }
        }
        status
    }

    /// Serialize in-memory ledger mutation and atomic disk write under the same lock
    /// to prevent lost updates and concurrent rename collisions across repo threads.
    fn update_ledger(&self, mutate: impl FnOnce(&mut RepoPersistedState)) {
        let Ok(mut ledger) = self.ledger.lock() else {
            return;
        };
        let entry = ledger.repos.entry(self.repo.name.clone()).or_default();
        mutate(entry);
        if let Err(err) = self.state_store.save(&ledger) {
            warn!(repo = %self.repo.name, error = %err, "持久化 state.toml 失败");
        }
    }

    fn set_status(
        &self,
        status: RepoStatusKind,
        detail: impl Into<String>,
        record_sync_time: bool,
    ) {
        if let Ok(mut map) = self.snapshots.lock()
            && let Some(entry) = map.get_mut(&self.repo.name)
        {
            entry.status = status;
            entry.paused = self.paused;
            entry.detail = detail.into();
            if record_sync_time {
                entry.last_sync_at = Some(ClockSnapshot::current().timestamp_string());
            }
        }
        self.ui_wake.post_refresh();
    }
}

fn build_status_alert(repo: &str, status: RepoStatusKind, detail: &str) -> Option<UserAlert> {
    let (kind, title) = match status {
        RepoStatusKind::Conflict => (
            AlertKind::Conflict,
            format!("sync-tool · {repo} 存在同步冲突"),
        ),
        RepoStatusKind::FuseTripped => (
            AlertKind::FuseTripped,
            format!("sync-tool · {repo} 触发安全熔断"),
        ),
        RepoStatusKind::NotReady => (
            AlertKind::NotReady,
            format!("sync-tool · {repo} 仓库未就绪"),
        ),
        RepoStatusKind::Error => (AlertKind::Error, format!("sync-tool · {repo} 同步异常")),
        RepoStatusKind::Synced
        | RepoStatusKind::Dirty
        | RepoStatusKind::Syncing
        | RepoStatusKind::OfflinePending
        | RepoStatusKind::Paused => return None,
    };

    Some(UserAlert {
        repo: repo.to_string(),
        kind,
        title,
        body: detail.to_string(),
    })
}
