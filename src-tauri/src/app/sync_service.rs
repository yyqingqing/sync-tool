use tracing::{error, info, warn};

use crate::app::config::RepoConfig;
use crate::domain::error::GitError;
use crate::domain::model::{
    CommitMessageOptions, CommitStrategy, ConflictStrategy, GitNotReadyReason, RepoStatusKind,
    evaluate_readiness,
};
use crate::domain::ports::GitPort;
use crate::domain::safety::{SafetyRules, evaluate_safety};
use crate::domain::strategy::ClockSnapshot;

/// Input parameters bundled for one linear sync execution.
#[derive(Debug, Clone)]
pub struct SyncContext<'a> {
    pub repo: &'a RepoConfig,
    pub safety: &'a SafetyRules,
    pub machine_name: &'a str,
    pub commit_template: Option<&'a str>,
    pub include_commit_body: bool,
    pub clock: ClockSnapshot,
    pub allow_auto_commit: bool,
}

/// Result of one serial Commit-First linear sync execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncOutcome {
    pub status: RepoStatusKind,
    pub detail: String,
    pub working_tree_clean: bool,
    pub should_pause: bool,
    pub committed: bool,
}

impl SyncOutcome {
    fn ok(
        status: RepoStatusKind,
        detail: impl Into<String>,
        working_tree_clean: bool,
        committed: bool,
    ) -> Self {
        Self {
            status,
            detail: detail.into(),
            working_tree_clean,
            should_pause: false,
            committed,
        }
    }

    fn paused(
        status: RepoStatusKind,
        detail: impl Into<String>,
        working_tree_clean: bool,
        committed: bool,
    ) -> Self {
        Self {
            status,
            detail: detail.into(),
            working_tree_clean,
            should_pause: true,
            committed,
        }
    }
}

/// Pure application use-case orchestrating `gitReady`, Commit-First, and strictly linear sync.
/// Never produces merge commits and never rewrites already-pushed history.
pub fn execute_linear_sync(git: &dyn GitPort, ctx: &SyncContext<'_>) -> SyncOutcome {
    if let Some(early) = check_git_ready(git, ctx) {
        return early;
    }

    // Step 1: Inspect working tree.
    let changes = match git.status() {
        Ok(c) => c,
        Err(e) => {
            error!(repo = %ctx.repo.name, error = %e, "读取 git status 失败");
            return SyncOutcome::ok(
                RepoStatusKind::Error,
                format!("读取状态失败: {e}"),
                false,
                false,
            );
        }
    };

    if changes.has_unmerged() {
        warn!(
            repo = %ctx.repo.name,
            count = changes.unmerged.len(),
            "工作区存在未合并冲突文件，跳过自动同步以防提交冲突标记"
        );
        return SyncOutcome::ok(
            RepoStatusKind::Conflict,
            format!(
                "工作区存在 {} 个未合并冲突文件，请先人工解决冲突",
                changes.unmerged.len()
            ),
            false,
            false,
        );
    }

    let mut working_tree_dirty = !changes.is_empty();
    let mut committed = false;

    // Step 2: Commit-First (only when strategy permits auto-commit).
    if working_tree_dirty && ctx.allow_auto_commit {
        match commit_local_changes(git, ctx, &changes) {
            Ok(true) => {
                working_tree_dirty = false;
                committed = true;
            }
            Ok(false) => {
                // Staging yielded no commit diff (e.g., dirty submodule or file reverted to HEAD).
                info!(repo = %ctx.repo.name, "暂存后无有效提交差异，跳过空提交");
                working_tree_dirty = git.status().is_ok_and(|c| !c.is_empty());
            }
            Err(outcome) => return outcome,
        }
    }

    let working_tree_clean = !working_tree_dirty;

    // Step 3: Fetch remote with timeout.
    if let Err(e) = git.fetch(&ctx.repo.remote) {
        if is_permanent_remote_error(&e) {
            error!(repo = %ctx.repo.name, error = %e, "远端拉取失败（疑似鉴权或仓库地址错误）");
            return SyncOutcome::ok(
                RepoStatusKind::Error,
                format!("远端拉取失败: {}", summarize_remote_error(&e)),
                working_tree_clean,
                committed,
            );
        }
        let has_unpushed =
            has_unpushed_local_commits(git, &ctx.repo.remote, &ctx.repo.branch, committed);
        if has_unpushed {
            warn!(repo = %ctx.repo.name, error = %e, "fetch 失败或超时，存在本地待推提交，进入离线待补推状态");
            return SyncOutcome::ok(
                RepoStatusKind::OfflinePending,
                "网络不可用或超时，恢复后自动补推",
                working_tree_clean,
                committed,
            );
        }
        if working_tree_dirty {
            warn!(repo = %ctx.repo.name, error = %e, "fetch 失败或超时，工作区保留未提交改动");
            return SyncOutcome::ok(
                RepoStatusKind::Dirty,
                "离线状态，本地有未提交改动（网络恢复后同步）",
                false,
                committed,
            );
        }
        warn!(repo = %ctx.repo.name, error = %e, "fetch 失败或超时，本地工作区干净且无待推提交");
        return SyncOutcome::ok(
            RepoStatusKind::Synced,
            "离线（本地工作区干净，恢复后自动拉取远端）",
            true,
            committed,
        );
    }

    // Step 4: Reconcile local HEAD with remote branch (including unborn/first-push repos).
    reconcile_with_remote(git, ctx, working_tree_dirty, committed)
}

fn check_git_ready(git: &dyn GitPort, ctx: &SyncContext<'_>) -> Option<SyncOutcome> {
    let inspection = match git.inspect() {
        Ok(info) => info,
        Err(GitError::NotFound(msg) | GitError::SpawnFailed(msg)) => {
            let reason = GitNotReadyReason::GitBinaryUnavailable { message: msg }.to_string();
            warn!(repo = %ctx.repo.name, reason = %reason, "gitReady 检查未通过");
            return Some(SyncOutcome::ok(
                RepoStatusKind::NotReady,
                reason,
                false,
                false,
            ));
        }
        Err(e) => {
            error!(repo = %ctx.repo.name, error = %e, "仓库就绪检查失败");
            return Some(SyncOutcome::ok(
                RepoStatusKind::Error,
                format!("仓库检查失败: {e}"),
                false,
                false,
            ));
        }
    };

    // Check broken MERGE/REBASE/CHERRY-PICK/REVERT states right after verifying repo root
    // and BEFORE evaluating `detached_head`, because an interrupted rebase detaches HEAD.
    if inspection.path_exists && inspection.is_git_repo && git.is_in_broken_git_state() {
        warn!(repo = %ctx.repo.name, "仓库处于未完成的 MERGE/REBASE 状态，跳过自动同步");
        return Some(SyncOutcome::ok(
            RepoStatusKind::Conflict,
            "仓库处于未完成合并/变基状态，请人工处理",
            false,
            false,
        ));
    }

    let require_identity = ctx.allow_auto_commit || ctx.repo.strategy != CommitStrategy::Assist;
    if let Err(reason) = evaluate_readiness(
        &inspection,
        &ctx.repo.remote,
        &ctx.repo.branch,
        require_identity,
    ) {
        let msg = reason.to_string();
        warn!(repo = %ctx.repo.name, reason = %msg, "gitReady 前置健康检查未通过");
        return Some(SyncOutcome::ok(RepoStatusKind::NotReady, msg, false, false));
    }

    None
}

fn commit_local_changes(
    git: &dyn GitPort,
    ctx: &SyncContext<'_>,
    changes: &crate::domain::model::WorkingTreeChanges,
) -> Result<bool, SyncOutcome> {
    let content_paths = changes.changed_content_paths();
    let file_sizes = git.measure_file_sizes(&content_paths);
    if let Err(violation) = evaluate_safety(changes, &file_sizes, ctx.safety) {
        let reason = violation.to_string();
        warn!(repo = %ctx.repo.name, reason = %reason, "安全熔断触发，已暂停该仓库");
        return Err(SyncOutcome::paused(
            RepoStatusKind::FuseTripped,
            reason,
            false,
            false,
        ));
    }

    let date = ctx.clock.date_string();
    let time = ctx.clock.time_string();
    let msg = changes.build_commit_message_with_options(&CommitMessageOptions {
        machine_name: ctx.machine_name,
        template: ctx.commit_template,
        include_body: ctx.include_commit_body,
        date: &date,
        time: &time,
    });
    match git.stage_all_and_commit(&msg) {
        Ok(true) => {
            info!(repo = %ctx.repo.name, count = changes.total_count(), "已完成本地汇总提交");
            Ok(true)
        }
        Ok(false) => Ok(false),
        Err(e) => {
            error!(repo = %ctx.repo.name, error = %e, "本地提交失败");
            Err(SyncOutcome::ok(
                RepoStatusKind::Error,
                format!("本地提交失败: {e}"),
                false,
                false,
            ))
        }
    }
}

fn reconcile_with_remote(
    git: &dyn GitPort,
    ctx: &SyncContext<'_>,
    working_tree_dirty: bool,
    committed: bool,
) -> SyncOutcome {
    let working_tree_clean = !working_tree_dirty;
    let remote_exists = match git.remote_branch_exists(&ctx.repo.remote, &ctx.repo.branch) {
        Ok(exists) => exists,
        Err(e) => {
            warn!(repo = %ctx.repo.name, error = %e, "检测远端分支失败");
            return SyncOutcome::ok(
                RepoStatusKind::Error,
                format!("检测远端分支失败: {e}"),
                working_tree_clean,
                committed,
            );
        }
    };
    let has_local = match git.has_local_commits() {
        Ok(v) => v,
        Err(e) => {
            warn!(repo = %ctx.repo.name, error = %e, "检测本地提交状态失败");
            return SyncOutcome::ok(
                RepoStatusKind::Error,
                format!("检测本地 HEAD 失败: {e}"),
                working_tree_clean,
                committed,
            );
        }
    };

    if !remote_exists {
        return handle_untracked_remote_branch(git, ctx, has_local, working_tree_dirty, committed);
    }

    if !has_local {
        return handle_unborn_local_with_remote(git, ctx, working_tree_dirty, committed);
    }

    let div = match git.divergence(&ctx.repo.remote, &ctx.repo.branch) {
        Ok(d) => d,
        Err(e) => {
            warn!(repo = %ctx.repo.name, error = %e, "计算分支差异失败");
            return SyncOutcome::ok(
                RepoStatusKind::Error,
                format!("分支对比失败: {e}"),
                working_tree_clean,
                committed,
            );
        }
    };

    match (div.ahead, div.behind) {
        (0, 0) => {
            if working_tree_dirty {
                SyncOutcome::ok(
                    RepoStatusKind::Dirty,
                    "远端一致，本地有未提交改动",
                    false,
                    committed,
                )
            } else {
                SyncOutcome::ok(RepoStatusKind::Synced, "已是最新", true, committed)
            }
        }
        (ahead, 0) if ahead > 0 => {
            push_and_build_outcome(git, ctx.repo, working_tree_dirty, committed)
        }
        (0, behind) if behind > 0 => {
            pull_ff_outcome(git, ctx.repo, behind, working_tree_dirty, committed)
        }
        (ahead, behind) => {
            if working_tree_dirty {
                return SyncOutcome::ok(
                    RepoStatusKind::Dirty,
                    format!("本地领先 {ahead} / 落后 {behind}，待提交后线性变基"),
                    false,
                    committed,
                );
            }

            // Strictly linear history: rebase onto already-fetched remote tracking ref (no second network call).
            match git.rebase_onto_remote(&ctx.repo.remote, &ctx.repo.branch) {
                Ok(()) => {
                    info!(repo = %ctx.repo.name, ahead, behind, "线性 rebase 成功，准备推送");
                    push_and_build_outcome(git, ctx.repo, false, committed)
                }
                Err(e) => {
                    if !git.is_in_broken_git_state() {
                        error!(repo = %ctx.repo.name, error = %e, "线性变基失败（非合并冲突）");
                        return SyncOutcome::ok(
                            RepoStatusKind::Error,
                            format!("线性变基失败: {e}"),
                            true,
                            committed,
                        );
                    }
                    warn!(repo = %ctx.repo.name, error = %e, "rebase 发生冲突，立即中止并还原现场");
                    let abort_res = git.rebase_abort();
                    if abort_res.is_err() || git.is_in_broken_git_state() {
                        error!(
                            repo = %ctx.repo.name,
                            abort_error = ?abort_res.err(),
                            "git rebase --abort 还原失败，暂停自动同步等待人工处理"
                        );
                        return SyncOutcome::paused(
                            RepoStatusKind::Conflict,
                            "变基冲突后自动还原失败，仓库仍处于变基状态，请手动执行 git rebase --abort（已暂停）",
                            false,
                            committed,
                        );
                    }
                    handle_conflict(git, ctx.repo, ctx.machine_name, committed)
                }
            }
        }
    }
}

fn handle_untracked_remote_branch(
    git: &dyn GitPort,
    ctx: &SyncContext<'_>,
    has_local: bool,
    working_tree_dirty: bool,
    committed: bool,
) -> SyncOutcome {
    if !has_local {
        return if working_tree_dirty {
            SyncOutcome::ok(
                RepoStatusKind::Dirty,
                "新仓库有未提交改动，等待提交窗口首次提交",
                false,
                committed,
            )
        } else {
            SyncOutcome::ok(
                RepoStatusKind::Synced,
                "空仓库，等待首次提交",
                true,
                committed,
            )
        };
    }

    match git.push_set_upstream(&ctx.repo.remote, &ctx.repo.branch) {
        Ok(()) => {
            info!(
                repo = %ctx.repo.name,
                remote = %ctx.repo.remote,
                branch = %ctx.repo.branch,
                "首次推送成功并已建立远端跟踪分支"
            );
            if working_tree_dirty {
                SyncOutcome::ok(
                    RepoStatusKind::Dirty,
                    format!(
                        "已首次推送至 {}/{}，工作区仍有新改动",
                        ctx.repo.remote, ctx.repo.branch
                    ),
                    false,
                    committed,
                )
            } else {
                SyncOutcome::ok(
                    RepoStatusKind::Synced,
                    format!(
                        "已首次推送并建立远端分支 {}/{}",
                        ctx.repo.remote, ctx.repo.branch
                    ),
                    true,
                    committed,
                )
            }
        }
        Err(e) => {
            if is_permanent_remote_error(&e) {
                error!(repo = %ctx.repo.name, error = %e, "首次 push -u 因远端权限/配置错误失败");
                return SyncOutcome::ok(
                    RepoStatusKind::Error,
                    format!("首次推送失败: {}", summarize_remote_error(&e)),
                    !working_tree_dirty,
                    committed,
                );
            }
            warn!(repo = %ctx.repo.name, error = %e, "首次 push -u 失败，稍后自动重试");
            SyncOutcome::ok(
                RepoStatusKind::OfflinePending,
                "首次推送失败或超时，稍后自动重试",
                !working_tree_dirty,
                committed,
            )
        }
    }
}

fn handle_unborn_local_with_remote(
    git: &dyn GitPort,
    ctx: &SyncContext<'_>,
    working_tree_dirty: bool,
    committed: bool,
) -> SyncOutcome {
    if working_tree_dirty {
        return SyncOutcome::ok(
            RepoStatusKind::Dirty,
            "远端已有历史但本地尚有未提交改动，暂缓拉取",
            false,
            committed,
        );
    }
    match git.merge_ff_only(&ctx.repo.remote, &ctx.repo.branch) {
        Ok(()) => SyncOutcome::ok(
            RepoStatusKind::Synced,
            "已拉取远端初始历史",
            true,
            committed,
        ),
        Err(e) => {
            error!(repo = %ctx.repo.name, error = %e, "拉取远端初始历史失败");
            SyncOutcome::ok(
                RepoStatusKind::Error,
                format!("拉取失败: {e}"),
                true,
                committed,
            )
        }
    }
}

fn pull_ff_outcome(
    git: &dyn GitPort,
    repo: &RepoConfig,
    behind: usize,
    working_tree_dirty: bool,
    committed: bool,
) -> SyncOutcome {
    if working_tree_dirty {
        info!(repo = %repo.name, behind, "远端领先但本地有未提交改动，暂缓快进拉取");
        return SyncOutcome::ok(
            RepoStatusKind::Dirty,
            format!("远端领先 {behind} 条，待提交窗口统一同步"),
            false,
            committed,
        );
    }
    match git.merge_ff_only(&repo.remote, &repo.branch) {
        Ok(()) => {
            info!(repo = %repo.name, behind, "快进拉取成功");
            SyncOutcome::ok(
                RepoStatusKind::Synced,
                format!("已快进拉取 {behind} 条更新"),
                true,
                committed,
            )
        }
        Err(e) => {
            error!(repo = %repo.name, error = %e, "快进拉取失败");
            SyncOutcome::ok(
                RepoStatusKind::Error,
                format!("拉取失败: {e}"),
                true,
                committed,
            )
        }
    }
}

fn push_and_build_outcome(
    git: &dyn GitPort,
    repo: &RepoConfig,
    working_tree_dirty: bool,
    committed: bool,
) -> SyncOutcome {
    match git.push(&repo.remote, &repo.branch) {
        Ok(()) => {
            info!(repo = %repo.name, "推送成功");
            if working_tree_dirty {
                SyncOutcome::ok(
                    RepoStatusKind::Dirty,
                    "已推送提交，工作区仍有新改动",
                    false,
                    committed,
                )
            } else {
                SyncOutcome::ok(RepoStatusKind::Synced, "已同步至远端", true, committed)
            }
        }
        Err(e) => {
            if is_permanent_remote_error(&e) {
                error!(repo = %repo.name, error = %e, "push 因远端权限/配置错误失败");
                return SyncOutcome::ok(
                    RepoStatusKind::Error,
                    format!("推送失败: {}", summarize_remote_error(&e)),
                    !working_tree_dirty,
                    committed,
                );
            }
            warn!(repo = %repo.name, error = %e, "push 失败，留待下次巡检补推");
            SyncOutcome::ok(
                RepoStatusKind::OfflinePending,
                "推送失败或超时，稍后自动重试",
                !working_tree_dirty,
                committed,
            )
        }
    }
}

fn handle_conflict(
    git: &dyn GitPort,
    repo: &RepoConfig,
    machine_name: &str,
    committed: bool,
) -> SyncOutcome {
    match repo.conflict_strategy {
        ConflictStrategy::BackupBranch => {
            match git.push_conflict_backup_branch(&repo.remote, machine_name) {
                Ok(branch) => {
                    warn!(repo = %repo.name, backup_branch = %branch, "冲突已备份至独立分支");
                    SyncOutcome::paused(
                        RepoStatusKind::Conflict,
                        format!("冲突已还原并备份至分支 {branch}（已暂停自动同步）"),
                        true,
                        committed,
                    )
                }
                Err(e) => {
                    error!(repo = %repo.name, error = %e, "推送冲突备份分支失败");
                    SyncOutcome::paused(
                        RepoStatusKind::Conflict,
                        "冲突已还原，但备份分支推送失败（已暂停）",
                        true,
                        committed,
                    )
                }
            }
        }
        ConflictStrategy::Pause => SyncOutcome::paused(
            RepoStatusKind::Conflict,
            "检测到同处冲突，已还原干净现场并暂停同步",
            true,
            committed,
        ),
    }
}

fn has_unpushed_local_commits(
    git: &dyn GitPort,
    remote: &str,
    branch: &str,
    committed: bool,
) -> bool {
    if committed {
        return true;
    }
    if !git.has_local_commits().unwrap_or(false) {
        return false;
    }
    match git.remote_branch_exists(remote, branch) {
        Ok(false) => true,
        Ok(true) => git
            .divergence(remote, branch)
            .is_ok_and(|div| div.ahead > 0),
        Err(_) => false,
    }
}

fn is_permanent_remote_error(err: &GitError) -> bool {
    match err {
        GitError::Timeout { .. } => false,
        GitError::NotFound(_) | GitError::SpawnFailed(_) => true,
        GitError::CommandFailed { stderr, .. } => {
            let lower = stderr.to_ascii_lowercase();
            [
                "authentication failed",
                "could not read username",
                "could not read password",
                "permission denied (publickey)",
                "host key verification failed",
                "invalid username or token",
                "support for password authentication was removed",
                "returned error: 401",
                "returned error: 403",
                "returned error: 404",
                "repository not found",
            ]
            .iter()
            .any(|needle| lower.contains(needle))
        }
    }
}

fn summarize_remote_error(err: &GitError) -> String {
    let raw = match err {
        GitError::CommandFailed { stderr, .. } if !stderr.trim().is_empty() => stderr
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("请检查凭据或远端仓库权限")
            .to_string(),
        other => other.to_string(),
    };
    const MAX_CHARS: usize = 160;
    let mut chars = raw.chars();
    let truncated: String = chars.by_ref().take(MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{truncated}…")
    } else {
        truncated
    }
}
