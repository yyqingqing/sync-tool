use tracing::{error, info, warn};

use crate::app::config::RepoConfig;
use crate::domain::model::{ConflictStrategy, RepoStatusKind};
use crate::domain::ports::GitPort;
use crate::domain::safety::{SafetyRules, evaluate_safety};

/// Result of one serial Commit-First linear sync execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncOutcome {
    pub status: RepoStatusKind,
    pub detail: String,
    pub working_tree_clean: bool,
    pub should_pause: bool,
}

impl SyncOutcome {
    fn ok(status: RepoStatusKind, detail: impl Into<String>, working_tree_clean: bool) -> Self {
        Self {
            status,
            detail: detail.into(),
            working_tree_clean,
            should_pause: false,
        }
    }

    fn paused(status: RepoStatusKind, detail: impl Into<String>, working_tree_clean: bool) -> Self {
        Self {
            status,
            detail: detail.into(),
            working_tree_clean,
            should_pause: true,
        }
    }
}

/// Pure application use-case orchestrating Commit-First, strictly linear Git synchronization.
/// Never produces merge commits and never rewrites already-pushed history.
pub fn execute_linear_sync(
    git: &dyn GitPort,
    repo: &RepoConfig,
    safety: &SafetyRules,
    machine_name: &str,
    allow_auto_commit: bool,
) -> SyncOutcome {
    if !git.repo_exists() {
        error!(repo = %repo.name, path = %repo.path.display(), "仓库目录不存在");
        return SyncOutcome::ok(RepoStatusKind::Error, "仓库路径不存在", false);
    }

    if git.is_in_broken_git_state() {
        warn!(repo = %repo.name, "仓库处于未完成的 MERGE/REBASE 状态，跳过自动同步");
        return SyncOutcome::ok(
            RepoStatusKind::Conflict,
            "仓库处于未完成合并/变基状态，请人工处理",
            false,
        );
    }

    // Step 1: Inspect working tree.
    let changes = match git.status() {
        Ok(c) => c,
        Err(e) => {
            error!(repo = %repo.name, error = %e, "读取 git status 失败");
            return SyncOutcome::ok(RepoStatusKind::Error, format!("读取状态失败: {e}"), false);
        }
    };

    let mut working_tree_dirty = !changes.is_empty();

    // Step 2: Commit-First (only when strategy permits auto-commit).
    if working_tree_dirty && allow_auto_commit {
        let content_paths = changes.changed_content_paths();
        let file_sizes = git.measure_file_sizes(&content_paths);
        if let Err(violation) = evaluate_safety(&changes, &file_sizes, safety) {
            let reason = violation.to_string();
            warn!(repo = %repo.name, reason = %reason, "安全熔断触发，已暂停该仓库");
            return SyncOutcome::paused(RepoStatusKind::FuseTripped, reason, false);
        }

        let msg = changes.build_commit_message(machine_name);
        match git.stage_all_and_commit(&msg) {
            Ok(()) => {
                info!(repo = %repo.name, count = changes.total_count(), "已完成本地汇总提交");
                working_tree_dirty = false;
            }
            Err(e) => {
                error!(repo = %repo.name, error = %e, "本地提交失败");
                return SyncOutcome::ok(RepoStatusKind::Error, format!("本地提交失败: {e}"), false);
            }
        }
    }

    let working_tree_clean = !working_tree_dirty;

    // Step 3: Fetch remote with timeout.
    if let Err(e) = git.fetch(&repo.remote) {
        warn!(repo = %repo.name, error = %e, "fetch 失败或超时，进入离线待补推状态");
        return SyncOutcome::ok(
            RepoStatusKind::OfflinePending,
            "网络不可用或超时，恢复后自动补推",
            working_tree_clean,
        );
    }

    // Step 4: Compare local HEAD vs remote/branch.
    let div = match git.divergence(&repo.remote, &repo.branch) {
        Ok(d) => d,
        Err(e) => {
            warn!(repo = %repo.name, error = %e, "计算分支差异失败");
            return SyncOutcome::ok(
                RepoStatusKind::Error,
                format!("分支对比失败: {e}"),
                working_tree_clean,
            );
        }
    };

    match (div.ahead, div.behind) {
        (0, 0) => {
            if working_tree_dirty {
                SyncOutcome::ok(RepoStatusKind::Dirty, "远端一致，本地有未提交改动", false)
            } else {
                SyncOutcome::ok(RepoStatusKind::Synced, "已是最新", true)
            }
        }
        (ahead, 0) if ahead > 0 => push_and_build_outcome(git, repo, working_tree_dirty),
        (0, behind) if behind > 0 => {
            if working_tree_dirty {
                info!(repo = %repo.name, behind, "远端领先但本地有未提交改动，暂缓快进拉取");
                SyncOutcome::ok(
                    RepoStatusKind::Dirty,
                    format!("远端领先 {behind} 条，待提交窗口统一同步"),
                    false,
                )
            } else {
                match git.pull_ff_only(&repo.remote, &repo.branch) {
                    Ok(()) => {
                        info!(repo = %repo.name, behind, "快进拉取成功");
                        SyncOutcome::ok(
                            RepoStatusKind::Synced,
                            format!("已快进拉取 {behind} 条更新"),
                            true,
                        )
                    }
                    Err(e) => {
                        error!(repo = %repo.name, error = %e, "快进拉取失败");
                        SyncOutcome::ok(RepoStatusKind::Error, format!("拉取失败: {e}"), true)
                    }
                }
            }
        }
        (ahead, behind) => {
            if working_tree_dirty {
                return SyncOutcome::ok(
                    RepoStatusKind::Dirty,
                    format!("本地领先 {ahead} / 落后 {behind}，待提交后线性变基"),
                    false,
                );
            }

            // Strictly linear history: rebase instead of merge.
            match git.pull_rebase(&repo.remote, &repo.branch) {
                Ok(()) => {
                    info!(repo = %repo.name, ahead, behind, "线性 rebase 成功，准备推送");
                    push_and_build_outcome(git, repo, false)
                }
                Err(e) => {
                    warn!(repo = %repo.name, error = %e, "rebase 发生冲突，立即中止并还原现场");
                    let _ = git.rebase_abort();
                    handle_conflict(git, repo, machine_name)
                }
            }
        }
    }
}

fn push_and_build_outcome(
    git: &dyn GitPort,
    repo: &RepoConfig,
    working_tree_dirty: bool,
) -> SyncOutcome {
    match git.push(&repo.remote, &repo.branch) {
        Ok(()) => {
            info!(repo = %repo.name, "推送成功");
            if working_tree_dirty {
                SyncOutcome::ok(RepoStatusKind::Dirty, "已推送提交，工作区仍有新改动", false)
            } else {
                SyncOutcome::ok(RepoStatusKind::Synced, "已同步至远端", true)
            }
        }
        Err(e) => {
            warn!(repo = %repo.name, error = %e, "push 失败，留待下次巡检补推");
            SyncOutcome::ok(
                RepoStatusKind::OfflinePending,
                "推送失败或超时，稍后自动重试",
                !working_tree_dirty,
            )
        }
    }
}

fn handle_conflict(git: &dyn GitPort, repo: &RepoConfig, machine_name: &str) -> SyncOutcome {
    match repo.conflict_strategy {
        ConflictStrategy::BackupBranch => {
            match git.push_conflict_backup_branch(&repo.remote, machine_name) {
                Ok(branch) => {
                    warn!(repo = %repo.name, backup_branch = %branch, "冲突已备份至独立分支");
                    SyncOutcome::paused(
                        RepoStatusKind::Conflict,
                        format!("冲突已还原并备份至分支 {branch}（已暂停自动同步）"),
                        true,
                    )
                }
                Err(e) => {
                    error!(repo = %repo.name, error = %e, "推送冲突备份分支失败");
                    SyncOutcome::paused(
                        RepoStatusKind::Conflict,
                        "冲突已还原，但备份分支推送失败（已暂停）",
                        true,
                    )
                }
            }
        }
        ConflictStrategy::Pause => SyncOutcome::paused(
            RepoStatusKind::Conflict,
            "检测到同处冲突，已还原干净现场并暂停同步",
            true,
        ),
    }
}
