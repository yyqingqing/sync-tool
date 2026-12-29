use crate::domain::error::GitError;
use crate::domain::model::{BranchDivergence, FileSizeInfo, WorkingTreeChanges};

/// Outbound port abstracting all Git repository operations (implemented by `infra::git_cli`).
pub trait GitPort: Send + Sync {
    fn repo_exists(&self) -> bool;
    fn is_in_broken_git_state(&self) -> bool;
    fn status(&self) -> Result<WorkingTreeChanges, GitError>;
    fn measure_file_sizes(&self, rel_paths: &[String]) -> Vec<FileSizeInfo>;
    fn stage_all_and_commit(&self, message: &str) -> Result<(), GitError>;
    fn fetch(&self, remote: &str) -> Result<(), GitError>;
    fn divergence(&self, remote: &str, branch: &str) -> Result<BranchDivergence, GitError>;
    fn pull_ff_only(&self, remote: &str, branch: &str) -> Result<(), GitError>;
    fn pull_rebase(&self, remote: &str, branch: &str) -> Result<(), GitError>;
    fn rebase_abort(&self) -> Result<(), GitError>;
    fn push(&self, remote: &str, branch: &str) -> Result<(), GitError>;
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
