use std::path::PathBuf;
use std::sync::Mutex;

use sync_tool::app::config::RepoConfig;
use sync_tool::app::sync_service::execute_linear_sync;
use sync_tool::domain::error::GitError;
use sync_tool::domain::model::{
    BranchDivergence, CommitStrategy, ConflictStrategy, FileSizeInfo, RepoStatusKind,
    WorkingTreeChanges,
};
use sync_tool::domain::ports::GitPort;
use sync_tool::domain::safety::SafetyRules;

#[derive(Default)]
struct MockGitState {
    repo_exists: bool,
    broken_state: bool,
    changes: WorkingTreeChanges,
    file_sizes: Vec<FileSizeInfo>,
    fetch_fails: bool,
    divergence: Option<BranchDivergence>,
    rebase_conflicts: bool,
    calls: Vec<String>,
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
    fn repo_exists(&self) -> bool {
        self.state.lock().expect("mock lock").repo_exists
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

    fn stage_all_and_commit(&self, message: &str) -> Result<(), GitError> {
        let mut st = self.state.lock().expect("mock lock");
        st.calls
            .push(format!("commit:{}", message.lines().next().unwrap_or("")));
        st.changes = WorkingTreeChanges::default();
        Ok(())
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

    fn pull_ff_only(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        self.state
            .lock()
            .expect("mock lock")
            .calls
            .push(format!("pull_ff:{remote}/{branch}"));
        Ok(())
    }

    fn pull_rebase(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        let mut st = self.state.lock().expect("mock lock");
        st.calls.push(format!("pull_rebase:{remote}/{branch}"));
        if st.rebase_conflicts {
            return Err(GitError::CommandFailed {
                args: "pull --rebase".into(),
                code: Some(1),
                stderr: "CONFLICT".into(),
            });
        }
        Ok(())
    }

    fn rebase_abort(&self) -> Result<(), GitError> {
        self.state
            .lock()
            .expect("mock lock")
            .calls
            .push("rebase_abort".into());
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
    }
}

fn default_safety() -> SafetyRules {
    SafetyRules {
        max_file_size_mb: 50,
        max_delete_count_per_commit: 10,
    }
}

#[test]
fn commit_first_and_push_on_clean_session_sync() {
    let git = MockGitPort::new(MockGitState {
        repo_exists: true,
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

    let outcome = execute_linear_sync(&git, &default_repo(), &default_safety(), "HomePC", true);
    assert_eq!(outcome.status, RepoStatusKind::Synced);
    assert!(outcome.working_tree_clean);
    assert!(!outcome.should_pause);
    assert_eq!(
        git.calls(),
        vec![
            "commit:sync(HomePC): 更新 笔记.md",
            "fetch:origin",
            "push:origin/main",
        ]
    );
}

#[test]
fn rebase_conflict_aborts_and_pushes_backup_branch() {
    let git = MockGitPort::new(MockGitState {
        repo_exists: true,
        divergence: Some(BranchDivergence {
            ahead: 1,
            behind: 1,
        }),
        rebase_conflicts: true,
        ..Default::default()
    });

    let outcome = execute_linear_sync(&git, &default_repo(), &default_safety(), "HomePC", false);
    assert_eq!(outcome.status, RepoStatusKind::Conflict);
    assert!(outcome.should_pause);
    assert_eq!(
        git.calls(),
        vec![
            "fetch:origin",
            "pull_rebase:origin/main",
            "rebase_abort",
            "backup:origin/conflict/HomePC-20261229-150000",
        ]
    );
}

#[test]
fn safety_fuse_trips_and_pauses_without_committing() {
    let git = MockGitPort::new(MockGitState {
        repo_exists: true,
        changes: WorkingTreeChanges {
            deleted: (0..12).map(|i| format!("file_{i}.md")).collect(),
            ..Default::default()
        },
        ..Default::default()
    });

    let outcome = execute_linear_sync(&git, &default_repo(), &default_safety(), "HomePC", true);
    assert_eq!(outcome.status, RepoStatusKind::FuseTripped);
    assert!(outcome.should_pause);
    assert!(git.calls().is_empty());
}

#[test]
fn fetch_timeout_degrades_to_offline_pending_after_local_commit() {
    let git = MockGitPort::new(MockGitState {
        repo_exists: true,
        changes: WorkingTreeChanges {
            added: vec!["离线笔记.md".into()],
            ..Default::default()
        },
        fetch_fails: true,
        ..Default::default()
    });

    let outcome = execute_linear_sync(&git, &default_repo(), &default_safety(), "HomePC", true);
    assert_eq!(outcome.status, RepoStatusKind::OfflinePending);
    assert!(outcome.working_tree_clean);
    assert_eq!(
        git.calls(),
        vec!["commit:sync(HomePC): 新增 离线笔记.md", "fetch:origin"]
    );
}
