use crate::domain::error::{GitError, StateStoreError};
use crate::domain::model::{
    AppStateLedger, BranchDivergence, FileSizeInfo, RepoInspection, UserAlert, WorkingTreeChanges,
};

/// Outbound port abstracting all Git repository operations (implemented by `infra::git_cli`).
pub trait GitPort: Send + Sync {
    fn inspect(&self) -> Result<RepoInspection, GitError>;
    fn is_in_broken_git_state(&self) -> bool;
    fn status(&self) -> Result<WorkingTreeChanges, GitError>;
    fn measure_file_sizes(&self, rel_paths: &[String]) -> Vec<FileSizeInfo>;
    /// Stage all working-tree changes and commit; returns `Ok(true)` if a commit was created,
    /// or `Ok(false)` if staging produced an empty diff (e.g. dirty submodule or reverted file).
    fn stage_all_and_commit(&self, message: &str) -> Result<bool, GitError>;
    fn fetch(&self, remote: &str) -> Result<(), GitError>;
    fn has_local_commits(&self) -> Result<bool, GitError>;
    fn remote_branch_exists(&self, remote: &str, branch: &str) -> Result<bool, GitError>;
    fn divergence(&self, remote: &str, branch: &str) -> Result<BranchDivergence, GitError>;
    fn merge_ff_only(&self, remote: &str, branch: &str) -> Result<(), GitError>;
    fn rebase_onto_remote(&self, remote: &str, branch: &str) -> Result<(), GitError>;
    fn rebase_abort(&self) -> Result<(), GitError>;
    fn push(&self, remote: &str, branch: &str) -> Result<(), GitError>;
    fn push_set_upstream(&self, remote: &str, branch: &str) -> Result<(), GitError>;
    fn push_conflict_backup_branch(
        &self,
        remote: &str,
        machine_name: &str,
    ) -> Result<String, GitError>;
}

/// Outbound port used by background workers to wake the native UI thread without polling.
pub trait UiWakePort: Send + Sync {
    fn post_refresh(&self);
}

/// Outbound port persisting cross-restart per-repository state (`state.toml`).
pub trait StateStorePort: Send + Sync {
    fn load(&self) -> Result<AppStateLedger, StateStoreError>;
    fn save(&self, ledger: &AppStateLedger) -> Result<(), StateStoreError>;
}

/// Outbound port delivering high-signal user notifications without coupling `app` to OS/Tauri APIs.
pub trait NotificationPort: Send + Sync {
    fn notify(&self, alert: &UserAlert);
    fn clear_repo_alert(&self, repo: &str);
}

/// No-op notification adapter used by tests and headless invocations.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopNotificationPort;

impl NotificationPort for NoopNotificationPort {
    fn notify(&self, _alert: &UserAlert) {}
    fn clear_repo_alert(&self, _repo: &str) {}
}
