use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sync_tool::app::config::{AppConfig, GeneralConfig, RepoConfig, SafetyConfig};
use sync_tool::app::manager::{GitFactory, RepoCommand, RepoManager};
use sync_tool::app::sync_service::{SyncContext, execute_linear_sync};
use sync_tool::domain::error::{GitError, StateStoreError};
use sync_tool::domain::model::{
    AppStateLedger, BranchDivergence, CommitStrategy, ConflictStrategy, FileSizeInfo,
    RepoInspection, RepoPersistedState, RepoStatusKind, WorkingTreeChanges,
};
use sync_tool::domain::ports::{GitPort, StateStorePort, UiWakePort};
use sync_tool::domain::safety::SafetyRules;
use sync_tool::domain::strategy::ClockSnapshot;

struct MockGitState {
    inspection: RepoInspection,
    inspect_error: Option<String>,
    broken_state: bool,
    changes: WorkingTreeChanges,
    file_sizes: Vec<FileSizeInfo>,
    fetch_fails: bool,
    has_local_commits: bool,
    remote_branch_exists: bool,
    divergence: Option<BranchDivergence>,
    rebase_conflicts: bool,
    rebase_non_conflict_fails: bool,
    rebase_abort_fails: bool,
    calls: Vec<String>,
}

impl Default for MockGitState {
    fn default() -> Self {
        Self {
            inspection: RepoInspection {
                path_exists: true,
                is_git_repo: true,
                current_branch: Some("main".into()),
                detached_head: false,
                remotes: vec!["origin".into()],
                has_user_name: true,
                has_user_email: true,
            },
            inspect_error: None,
            broken_state: false,
            changes: WorkingTreeChanges::default(),
            file_sizes: Vec::new(),
            fetch_fails: false,
            has_local_commits: true,
            remote_branch_exists: true,
            divergence: None,
            rebase_conflicts: false,
            rebase_non_conflict_fails: false,
            rebase_abort_fails: false,
            calls: Vec::new(),
        }
    }
}

struct MockGitPort {
    state: Mutex<MockGitState>,
}

impl MockGitPort {
    fn new(state: MockGitState) -> Self {
        Self {
            state: Mutex::new(state),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.state.lock().expect("mock lock").calls.clone()
    }
}

impl GitPort for MockGitPort {
    fn inspect(&self) -> Result<RepoInspection, GitError> {
        let st = self.state.lock().expect("mock lock");
        if let Some(err) = &st.inspect_error {
            return Err(GitError::NotFound(err.clone()));
        }
        Ok(st.inspection.clone())
    }

    fn is_in_broken_git_state(&self) -> bool {
        self.state.lock().expect("mock lock").broken_state
    }

    fn status(&self) -> Result<WorkingTreeChanges, GitError> {
        Ok(self.state.lock().expect("mock lock").changes.clone())
    }

    fn measure_file_sizes(&self, _rel_paths: &[String]) -> Vec<FileSizeInfo> {
        self.state.lock().expect("mock lock").file_sizes.clone()
    }

    fn stage_all_and_commit(&self, message: &str) -> Result<bool, GitError> {
        let mut st = self.state.lock().expect("mock lock");
        st.calls.push(format!("commit:{message}"));
        st.changes = WorkingTreeChanges::default();
        st.has_local_commits = true;
        Ok(true)
    }

    fn fetch(&self, remote: &str) -> Result<(), GitError> {
        let mut st = self.state.lock().expect("mock lock");
        st.calls.push(format!("fetch:{remote}"));
        if st.fetch_fails {
            return Err(GitError::Timeout {
                args: format!("fetch {remote}"),
                timeout_secs: 30,
            });
        }
        Ok(())
    }

    fn has_local_commits(&self) -> Result<bool, GitError> {
        Ok(self.state.lock().expect("mock lock").has_local_commits)
    }

    fn remote_branch_exists(&self, _remote: &str, _branch: &str) -> Result<bool, GitError> {
        Ok(self.state.lock().expect("mock lock").remote_branch_exists)
    }

    fn divergence(&self, _remote: &str, _branch: &str) -> Result<BranchDivergence, GitError> {
        Ok(self
            .state
            .lock()
            .expect("mock lock")
            .divergence
            .unwrap_or(BranchDivergence {
                ahead: 0,
                behind: 0,
            }))
    }

    fn merge_ff_only(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        self.state
            .lock()
            .expect("mock lock")
            .calls
            .push(format!("merge_ff:{remote}/{branch}"));
        Ok(())
    }

    fn rebase_onto_remote(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        let mut st = self.state.lock().expect("mock lock");
        st.calls.push(format!("rebase_onto:{remote}/{branch}"));
        if st.rebase_conflicts {
            st.broken_state = true;
            return Err(GitError::CommandFailed {
                args: format!("rebase refs/remotes/{remote}/{branch}"),
                code: Some(1),
                stderr: "CONFLICT".into(),
            });
        }
        if st.rebase_non_conflict_fails {
            return Err(GitError::CommandFailed {
                args: format!("rebase refs/remotes/{remote}/{branch}"),
                code: Some(128),
                stderr: "Unable to create '.git/index.lock': File exists.".into(),
            });
        }
        Ok(())
    }

    fn rebase_abort(&self) -> Result<(), GitError> {
        let mut st = self.state.lock().expect("mock lock");
        st.calls.push("rebase_abort".into());
        if st.rebase_abort_fails {
            return Err(GitError::CommandFailed {
                args: "rebase --abort".into(),
                code: Some(1),
                stderr: "Permission denied".into(),
            });
        }
        st.broken_state = false;
        Ok(())
    }

    fn push(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        self.state
            .lock()
            .expect("mock lock")
            .calls
            .push(format!("push:{remote}/{branch}"));
        Ok(())
    }

    fn push_set_upstream(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        let mut st = self.state.lock().expect("mock lock");
        st.calls.push(format!("push_u:{remote}/{branch}"));
        st.remote_branch_exists = true;
        Ok(())
    }

    fn push_conflict_backup_branch(
        &self,
        remote: &str,
        machine_name: &str,
    ) -> Result<String, GitError> {
        let branch = format!("conflict/{machine_name}-20261229-150000");
        self.state
            .lock()
            .expect("mock lock")
            .calls
            .push(format!("backup:{remote}/{branch}"));
        Ok(branch)
    }
}

struct MemoryStateStore {
    ledger: Mutex<AppStateLedger>,
}

impl MemoryStateStore {
    fn new(initial: AppStateLedger) -> Self {
        Self {
            ledger: Mutex::new(initial),
        }
    }

    fn current(&self) -> AppStateLedger {
        self.ledger.lock().expect("ledger lock").clone()
    }
}

impl StateStorePort for MemoryStateStore {
    fn load(&self) -> Result<AppStateLedger, StateStoreError> {
        Ok(self.ledger.lock().expect("ledger lock").clone())
    }

    fn save(&self, ledger: &AppStateLedger) -> Result<(), StateStoreError> {
        *self.ledger.lock().expect("ledger lock") = ledger.clone();
        Ok(())
    }
}

struct NoopWake;
impl UiWakePort for NoopWake {
    fn post_refresh(&self) {}
}

fn default_repo() -> RepoConfig {
    RepoConfig {
        name: "notes".into(),
        path: PathBuf::from("C:\\Notes"),
        remote: "origin".into(),
        branch: "main".into(),
        strategy: CommitStrategy::Session,
        idle_commit_minutes: 25,
        max_session_minutes: 120,
        schedule_times: vec![],
        remind_dirty_minutes: 60,
        conflict_strategy: ConflictStrategy::BackupBranch,
        commit_message_template: None,
    }
}

fn default_safety() -> SafetyRules {
    SafetyRules {
        max_file_size_mb: 50,
        max_delete_count_per_commit: 10,
    }
}

fn fixed_clock(year: i16, month: i8, day: i8, hour: u8, minute: u8) -> ClockSnapshot {
    ClockSnapshot {
        now: Instant::now(),
        year,
        month,
        day,
        hour,
        minute,
        second: 0,
    }
}

fn make_ctx<'a>(
    repo: &'a RepoConfig,
    safety: &'a SafetyRules,
    allow_auto_commit: bool,
) -> SyncContext<'a> {
    SyncContext {
        repo,
        safety,
        machine_name: "HomePC",
        commit_template: None,
        include_commit_body: true,
        clock: fixed_clock(2026, 12, 29, 20, 30),
        allow_auto_commit,
    }
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    pred()
}

#[test]
fn commit_first_and_push_on_clean_session_sync() {
    let git = MockGitPort::new(MockGitState {
        changes: WorkingTreeChanges {
            modified: vec!["笔记.md".into()],
            ..Default::default()
        },
        divergence: Some(BranchDivergence {
            ahead: 1,
            behind: 0,
        }),
        ..Default::default()
    });
    let repo = default_repo();
    let safety = default_safety();

    let outcome = execute_linear_sync(&git, &make_ctx(&repo, &safety, true));
    assert_eq!(outcome.status, RepoStatusKind::Synced);
    assert!(outcome.working_tree_clean);
    assert!(outcome.committed);
    assert!(!outcome.should_pause);
    assert_eq!(
        git.calls(),
        vec![
            "commit:sync: 更新 笔记.md\n\n修改:\n- 笔记.md",
            "fetch:origin",
            "push:origin/main",
        ]
    );
}

#[test]
fn rebase_conflict_aborts_and_pushes_backup_branch() {
    let git = MockGitPort::new(MockGitState {
        divergence: Some(BranchDivergence {
            ahead: 1,
            behind: 1,
        }),
        rebase_conflicts: true,
        ..Default::default()
    });
    let repo = default_repo();
    let safety = default_safety();

    let outcome = execute_linear_sync(&git, &make_ctx(&repo, &safety, false));
    assert_eq!(outcome.status, RepoStatusKind::Conflict);
    assert!(outcome.should_pause);
    assert_eq!(
        git.calls(),
        vec![
            "fetch:origin",
            "rebase_onto:origin/main",
            "rebase_abort",
            "backup:origin/conflict/HomePC-20261229-150000",
        ]
    );
}

#[test]
fn safety_fuse_trips_and_pauses_without_committing() {
    let git = MockGitPort::new(MockGitState {
        changes: WorkingTreeChanges {
            deleted: (0..12).map(|i| format!("file_{i}.md")).collect(),
            ..Default::default()
        },
        ..Default::default()
    });
    let repo = default_repo();
    let safety = default_safety();

    let outcome = execute_linear_sync(&git, &make_ctx(&repo, &safety, true));
    assert_eq!(outcome.status, RepoStatusKind::FuseTripped);
    assert!(outcome.should_pause);
    assert!(git.calls().is_empty());
}

#[test]
fn fetch_timeout_degrades_to_offline_pending_after_local_commit() {
    let git = MockGitPort::new(MockGitState {
        changes: WorkingTreeChanges {
            added: vec!["离线笔记.md".into()],
            ..Default::default()
        },
        fetch_fails: true,
        ..Default::default()
    });
    let repo = default_repo();
    let safety = default_safety();

    let outcome = execute_linear_sync(&git, &make_ctx(&repo, &safety, true));
    assert_eq!(outcome.status, RepoStatusKind::OfflinePending);
    assert!(outcome.working_tree_clean);
    assert!(outcome.committed);
    assert_eq!(
        git.calls(),
        vec![
            "commit:sync: 新增 离线笔记.md\n\n新增:\n- 离线笔记.md",
            "fetch:origin",
        ]
    );
}

#[test]
fn git_ready_rejects_mismatched_branch_detached_head_and_missing_identity() {
    let repo = default_repo();
    let safety = default_safety();

    let wrong_branch = MockGitPort::new(MockGitState {
        inspection: RepoInspection {
            current_branch: Some("dev".into()),
            ..MockGitState::default().inspection
        },
        ..Default::default()
    });
    let out = execute_linear_sync(&wrong_branch, &make_ctx(&repo, &safety, true));
    assert_eq!(out.status, RepoStatusKind::NotReady);
    assert!(out.detail.contains("dev"));
    assert!(wrong_branch.calls().is_empty());

    let detached = MockGitPort::new(MockGitState {
        inspection: RepoInspection {
            current_branch: None,
            detached_head: true,
            ..MockGitState::default().inspection
        },
        ..Default::default()
    });
    assert_eq!(
        execute_linear_sync(&detached, &make_ctx(&repo, &safety, false)).status,
        RepoStatusKind::NotReady
    );

    let missing_id = MockGitPort::new(MockGitState {
        inspection: RepoInspection {
            has_user_email: false,
            ..MockGitState::default().inspection
        },
        ..Default::default()
    });
    assert_eq!(
        execute_linear_sync(&missing_id, &make_ctx(&repo, &safety, false)).status,
        RepoStatusKind::NotReady
    );
}

#[test]
fn first_push_establishes_upstream_when_remote_branch_absent() {
    let git = MockGitPort::new(MockGitState {
        changes: WorkingTreeChanges {
            added: vec!["README.md".into()],
            ..Default::default()
        },
        has_local_commits: false,
        remote_branch_exists: false,
        ..Default::default()
    });
    let repo = default_repo();
    let safety = default_safety();
    let ctx = SyncContext {
        commit_template: Some("init({{host}}): {{date}} {{summary}}"),
        include_commit_body: false,
        ..make_ctx(&repo, &safety, true)
    };

    let outcome = execute_linear_sync(&git, &ctx);
    assert_eq!(outcome.status, RepoStatusKind::Synced);
    assert!(outcome.committed);
    assert_eq!(
        git.calls(),
        vec![
            "commit:init(HomePC): 2026-12-29 新增 README.md",
            "fetch:origin",
            "push_u:origin/main",
        ]
    );
}

#[test]
fn manager_catches_up_missed_scheduled_slot_and_persists_ledger() {
    let mut initial_ledger = AppStateLedger::default();
    initial_ledger.repos.insert(
        "archive".into(),
        RepoPersistedState {
            last_scheduled_slot: Some("2026-12-28 18:00".into()),
            ..Default::default()
        },
    );
    let store = Arc::new(MemoryStateStore::new(initial_ledger));
    let git = Arc::new(MockGitPort::new(MockGitState {
        changes: WorkingTreeChanges {
            modified: vec!["昨日未推.md".into()],
            ..Default::default()
        },
        divergence: Some(BranchDivergence {
            ahead: 1,
            behind: 0,
        }),
        ..Default::default()
    }));

    let mut repo = default_repo();
    repo.name = "archive".into();
    repo.strategy = CommitStrategy::Scheduled;
    repo.schedule_times = vec!["12:00".into(), "18:00".into(), "23:00".into()];

    let config = AppConfig {
        general: GeneralConfig {
            catch_up_missed_schedule: true,
            ..Default::default()
        },
        safety: SafetyConfig::default(),
        repos: vec![repo],
    };

    let git_clone = Arc::clone(&git);
    let factory: GitFactory = Arc::new(move |_, _| Arc::clone(&git_clone) as Arc<dyn GitPort>);
    let morning = fixed_clock(2026, 12, 29, 9, 0);

    let manager = RepoManager::start_with_clock(
        &config,
        factory,
        Arc::clone(&store) as Arc<dyn StateStorePort>,
        Arc::new(NoopWake),
        morning,
    );

    assert!(wait_until(Duration::from_secs(2), || {
        store
            .current()
            .repos
            .get("archive")
            .and_then(|s| s.last_scheduled_slot.as_deref())
            == Some("2026-12-28 23:00")
    }));

    let calls = git.calls();
    assert!(calls.iter().any(|c| c.starts_with("commit:")));
    assert!(calls.iter().any(|c| c == "push:origin/main"));

    manager.shutdown_and_join();
}

#[test]
fn manager_persists_pause_across_restarts_and_preserves_timer_on_hot_reload() {
    let mut initial_ledger = AppStateLedger::default();
    initial_ledger.repos.insert(
        "paused-repo".into(),
        RepoPersistedState {
            paused: true,
            pause_reason: Some("单次删除超过阈值".into()),
            ..Default::default()
        },
    );
    let store = Arc::new(MemoryStateStore::new(initial_ledger));

    let paused_git = Arc::new(MockGitPort::new(MockGitState::default()));
    let session_git = Arc::new(MockGitPort::new(MockGitState {
        changes: WorkingTreeChanges {
            modified: vec!["草稿.md".into()],
            ..Default::default()
        },
        divergence: Some(BranchDivergence {
            ahead: 1,
            behind: 0,
        }),
        ..Default::default()
    }));
    let added_git = Arc::new(MockGitPort::new(MockGitState::default()));

    let p_git = Arc::clone(&paused_git);
    let s_git = Arc::clone(&session_git);
    let a_git = Arc::clone(&added_git);
    let factory: GitFactory = Arc::new(move |repo, _| match repo.name.as_str() {
        "paused-repo" => Arc::clone(&p_git) as Arc<dyn GitPort>,
        "session-repo" => Arc::clone(&s_git) as Arc<dyn GitPort>,
        _ => Arc::clone(&a_git) as Arc<dyn GitPort>,
    });

    let mut repo_paused = default_repo();
    repo_paused.name = "paused-repo".into();
    let mut repo_session = default_repo();
    repo_session.name = "session-repo".into();
    repo_session.idle_commit_minutes = 10;

    let start_instant = Instant::now();
    let start_clock = ClockSnapshot {
        now: start_instant,
        year: 2026,
        month: 12,
        day: 29,
        hour: 10,
        minute: 0,
        second: 0,
    };

    let config = AppConfig {
        general: GeneralConfig::default(),
        safety: SafetyConfig::default(),
        repos: vec![repo_paused.clone(), repo_session.clone()],
    };

    let manager = RepoManager::start_with_clock(
        &config,
        factory,
        Arc::clone(&store) as Arc<dyn StateStorePort>,
        Arc::new(NoopWake),
        start_clock,
    );

    assert!(wait_until(Duration::from_secs(2), || {
        let snaps = manager.snapshots_ordered();
        snaps.len() == 2
            && snaps[0].status == RepoStatusKind::Paused
            && snaps[1].status == RepoStatusKind::Dirty
    }));
    // Paused repo did not touch Git on startup.
    assert!(paused_git.calls().is_empty());

    // Hot-reload adding a 3rd repo without modifying `session-repo`.
    let mut repo_added = default_repo();
    repo_added.name = "added-repo".into();
    let reloaded_cfg = AppConfig {
        repos: vec![repo_paused, repo_session, repo_added],
        ..config
    };
    manager.reload_config_with_clock(&reloaded_cfg, start_clock);

    // Tick 10 minutes after startup: `session-repo` preserved its startup dirty timer and commits!
    let tick_after_idle = ClockSnapshot {
        now: start_instant + Duration::from_secs(10 * 60),
        minute: 10,
        ..start_clock
    };
    manager.send_to("session-repo", RepoCommand::StrategyTick(tick_after_idle));

    assert!(wait_until(Duration::from_secs(2), || {
        session_git.calls().iter().any(|c| c.starts_with("commit:"))
    }));

    manager.shutdown_and_join();
}

#[test]
fn file_changed_preserves_not_ready_alert_status() {
    let store = Arc::new(MemoryStateStore::new(AppStateLedger::default()));
    let git = Arc::new(MockGitPort::new(MockGitState {
        inspection: RepoInspection {
            current_branch: Some("dev".into()),
            ..MockGitState::default().inspection
        },
        ..Default::default()
    }));
    let git_clone = Arc::clone(&git);
    let factory: GitFactory = Arc::new(move |_, _| Arc::clone(&git_clone) as Arc<dyn GitPort>);

    let config = AppConfig {
        general: GeneralConfig::default(),
        safety: SafetyConfig::default(),
        repos: vec![default_repo()],
    };

    let manager = RepoManager::start(
        &config,
        factory,
        store as Arc<dyn StateStorePort>,
        Arc::new(NoopWake),
    );

    assert!(wait_until(Duration::from_secs(2), || {
        manager
            .snapshots_ordered()
            .first()
            .is_some_and(|s| s.status == RepoStatusKind::NotReady)
    }));

    // Burst of file change events must never mask the `NotReady` alert back to `Dirty`.
    for _ in 0..50 {
        manager.send_to("notes", RepoCommand::FileChanged);
    }
    // Drain the serial worker queue deterministically before asserting final status.
    manager.shutdown_and_join();
    assert_eq!(
        manager.snapshots_ordered()[0].status,
        RepoStatusKind::NotReady
    );
}

#[test]
fn hot_reload_prunes_removed_repo_from_state_ledger() {
    let mut initial = AppStateLedger::default();
    initial.repos.insert(
        "old-repo".into(),
        RepoPersistedState {
            paused: true,
            pause_reason: Some("旧仓库暂停".into()),
            ..Default::default()
        },
    );
    let store = Arc::new(MemoryStateStore::new(initial));
    let factory: GitFactory =
        Arc::new(|_, _| Arc::new(MockGitPort::new(MockGitState::default())) as Arc<dyn GitPort>);

    let mut old_repo = default_repo();
    old_repo.name = "old-repo".into();
    let config = AppConfig {
        general: GeneralConfig::default(),
        safety: SafetyConfig::default(),
        repos: vec![old_repo],
    };

    let manager = RepoManager::start(
        &config,
        factory,
        Arc::clone(&store) as Arc<dyn StateStorePort>,
        Arc::new(NoopWake),
    );

    let empty_cfg = AppConfig {
        repos: vec![],
        ..config
    };
    manager.reload_config(&empty_cfg);

    assert!(!store.current().repos.contains_key("old-repo"));
    assert!(manager.snapshots_ordered().is_empty());

    manager.shutdown_and_join();
}

struct DelayingStateStore {
    ledger: Mutex<AppStateLedger>,
}

impl StateStorePort for DelayingStateStore {
    fn load(&self) -> Result<AppStateLedger, StateStoreError> {
        Ok(self.ledger.lock().expect("delay store lock").clone())
    }

    fn save(&self, ledger: &AppStateLedger) -> Result<(), StateStoreError> {
        std::thread::sleep(Duration::from_millis(10));
        *self.ledger.lock().expect("delay store lock") = ledger.clone();
        Ok(())
    }
}

#[test]
fn concurrent_manual_sync_commits_do_not_lose_ledger_updates() {
    let store = Arc::new(DelayingStateStore {
        ledger: Mutex::new(AppStateLedger::default()),
    });

    let repos: Vec<RepoConfig> = (1..=4)
        .map(|i| {
            let mut r = default_repo();
            r.name = format!("repo-{i}");
            r
        })
        .collect();
    let config = AppConfig {
        general: GeneralConfig::default(),
        safety: SafetyConfig::default(),
        repos,
    };

    let factory: GitFactory = Arc::new(|repo, _| {
        Arc::new(MockGitPort::new(MockGitState {
            changes: WorkingTreeChanges {
                modified: vec![format!("{}.md", repo.name)],
                ..Default::default()
            },
            divergence: Some(BranchDivergence {
                ahead: 1,
                behind: 0,
            }),
            ..Default::default()
        })) as Arc<dyn GitPort>
    });

    let manager = RepoManager::start(
        &config,
        factory,
        Arc::clone(&store) as Arc<dyn StateStorePort>,
        Arc::new(NoopWake),
    );
    assert!(wait_until(Duration::from_secs(2), || {
        manager
            .snapshots_ordered()
            .iter()
            .all(|s| s.status == RepoStatusKind::Dirty)
    }));

    manager.broadcast(RepoCommand::ManualSync);
    assert!(wait_until(Duration::from_secs(3), || {
        manager
            .snapshots_ordered()
            .iter()
            .all(|s| s.status == RepoStatusKind::Synced)
    }));
    manager.shutdown_and_join();

    let persisted = store.ledger.lock().expect("delay store lock");
    for i in 1..=4 {
        let name = format!("repo-{i}");
        assert!(
            persisted
                .repos
                .get(&name)
                .and_then(|s| s.last_auto_commit_at.as_ref())
                .is_some(),
            "missing persisted commit timestamp for {name}"
        );
    }
}

#[test]
fn resuming_paused_repo_adopts_remaining_dirty_changes_for_session_timer() {
    let mut initial = AppStateLedger::default();
    initial.repos.insert(
        "notes".into(),
        RepoPersistedState {
            paused: true,
            pause_reason: Some("之前熔断".into()),
            ..Default::default()
        },
    );
    let store = Arc::new(MemoryStateStore::new(initial));
    let git = Arc::new(MockGitPort::new(MockGitState {
        changes: WorkingTreeChanges {
            modified: vec!["恢复后的改动.md".into()],
            ..Default::default()
        },
        divergence: Some(BranchDivergence {
            ahead: 1,
            behind: 0,
        }),
        ..Default::default()
    }));
    let git_clone = Arc::clone(&git);
    let factory: GitFactory = Arc::new(move |_, _| Arc::clone(&git_clone) as Arc<dyn GitPort>);

    let config = AppConfig {
        general: GeneralConfig::default(),
        safety: SafetyConfig::default(),
        repos: vec![default_repo()],
    };

    let manager = RepoManager::start(
        &config,
        factory,
        store as Arc<dyn StateStorePort>,
        Arc::new(NoopWake),
    );
    assert!(wait_until(Duration::from_secs(2), || {
        manager.snapshots_ordered()[0].status == RepoStatusKind::Paused
    }));

    // Resume repo: startup never tracked dirty state, so resume must adopt it automatically.
    manager.set_repo_paused("notes", false);
    assert!(wait_until(Duration::from_secs(2), || {
        manager.snapshots_ordered()[0].status == RepoStatusKind::Dirty
    }));

    let future_tick = ClockSnapshot {
        now: Instant::now() + Duration::from_secs(26 * 60),
        year: 2026,
        month: 12,
        day: 29,
        hour: 21,
        minute: 30,
        second: 0,
    };
    manager.send_to("notes", RepoCommand::StrategyTick(future_tick));
    assert!(wait_until(Duration::from_secs(2), || {
        git.calls().iter().any(|c| c.starts_with("commit:"))
    }));

    manager.shutdown_and_join();
}

#[test]
fn m3_ipc_dto_json_contract_matches_frontend_types() {
    use sync_tool::domain::model::RepoStatusSnapshot;
    use sync_tool::platform::commands::{ApiError, ManagedPathTarget, RuntimeInfo};

    let err_json = serde_json::to_value(ApiError::new("CONFIG_VALIDATION", "配置无效"))
        .expect("serialize ApiError");
    assert_eq!(err_json["code"], "CONFIG_VALIDATION");
    assert_eq!(err_json["message"], "配置无效");

    let target_json = serde_json::to_value(ManagedPathTarget::RepoDir {
        name: "notes".into(),
    })
    .expect("serialize ManagedPathTarget");
    assert_eq!(target_json["kind"], "repo_dir");
    assert_eq!(target_json["name"], "notes");

    let config_dir_target: ManagedPathTarget =
        serde_json::from_str(r#"{"kind":"config_dir"}"#).expect("deserialize config_dir");
    assert_eq!(config_dir_target, ManagedPathTarget::ConfigDir);

    let snap = RepoStatusSnapshot {
        name: "notes".into(),
        path: "D:\\Notes".into(),
        remote: "origin".into(),
        branch: "main".into(),
        strategy: CommitStrategy::Session,
        strategy_label: "停笔打包".into(),
        status: RepoStatusKind::FuseTripped,
        paused: true,
        detail: "单文件超限".into(),
        last_sync_at: Some("2026-12-29 21:00:00".into()),
    };
    let snap_json = serde_json::to_value(&snap).expect("serialize RepoStatusSnapshot");
    assert_eq!(snap_json["status"], "fuse_tripped");
    assert_eq!(snap_json["strategy"], "session");
    assert_eq!(snap_json["path"], "D:\\Notes");
    assert_eq!(snap_json["remote"], "origin");
    assert_eq!(snap_json["branch"], "main");

    let runtime = RuntimeInfo {
        config_path: "C:\\Users\\demo\\AppData\\Roaming\\sync-tool\\config.toml".into(),
        state_path: "C:\\Users\\demo\\AppData\\Roaming\\sync-tool\\state.toml".into(),
        log_dir: "C:\\Users\\demo\\AppData\\Roaming\\sync-tool\\logs".into(),
        effective_machine_name: "HomePC".into(),
        app_version: "0.1.0".into(),
    };
    let rt_json = serde_json::to_value(&runtime).expect("serialize RuntimeInfo");
    assert_eq!(rt_json["effective_machine_name"], "HomePC");
    assert_eq!(rt_json["app_version"], "0.1.0");
}

#[test]
fn m3_managed_path_whitelist_resolves_only_configured_targets() {
    use sync_tool::platform::commands::{ManagedPathTarget, resolve_managed_path};

    let config_path = PathBuf::from("C:\\sync-tool\\config.toml");
    let log_dir = PathBuf::from("C:\\sync-tool\\logs");
    let config = AppConfig {
        general: GeneralConfig::default(),
        safety: SafetyConfig::default(),
        repos: vec![default_repo()],
    };

    assert_eq!(
        resolve_managed_path(
            &config_path,
            &log_dir,
            &config,
            &ManagedPathTarget::ConfigFile
        )
        .expect("config file"),
        config_path
    );
    assert_eq!(
        resolve_managed_path(
            &config_path,
            &log_dir,
            &config,
            &ManagedPathTarget::ConfigDir
        )
        .expect("config dir"),
        PathBuf::from("C:\\sync-tool")
    );
    assert_eq!(
        resolve_managed_path(&config_path, &log_dir, &config, &ManagedPathTarget::LogDir)
            .expect("log dir"),
        log_dir
    );
    assert_eq!(
        resolve_managed_path(
            &config_path,
            &log_dir,
            &config,
            &ManagedPathTarget::RepoDir {
                name: "notes".into()
            }
        )
        .expect("known repo dir"),
        PathBuf::from("C:\\Notes")
    );

    let err = resolve_managed_path(
        &config_path,
        &log_dir,
        &config,
        &ManagedPathTarget::RepoDir {
            name: "..\\..\\Windows\\System32".into(),
        },
    )
    .expect_err("unknown repo name must be rejected");
    assert_eq!(err.code, "NOT_FOUND");
}

#[test]
fn m4_notifier_deduplicates_alerts_and_resets_after_recovery() {
    use sync_tool::app::manager::ManagerPorts;
    use sync_tool::domain::model::{AlertKind, UserAlert};
    use sync_tool::domain::ports::NotificationPort;
    use sync_tool::platform::notifications::AlertDeduplicator;

    struct RecordingNotifier {
        dedup: Mutex<AlertDeduplicator>,
        emitted: Mutex<Vec<UserAlert>>,
    }

    impl NotificationPort for RecordingNotifier {
        fn notify(&self, alert: &UserAlert) {
            if self
                .dedup
                .lock()
                .expect("dedup lock")
                .should_emit(&alert.repo, alert.kind)
            {
                self.emitted.lock().expect("emit lock").push(alert.clone());
            }
        }

        fn clear_repo_alert(&self, repo: &str) {
            self.dedup.lock().expect("dedup lock").clear(repo);
        }
    }

    let git = Arc::new(MockGitPort::new(MockGitState {
        inspection: RepoInspection {
            path_exists: true,
            is_git_repo: true,
            current_branch: Some("dev".into()),
            detached_head: false,
            remotes: vec!["origin".into()],
            has_user_name: true,
            has_user_email: true,
        },
        ..Default::default()
    }));
    let git_clone = Arc::clone(&git);
    let factory: GitFactory = Arc::new(move |_, _| Arc::clone(&git_clone) as Arc<dyn GitPort>);
    let notifier = Arc::new(RecordingNotifier {
        dedup: Mutex::new(AlertDeduplicator::default()),
        emitted: Mutex::new(Vec::new()),
    });

    let config = AppConfig {
        general: GeneralConfig::default(),
        safety: SafetyConfig::default(),
        repos: vec![default_repo()],
    };

    let manager = RepoManager::start_with_ports(
        &config,
        ManagerPorts {
            git_factory: factory,
            state_store: Arc::new(MemoryStateStore::new(AppStateLedger::default())),
            ui_wake: Arc::new(NoopWake),
            notifier: Arc::clone(&notifier) as Arc<dyn NotificationPort>,
        },
        ClockSnapshot::current(),
    );

    assert!(wait_until(Duration::from_secs(2), || {
        notifier.emitted.lock().expect("emit lock").len() == 1
    }));
    assert_eq!(
        notifier.emitted.lock().expect("emit lock")[0].kind,
        AlertKind::NotReady
    );

    // Repeated background poll while still NotReady must NOT spam another notification.
    let polls_before = git.calls().len();
    manager.broadcast(RepoCommand::BackgroundPoll);
    // Explicit manual retry enqueued behind BackgroundPoll ensures the poll has finished.
    manager.send_to("notes", RepoCommand::ManualSync);
    assert!(wait_until(Duration::from_secs(2), || {
        notifier.emitted.lock().expect("emit lock").len() == 2
    }));
    let _ = polls_before;

    // Fix branch -> recovers to Synced -> clears dedup state.
    git.state
        .lock()
        .expect("git lock")
        .inspection
        .current_branch = Some("main".into());
    manager.broadcast(RepoCommand::BackgroundPoll);
    assert!(wait_until(Duration::from_secs(2), || {
        manager.snapshots_ordered()[0].status == RepoStatusKind::Synced
    }));

    // Break branch again -> must emit a fresh alert because dedup was cleared on Synced.
    git.state
        .lock()
        .expect("git lock")
        .inspection
        .current_branch = Some("feature".into());
    manager.broadcast(RepoCommand::BackgroundPoll);
    assert!(wait_until(Duration::from_secs(2), || {
        notifier.emitted.lock().expect("emit lock").len() == 3
    }));

    manager.shutdown_and_join();
}

#[test]
fn m4_assist_remind_dirty_fires_periodically_without_permanent_suppression() {
    use sync_tool::app::manager::ManagerPorts;
    use sync_tool::domain::model::{AlertKind, UserAlert};
    use sync_tool::domain::ports::NotificationPort;
    use sync_tool::platform::notifications::AlertDeduplicator;

    struct RecordingNotifier {
        dedup: Mutex<AlertDeduplicator>,
        emitted: Mutex<Vec<UserAlert>>,
    }

    impl NotificationPort for RecordingNotifier {
        fn notify(&self, alert: &UserAlert) {
            if self
                .dedup
                .lock()
                .expect("dedup lock")
                .should_emit(&alert.repo, alert.kind)
            {
                self.emitted.lock().expect("emit lock").push(alert.clone());
            }
        }

        fn clear_repo_alert(&self, repo: &str) {
            self.dedup.lock().expect("dedup lock").clear(repo);
        }
    }

    let git = Arc::new(MockGitPort::new(MockGitState {
        changes: WorkingTreeChanges {
            modified: vec!["main.rs".into()],
            ..Default::default()
        },
        ..Default::default()
    }));
    let git_clone = Arc::clone(&git);
    let factory: GitFactory = Arc::new(move |_, _| Arc::clone(&git_clone) as Arc<dyn GitPort>);
    let notifier = Arc::new(RecordingNotifier {
        dedup: Mutex::new(AlertDeduplicator::default()),
        emitted: Mutex::new(Vec::new()),
    });

    let config = AppConfig {
        general: GeneralConfig::default(),
        safety: SafetyConfig::default(),
        repos: vec![RepoConfig {
            name: "code".into(),
            strategy: CommitStrategy::Assist,
            remind_dirty_minutes: 30,
            ..default_repo()
        }],
    };

    let base_now = Instant::now();
    let manager = RepoManager::start_with_ports(
        &config,
        ManagerPorts {
            git_factory: factory,
            state_store: Arc::new(MemoryStateStore::new(AppStateLedger::default())),
            ui_wake: Arc::new(NoopWake),
            notifier: Arc::clone(&notifier) as Arc<dyn NotificationPort>,
        },
        ClockSnapshot {
            now: base_now,
            year: 2026,
            month: 12,
            day: 29,
            hour: 10,
            minute: 0,
            second: 0,
        },
    );
    assert!(wait_until(Duration::from_secs(2), || {
        manager.snapshots_ordered()[0].status == RepoStatusKind::Dirty
    }));

    // Tick at +31m -> first reminder fires.
    manager.send_to(
        "code",
        RepoCommand::StrategyTick(ClockSnapshot {
            now: base_now + Duration::from_secs(31 * 60),
            year: 2026,
            month: 12,
            day: 29,
            hour: 10,
            minute: 31,
            second: 0,
        }),
    );
    assert!(wait_until(Duration::from_secs(2), || {
        notifier.emitted.lock().expect("emit lock").len() == 1
    }));
    assert_eq!(
        notifier.emitted.lock().expect("emit lock")[0].kind,
        AlertKind::RemindDirty
    );

    // Tick at +65m (another remind_dirty_minutes later) -> second periodic reminder must NOT be suppressed.
    manager.send_to(
        "code",
        RepoCommand::StrategyTick(ClockSnapshot {
            now: base_now + Duration::from_secs(65 * 60),
            year: 2026,
            month: 12,
            day: 29,
            hour: 11,
            minute: 5,
            second: 0,
        }),
    );
    assert!(wait_until(Duration::from_secs(2), || {
        notifier.emitted.lock().expect("emit lock").len() == 2
    }));

    manager.shutdown_and_join();
}

struct SlowFetchGit {
    inner: MockGitPort,
    fetch_delay: Duration,
}

impl GitPort for SlowFetchGit {
    fn inspect(&self) -> Result<RepoInspection, GitError> {
        self.inner.inspect()
    }
    fn is_in_broken_git_state(&self) -> bool {
        self.inner.is_in_broken_git_state()
    }
    fn status(&self) -> Result<WorkingTreeChanges, GitError> {
        self.inner.status()
    }
    fn measure_file_sizes(&self, rel_paths: &[String]) -> Vec<FileSizeInfo> {
        self.inner.measure_file_sizes(rel_paths)
    }
    fn stage_all_and_commit(&self, message: &str) -> Result<bool, GitError> {
        self.inner.stage_all_and_commit(message)
    }
    fn fetch(&self, remote: &str) -> Result<(), GitError> {
        if !self.fetch_delay.is_zero() {
            std::thread::sleep(self.fetch_delay);
        }
        self.inner.fetch(remote)
    }
    fn has_local_commits(&self) -> Result<bool, GitError> {
        self.inner.has_local_commits()
    }
    fn remote_branch_exists(&self, remote: &str, branch: &str) -> Result<bool, GitError> {
        self.inner.remote_branch_exists(remote, branch)
    }
    fn divergence(&self, remote: &str, branch: &str) -> Result<BranchDivergence, GitError> {
        self.inner.divergence(remote, branch)
    }
    fn merge_ff_only(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        self.inner.merge_ff_only(remote, branch)
    }
    fn rebase_onto_remote(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        self.inner.rebase_onto_remote(remote, branch)
    }
    fn rebase_abort(&self) -> Result<(), GitError> {
        self.inner.rebase_abort()
    }
    fn push(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        self.inner.push(remote, branch)
    }
    fn push_set_upstream(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        self.inner.push_set_upstream(remote, branch)
    }
    fn push_conflict_backup_branch(
        &self,
        remote: &str,
        machine_name: &str,
    ) -> Result<String, GitError> {
        self.inner.push_conflict_backup_branch(remote, machine_name)
    }
}

#[test]
fn m4_flush_dirty_with_timeout_completes_fast_repos_and_bounds_slow_repos() {
    let fast_git = Arc::new(SlowFetchGit {
        inner: MockGitPort::new(MockGitState {
            divergence: Some(BranchDivergence {
                ahead: 1,
                behind: 0,
            }),
            ..Default::default()
        }),
        fetch_delay: Duration::ZERO,
    });
    let clean_git = Arc::new(SlowFetchGit {
        inner: MockGitPort::new(MockGitState::default()),
        fetch_delay: Duration::ZERO,
    });
    let slow_git = Arc::new(SlowFetchGit {
        inner: MockGitPort::new(MockGitState {
            divergence: Some(BranchDivergence {
                ahead: 1,
                behind: 0,
            }),
            ..Default::default()
        }),
        fetch_delay: Duration::from_millis(650),
    });

    let fast_ref = Arc::clone(&fast_git);
    let clean_ref = Arc::clone(&clean_git);
    let slow_ref = Arc::clone(&slow_git);
    let factory: GitFactory = Arc::new(move |repo, _| match repo.name.as_str() {
        "fast" => Arc::clone(&fast_ref) as Arc<dyn GitPort>,
        "clean" => Arc::clone(&clean_ref) as Arc<dyn GitPort>,
        _ => Arc::clone(&slow_ref) as Arc<dyn GitPort>,
    });

    let make_repo = |name: &str| RepoConfig {
        name: name.into(),
        ..default_repo()
    };
    let config = AppConfig {
        general: GeneralConfig::default(),
        safety: SafetyConfig::default(),
        repos: vec![make_repo("fast"), make_repo("clean"), make_repo("slow")],
    };

    let manager = RepoManager::start(
        &config,
        factory,
        Arc::new(MemoryStateStore::new(AppStateLedger::default())),
        Arc::new(NoopWake),
    );
    assert!(wait_until(Duration::from_secs(3), || {
        manager
            .snapshots_ordered()
            .iter()
            .all(|s| s.status == RepoStatusKind::Synced && s.last_sync_at.is_some())
    }));
    assert!(
        !manager.has_pending_flush_work(),
        "clean repos must report no pending flush work"
    );

    // Mark fast & slow dirty; keep clean untouched.
    let clean_calls_before = clean_git.inner.calls().len();
    assert!(
        clean_calls_before >= 1,
        "startup sync for clean repo should have already completed"
    );
    fast_git.inner.state.lock().expect("fast lock").changes = WorkingTreeChanges {
        modified: vec!["fast.md".into()],
        ..Default::default()
    };
    slow_git.inner.state.lock().expect("slow lock").changes = WorkingTreeChanges {
        modified: vec!["slow.md".into()],
        ..Default::default()
    };
    manager.send_to("fast", RepoCommand::FileChanged);
    manager.send_to("slow", RepoCommand::FileChanged);
    assert!(wait_until(Duration::from_secs(2), || {
        manager
            .snapshots_ordered()
            .iter()
            .filter(|s| s.status == RepoStatusKind::Dirty)
            .count()
            == 2
    }));
    assert!(
        manager.has_pending_flush_work(),
        "dirty repos must report pending flush work"
    );

    let started = Instant::now();
    let report = manager.flush_dirty_with_timeout(Duration::from_millis(220));
    let elapsed = started.elapsed();

    assert_eq!(report.total, 3);
    assert_eq!(report.completed, 2);
    assert_eq!(report.timed_out, 1);
    assert!(
        elapsed < Duration::from_millis(600),
        "flush should respect deadline and not wait for 650ms slow repo, took {:?}",
        elapsed
    );
    assert!(
        fast_git
            .inner
            .calls()
            .iter()
            .any(|c| c.starts_with("commit:")),
        "fast dirty repo must commit within deadline"
    );
    assert_eq!(
        clean_git.inner.calls().len(),
        clean_calls_before,
        "clean repo must acknowledge immediately without invoking any Git or network command"
    );

    manager.shutdown_and_join();
}

struct BlockingPollGit {
    inner: MockGitPort,
    block_fetch: std::sync::atomic::AtomicBool,
}

impl GitPort for BlockingPollGit {
    fn inspect(&self) -> Result<RepoInspection, GitError> {
        self.inner.inspect()
    }
    fn is_in_broken_git_state(&self) -> bool {
        self.inner.is_in_broken_git_state()
    }
    fn status(&self) -> Result<WorkingTreeChanges, GitError> {
        self.inner.status()
    }
    fn measure_file_sizes(&self, rel_paths: &[String]) -> Vec<FileSizeInfo> {
        self.inner.measure_file_sizes(rel_paths)
    }
    fn stage_all_and_commit(&self, message: &str) -> Result<bool, GitError> {
        self.inner.stage_all_and_commit(message)
    }
    fn fetch(&self, remote: &str) -> Result<(), GitError> {
        while self.block_fetch.load(std::sync::atomic::Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(10));
        }
        self.inner.fetch(remote)
    }
    fn has_local_commits(&self) -> Result<bool, GitError> {
        self.inner.has_local_commits()
    }
    fn remote_branch_exists(&self, remote: &str, branch: &str) -> Result<bool, GitError> {
        self.inner.remote_branch_exists(remote, branch)
    }
    fn divergence(&self, remote: &str, branch: &str) -> Result<BranchDivergence, GitError> {
        self.inner.divergence(remote, branch)
    }
    fn merge_ff_only(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        self.inner.merge_ff_only(remote, branch)
    }
    fn rebase_onto_remote(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        self.inner.rebase_onto_remote(remote, branch)
    }
    fn rebase_abort(&self) -> Result<(), GitError> {
        self.inner.rebase_abort()
    }
    fn push(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        self.inner.push(remote, branch)
    }
    fn push_set_upstream(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        self.inner.push_set_upstream(remote, branch)
    }
    fn push_conflict_backup_branch(
        &self,
        remote: &str,
        machine_name: &str,
    ) -> Result<String, GitError> {
        self.inner.push_conflict_backup_branch(remote, machine_name)
    }
}

#[test]
fn m4_expired_queued_power_flush_is_skipped_after_timeout() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let git = Arc::new(BlockingPollGit {
        inner: MockGitPort::new(MockGitState::default()),
        block_fetch: AtomicBool::new(false),
    });
    let git_ref = Arc::clone(&git);
    let factory: GitFactory = Arc::new(move |_, _| Arc::clone(&git_ref) as Arc<dyn GitPort>);

    let config = AppConfig {
        general: GeneralConfig::default(),
        safety: SafetyConfig::default(),
        repos: vec![default_repo()],
    };

    let manager = RepoManager::start(
        &config,
        factory,
        Arc::new(MemoryStateStore::new(AppStateLedger::default())),
        Arc::new(NoopWake),
    );
    assert!(wait_until(Duration::from_secs(2), || {
        manager
            .snapshots_ordered()
            .iter()
            .all(|s| s.status == RepoStatusKind::Synced && s.last_sync_at.is_some())
    }));

    // Dirty the repo, then hold the worker inside a slow BackgroundPoll.
    git.inner.state.lock().expect("mock lock").changes = WorkingTreeChanges {
        modified: vec!["draft.md".into()],
        ..Default::default()
    };
    manager.send_to("notes", RepoCommand::FileChanged);
    assert!(wait_until(Duration::from_secs(2), || {
        manager.snapshots_ordered()[0].status == RepoStatusKind::Dirty
    }));

    git.block_fetch.store(true, Ordering::Release);
    manager.broadcast(RepoCommand::BackgroundPoll);
    assert!(wait_until(Duration::from_secs(2), || {
        manager.snapshots_ordered()[0].status == RepoStatusKind::Syncing
    }));

    // Enqueue PowerFlushWithAck while worker is blocked -> times out and marks flush cancelled.
    let report = manager.flush_dirty_with_timeout(Duration::from_millis(80));
    assert_eq!(report.total, 1);
    assert_eq!(report.completed, 0);
    assert_eq!(report.timed_out, 1);

    // Unblock poll (simulating wake after sleep): queued stale flush must be skipped without committing.
    git.block_fetch.store(false, Ordering::Release);
    // Wait for worker to drain the queued expired flush and exit cleanly.
    manager.shutdown_and_join();
    assert_eq!(manager.snapshots_ordered()[0].status, RepoStatusKind::Dirty);
    assert!(
        !git.inner.calls().iter().any(|c| c.starts_with("commit:")),
        "expired queued power flush must not commit after timeout"
    );
}

#[test]
fn m4_six_repo_offline_to_reconnect_stress_converges_cleanly() {
    let store = Arc::new(MemoryStateStore::new(AppStateLedger::default()));
    let mut repos = Vec::new();
    let mut gits: std::collections::HashMap<String, Arc<MockGitPort>> =
        std::collections::HashMap::new();

    for i in 1..=6 {
        let name = format!("vault-{i}");
        repos.push(RepoConfig {
            name: name.clone(),
            ..default_repo()
        });
        gits.insert(
            name,
            Arc::new(MockGitPort::new(MockGitState {
                changes: WorkingTreeChanges {
                    modified: vec![format!("note-{i}.md")],
                    ..Default::default()
                },
                fetch_fails: true,
                divergence: Some(BranchDivergence {
                    ahead: 1,
                    behind: 0,
                }),
                ..Default::default()
            })),
        );
    }

    let gits_for_factory = gits.clone();
    let factory: GitFactory = Arc::new(move |repo, _| {
        Arc::clone(gits_for_factory.get(&repo.name).expect("repo mock")) as Arc<dyn GitPort>
    });

    let config = AppConfig {
        general: GeneralConfig::default(),
        safety: SafetyConfig::default(),
        repos,
    };

    let manager = RepoManager::start(
        &config,
        factory,
        Arc::clone(&store) as Arc<dyn StateStorePort>,
        Arc::new(NoopWake),
    );
    assert!(wait_until(Duration::from_secs(3), || {
        manager
            .snapshots_ordered()
            .iter()
            .all(|s| s.status == RepoStatusKind::OfflinePending)
    }));

    // Commit-First while offline -> all 6 repos commit locally and record ledger timestamps.
    manager.broadcast(RepoCommand::ManualSync);
    assert!(wait_until(Duration::from_secs(3), || {
        gits.values()
            .all(|g| g.calls().iter().any(|c| c.starts_with("commit:")))
    }));
    assert!(wait_until(Duration::from_secs(3), || {
        manager
            .snapshots_ordered()
            .iter()
            .all(|s| s.status == RepoStatusKind::OfflinePending)
    }));

    // Reconnect network -> background poll pushes all 6 repos cleanly without extra commits.
    for git in gits.values() {
        git.state.lock().expect("mock lock").fetch_fails = false;
    }
    manager.broadcast(RepoCommand::BackgroundPoll);
    assert!(wait_until(Duration::from_secs(3), || {
        manager
            .snapshots_ordered()
            .iter()
            .all(|s| s.status == RepoStatusKind::Synced)
    }));
    manager.shutdown_and_join();

    let ledger = manager.ledger_snapshot();
    for i in 1..=6 {
        let name = format!("vault-{i}");
        assert!(
            ledger
                .repos
                .get(&name)
                .and_then(|s| s.last_auto_commit_at.as_ref())
                .is_some(),
            "missing ledger entry for {name}"
        );
        let commit_count = gits[&name]
            .calls()
            .iter()
            .filter(|c| c.starts_with("commit:"))
            .count();
        assert_eq!(commit_count, 1, "expected exactly 1 commit for {name}");
    }
}

#[test]
fn m4_legacy_config_without_notifications_flag_defaults_to_enabled() {
    let legacy_toml = r#"
[general]
poll_interval_seconds = 300
git_timeout_seconds = 30
"#;
    let cfg: AppConfig = toml::from_str(legacy_toml).expect("parse legacy TOML");
    cfg.validate().expect("valid legacy config");
    assert!(cfg.general.notifications_enabled);
}

#[test]
fn w1_unmerged_conflict_entries_abort_sync_without_committing() {
    let git = MockGitPort::new(MockGitState {
        changes: WorkingTreeChanges {
            unmerged: vec!["共享笔记.md".into()],
            ..Default::default()
        },
        ..Default::default()
    });
    let repo = default_repo();
    let safety = default_safety();

    let outcome = execute_linear_sync(&git, &make_ctx(&repo, &safety, true));
    assert_eq!(outcome.status, RepoStatusKind::Conflict);
    assert!(!outcome.committed);
    assert!(git.calls().is_empty());
}

#[test]
fn w1_rebase_non_conflict_error_does_not_pause_or_push_backup() {
    let git = MockGitPort::new(MockGitState {
        divergence: Some(BranchDivergence {
            ahead: 1,
            behind: 1,
        }),
        rebase_non_conflict_fails: true,
        ..Default::default()
    });
    let repo = default_repo();
    let safety = default_safety();

    let outcome = execute_linear_sync(&git, &make_ctx(&repo, &safety, false));
    assert_eq!(outcome.status, RepoStatusKind::Error);
    assert!(!outcome.should_pause);
    assert_eq!(git.calls(), vec!["fetch:origin", "rebase_onto:origin/main"]);
}

#[test]
fn w1_rebase_abort_failure_pauses_without_pushing_detached_backup() {
    let git = MockGitPort::new(MockGitState {
        divergence: Some(BranchDivergence {
            ahead: 1,
            behind: 1,
        }),
        rebase_conflicts: true,
        rebase_abort_fails: true,
        ..Default::default()
    });
    let repo = default_repo();
    let safety = default_safety();

    let outcome = execute_linear_sync(&git, &make_ctx(&repo, &safety, false));
    assert_eq!(outcome.status, RepoStatusKind::Conflict);
    assert!(outcome.should_pause);
    assert!(!outcome.working_tree_clean);
    assert_eq!(
        git.calls(),
        vec!["fetch:origin", "rebase_onto:origin/main", "rebase_abort"]
    );
}

#[test]
fn w1_config_validation_rejects_bad_names_paths_and_git_flag_injection() {
    let base_cfg = |repo: RepoConfig| AppConfig {
        general: GeneralConfig::default(),
        safety: SafetyConfig::default(),
        repos: vec![repo],
    };

    // Control char / NUL in repo name.
    assert!(
        base_cfg(RepoConfig {
            name: "bad\0name".into(),
            ..default_repo()
        })
        .validate()
        .is_err()
    );
    // Leading/trailing whitespace in repo name.
    assert!(
        base_cfg(RepoConfig {
            name: " notes ".into(),
            ..default_repo()
        })
        .validate()
        .is_err()
    );
    // Relative repo path.
    assert!(
        base_cfg(RepoConfig {
            path: PathBuf::from("relative/notes"),
            ..default_repo()
        })
        .validate()
        .is_err()
    );
    // Duplicate repo path across different repo names (case & trailing slash variants on Windows).
    let dup_paths = AppConfig {
        general: GeneralConfig::default(),
        safety: SafetyConfig::default(),
        repos: vec![
            RepoConfig {
                name: "repo-a".into(),
                path: PathBuf::from("C:\\Notes"),
                ..default_repo()
            },
            RepoConfig {
                name: "repo-b".into(),
                path: PathBuf::from("c:\\notes\\"),
                ..default_repo()
            },
        ],
    };
    assert!(dup_paths.validate().is_err());

    // Git CLI flag injection & refspec characters.
    for bad_remote in ["--upload-pack=calc", "-v", "ori gin", "origin:evil"] {
        assert!(
            base_cfg(RepoConfig {
                remote: bad_remote.into(),
                ..default_repo()
            })
            .validate()
            .is_err(),
            "remote `{bad_remote}` must be rejected"
        );
    }
    for bad_branch in ["--force", "+main", "a..b", "main.lock", "feat:bar", "@{0}"] {
        assert!(
            base_cfg(RepoConfig {
                branch: bad_branch.into(),
                ..default_repo()
            })
            .validate()
            .is_err(),
            "branch `{bad_branch}` must be rejected"
        );
    }

    // Example config must always remain valid.
    let example_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("config.example.toml");
    let example_cfg = AppConfig::load_from_path(&example_path).expect("load config.example.toml");
    example_cfg
        .validate()
        .expect("config.example.toml must pass validation");
}

#[test]
fn w2_mid_rebase_detached_head_reports_conflict_not_not_ready() {
    let git = MockGitPort::new(MockGitState {
        inspection: RepoInspection {
            path_exists: true,
            is_git_repo: true,
            current_branch: None,
            detached_head: true,
            remotes: vec!["origin".into()],
            has_user_name: true,
            has_user_email: true,
        },
        broken_state: true,
        ..Default::default()
    });
    let repo = default_repo();
    let safety = default_safety();

    let outcome = execute_linear_sync(&git, &make_ctx(&repo, &safety, true));
    assert_eq!(
        outcome.status,
        RepoStatusKind::Conflict,
        "interrupted rebase with detached HEAD must surface Conflict instead of NotReady"
    );
    assert!(git.calls().is_empty());
}

#[test]
fn w2_assist_manual_commit_pushes_on_flush_without_false_reminder() {
    use sync_tool::app::manager::ManagerPorts;
    use sync_tool::domain::model::UserAlert;
    use sync_tool::domain::ports::NotificationPort;

    struct VecNotifier(Mutex<Vec<UserAlert>>);
    impl NotificationPort for VecNotifier {
        fn notify(&self, alert: &UserAlert) {
            self.0.lock().expect("alert lock").push(alert.clone());
        }
        fn clear_repo_alert(&self, _repo: &str) {}
    }

    let git = Arc::new(MockGitPort::new(MockGitState {
        changes: WorkingTreeChanges {
            modified: vec!["feature.rs".into()],
            ..Default::default()
        },
        ..Default::default()
    }));
    let git_clone = Arc::clone(&git);
    let factory: GitFactory = Arc::new(move |_, _| Arc::clone(&git_clone) as Arc<dyn GitPort>);
    let notifier = Arc::new(VecNotifier(Mutex::new(Vec::new())));

    let config = AppConfig {
        general: GeneralConfig::default(),
        safety: SafetyConfig::default(),
        repos: vec![RepoConfig {
            name: "code".into(),
            strategy: CommitStrategy::Assist,
            remind_dirty_minutes: 30,
            ..default_repo()
        }],
    };

    let manager = RepoManager::start_with_ports(
        &config,
        ManagerPorts {
            git_factory: factory,
            state_store: Arc::new(MemoryStateStore::new(AppStateLedger::default())),
            ui_wake: Arc::new(NoopWake),
            notifier: Arc::clone(&notifier) as Arc<dyn NotificationPort>,
        },
        ClockSnapshot::current(),
    );
    assert!(wait_until(Duration::from_secs(2), || {
        manager.snapshots_ordered()[0].status == RepoStatusKind::Dirty
    }));

    // User manually commits via CLI while `.git` changes are ignored by watcher:
    // working tree is now clean and HEAD is 1 commit ahead of remote.
    {
        let mut st = git.state.lock().expect("git lock");
        st.changes = WorkingTreeChanges::default();
        st.divergence = Some(BranchDivergence {
            ahead: 1,
            behind: 0,
        });
    }

    // Lock-screen SessionFlush must push the manual commit and NOT emit a false RemindDirty alert.
    manager.broadcast(RepoCommand::SessionFlush);
    assert!(wait_until(Duration::from_secs(2), || {
        manager.snapshots_ordered()[0].status == RepoStatusKind::Synced
    }));
    manager.shutdown_and_join();

    assert!(
        git.calls().iter().any(|c| c == "push:origin/main"),
        "expected manual commit push on SessionFlush, calls: {:?}",
        git.calls()
    );
    assert!(
        notifier.0.lock().expect("alert lock").is_empty(),
        "already-committed assist repo must not emit false RemindDirty alerts"
    );
}

#[test]
fn w2_hot_reload_rechecks_repo_immediately_when_branch_is_fixed() {
    let git = Arc::new(MockGitPort::new(MockGitState {
        inspection: RepoInspection {
            path_exists: true,
            is_git_repo: true,
            current_branch: Some("develop".into()),
            detached_head: false,
            remotes: vec!["origin".into()],
            has_user_name: true,
            has_user_email: true,
        },
        ..Default::default()
    }));
    let git_clone = Arc::clone(&git);
    let factory: GitFactory = Arc::new(move |_, _| Arc::clone(&git_clone) as Arc<dyn GitPort>);

    let initial = AppConfig {
        general: GeneralConfig::default(),
        safety: SafetyConfig::default(),
        repos: vec![default_repo()],
    };
    let manager = RepoManager::start(
        &initial,
        factory,
        Arc::new(MemoryStateStore::new(AppStateLedger::default())),
        Arc::new(NoopWake),
    );
    assert!(wait_until(Duration::from_secs(2), || {
        manager.snapshots_ordered()[0].status == RepoStatusKind::NotReady
    }));

    // Fix target branch to match actual branch -> hot reload must immediately re-probe to Synced.
    let updated = AppConfig {
        repos: vec![RepoConfig {
            branch: "develop".into(),
            ..default_repo()
        }],
        ..initial
    };
    manager.reload_config(&updated);
    assert!(wait_until(Duration::from_secs(2), || {
        manager.snapshots_ordered()[0].status == RepoStatusKind::Synced
    }));
    manager.shutdown_and_join();
}

struct ConfigurableFetchFailGit {
    inner: MockGitPort,
    fetch_error: Option<GitError>,
    backup_push_fails: bool,
}

impl GitPort for ConfigurableFetchFailGit {
    fn inspect(&self) -> Result<RepoInspection, GitError> {
        self.inner.inspect()
    }
    fn is_in_broken_git_state(&self) -> bool {
        self.inner.is_in_broken_git_state()
    }
    fn status(&self) -> Result<WorkingTreeChanges, GitError> {
        self.inner.status()
    }
    fn measure_file_sizes(&self, rel_paths: &[String]) -> Vec<FileSizeInfo> {
        self.inner.measure_file_sizes(rel_paths)
    }
    fn stage_all_and_commit(&self, message: &str) -> Result<bool, GitError> {
        self.inner.stage_all_and_commit(message)
    }
    fn fetch(&self, remote: &str) -> Result<(), GitError> {
        if let Some(err) = &self.fetch_error {
            return match err {
                GitError::Timeout { args, timeout_secs } => Err(GitError::Timeout {
                    args: args.clone(),
                    timeout_secs: *timeout_secs,
                }),
                GitError::CommandFailed { args, code, stderr } => Err(GitError::CommandFailed {
                    args: args.clone(),
                    code: *code,
                    stderr: stderr.clone(),
                }),
                GitError::NotFound(m) => Err(GitError::NotFound(m.clone())),
                GitError::SpawnFailed(m) => Err(GitError::SpawnFailed(m.clone())),
            };
        }
        self.inner.fetch(remote)
    }
    fn has_local_commits(&self) -> Result<bool, GitError> {
        self.inner.has_local_commits()
    }
    fn remote_branch_exists(&self, remote: &str, branch: &str) -> Result<bool, GitError> {
        self.inner.remote_branch_exists(remote, branch)
    }
    fn divergence(&self, remote: &str, branch: &str) -> Result<BranchDivergence, GitError> {
        self.inner.divergence(remote, branch)
    }
    fn merge_ff_only(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        self.inner.merge_ff_only(remote, branch)
    }
    fn rebase_onto_remote(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        self.inner.rebase_onto_remote(remote, branch)
    }
    fn rebase_abort(&self) -> Result<(), GitError> {
        self.inner.rebase_abort()
    }
    fn push(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        self.inner.push(remote, branch)
    }
    fn push_set_upstream(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        self.inner.push_set_upstream(remote, branch)
    }
    fn push_conflict_backup_branch(
        &self,
        remote: &str,
        machine_name: &str,
    ) -> Result<String, GitError> {
        if self.backup_push_fails {
            return Err(GitError::Timeout {
                args: format!("push {remote} conflict"),
                timeout_secs: 30,
            });
        }
        self.inner.push_conflict_backup_branch(remote, machine_name)
    }
}

#[test]
fn w4_conflict_strategy_pause_and_backup_push_failure_behave_safely() {
    let safety = default_safety();

    // 1. ConflictStrategy::Pause aborts rebase cleanly without pushing any backup branch.
    let pause_git = MockGitPort::new(MockGitState {
        divergence: Some(BranchDivergence {
            ahead: 1,
            behind: 1,
        }),
        rebase_conflicts: true,
        ..Default::default()
    });
    let pause_repo = RepoConfig {
        conflict_strategy: ConflictStrategy::Pause,
        ..default_repo()
    };
    let pause_out = execute_linear_sync(&pause_git, &make_ctx(&pause_repo, &safety, false));
    assert_eq!(pause_out.status, RepoStatusKind::Conflict);
    assert!(pause_out.should_pause);
    assert!(pause_out.working_tree_clean);
    assert_eq!(
        pause_git.calls(),
        vec!["fetch:origin", "rebase_onto:origin/main", "rebase_abort"]
    );

    // 2. BackupBranch push failure still leaves working tree clean and pauses auto-sync.
    let backup_fail_git = ConfigurableFetchFailGit {
        inner: MockGitPort::new(MockGitState {
            divergence: Some(BranchDivergence {
                ahead: 1,
                behind: 1,
            }),
            rebase_conflicts: true,
            ..Default::default()
        }),
        fetch_error: None,
        backup_push_fails: true,
    };
    let backup_repo = default_repo();
    let backup_out = execute_linear_sync(&backup_fail_git, &make_ctx(&backup_repo, &safety, false));
    assert_eq!(backup_out.status, RepoStatusKind::Conflict);
    assert!(backup_out.should_pause);
    assert!(backup_out.working_tree_clean);
    assert!(backup_out.detail.contains("备份分支推送失败"));
}

#[test]
fn w4_clean_offline_repo_avoids_offline_pending_and_permanent_auth_error_surfaces() {
    let repo = default_repo();
    let safety = default_safety();

    // Clean repo with 0 ahead commits and transient fetch timeout stays Synced (does not stall shutdown).
    let clean_offline = MockGitPort::new(MockGitState {
        fetch_fails: true,
        divergence: Some(BranchDivergence {
            ahead: 0,
            behind: 0,
        }),
        ..Default::default()
    });
    let clean_out = execute_linear_sync(&clean_offline, &make_ctx(&repo, &safety, false));
    assert_eq!(clean_out.status, RepoStatusKind::Synced);
    assert!(clean_out.working_tree_clean);

    // Permanent 403 / Authentication failed error surfaces `Error` with diagnostic detail.
    let auth_fail = ConfigurableFetchFailGit {
        inner: MockGitPort::new(MockGitState::default()),
        fetch_error: Some(GitError::CommandFailed {
            args: "fetch -- origin".into(),
            code: Some(128),
            stderr: "remote: Invalid username or token.\nfatal: Authentication failed for 'https://example.com/notes.git/'".into(),
        }),
        backup_push_fails: false,
    };
    let auth_out = execute_linear_sync(&auth_fail, &make_ctx(&repo, &safety, false));
    assert_eq!(auth_out.status, RepoStatusKind::Error);
    assert!(auth_out.detail.contains("Invalid username or token"));
}

#[test]
fn w4_config_validation_enforces_upper_bounds_and_rejects_bad_patterns_and_duplicate_slots() {
    let mut over_poll = AppConfig::default();
    over_poll.general.poll_interval_seconds = 90_000;
    assert!(over_poll.validate().is_err());

    let mut over_timeout = AppConfig::default();
    over_timeout.general.git_timeout_seconds = 601;
    assert!(over_timeout.validate().is_err());

    let mut blank_git_path = AppConfig::default();
    blank_git_path.general.git_path = Some(PathBuf::from("   "));
    assert!(blank_git_path.validate().is_err());

    let mut unc_git_path = AppConfig::default();
    unc_git_path.general.git_path = Some(PathBuf::from(r"\\evil-server\share\git.exe"));
    assert!(unc_git_path.validate().is_err());

    let mut wildcard_star = AppConfig::default();
    wildcard_star.safety.ignore_patterns = vec!["*".into()];
    assert!(wildcard_star.validate().is_err());

    let mut dup_pattern = AppConfig::default();
    dup_pattern.safety.ignore_patterns = vec!["*.tmp".into(), "*.TMP".into()];
    assert!(dup_pattern.validate().is_err());

    let dup_slots = AppConfig {
        repos: vec![RepoConfig {
            strategy: CommitStrategy::Scheduled,
            schedule_times: vec!["9:00".into(), "09:00".into()],
            ..default_repo()
        }],
        ..AppConfig::default()
    };
    assert!(dup_slots.validate().is_err());

    let plus_slot = AppConfig {
        repos: vec![RepoConfig {
            strategy: CommitStrategy::Scheduled,
            schedule_times: vec!["+09:00".into()],
            ..default_repo()
        }],
        ..AppConfig::default()
    };
    assert!(plus_slot.validate().is_err());
}
