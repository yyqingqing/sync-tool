use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// Supported linear, non-bloating commit strategies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CommitStrategy {
    /// 停笔打包: commit after idle window, max session duration, lock/shutdown, or manual sync.
    #[default]
    Session,
    /// 定点打卡: commit only at scheduled `HH:MM` slots or before shutdown / manual sync.
    Scheduled,
    /// 只帮拉推不代提交: never auto-commit; auto-pull remote, auto-push manual commits, remind when dirty.
    Assist,
}

impl CommitStrategy {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Session => "停笔打包",
            Self::Scheduled => "定点打卡",
            Self::Assist => "只拉推不代提交",
        }
    }
}

/// Conflict fallback policy after `git rebase --abort` restores a clean working tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ConflictStrategy {
    /// Push local commits to `conflict/<host>-<ts>` so no edits are lost while `main` stays clean.
    #[default]
    BackupBranch,
    /// Pause auto-sync on this repo until resolved manually.
    Pause,
}

/// High-level observable status for each managed repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoStatusKind {
    Synced,
    Dirty,
    Syncing,
    OfflinePending,
    Conflict,
    FuseTripped,
    NotReady,
    Paused,
    Error,
}

impl RepoStatusKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Synced => "已同步",
            Self::Dirty => "有未提交改动",
            Self::Syncing => "同步中...",
            Self::OfflinePending => "离线待补推",
            Self::Conflict => "存在冲突",
            Self::FuseTripped => "安全熔断暂停",
            Self::NotReady => "未就绪",
            Self::Paused => "已暂停",
            Self::Error => "同步异常",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct RepoStatusSnapshot {
    pub name: String,
    pub path: String,
    pub remote: String,
    pub branch: String,
    pub strategy: CommitStrategy,
    pub strategy_label: String,
    pub status: RepoStatusKind,
    pub paused: bool,
    pub detail: String,
    pub last_sync_at: Option<String>,
}

/// Structural probe result of a local directory used by `gitReady` checks and UI folder picker.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct RepoInspection {
    pub path_exists: bool,
    pub is_git_repo: bool,
    pub current_branch: Option<String>,
    pub detached_head: bool,
    pub remotes: Vec<String>,
    pub has_user_name: bool,
    pub has_user_email: bool,
}

/// Actionable reasons why a repository failed `gitReady` pre-flight validation.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitNotReadyReason {
    PathMissing,
    GitBinaryUnavailable {
        message: String,
    },
    NotAGitRepository,
    DetachedHead,
    BranchMismatch {
        expected: String,
        actual: String,
    },
    RemoteMissing {
        remote: String,
    },
    MissingGitIdentity {
        missing_name: bool,
        missing_email: bool,
    },
}

impl fmt::Display for GitNotReadyReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PathMissing => write!(f, "仓库路径不存在，请检查目录是否已移动或删除"),
            Self::GitBinaryUnavailable { message } => {
                write!(
                    f,
                    "无法调用 git.exe（{message}），请确认已安装 Git 或配置 git_path"
                )
            }
            Self::NotAGitRepository => write!(
                f,
                "目录不是有效的 Git 仓库，请先执行 git init 或选择正确目录"
            ),
            Self::DetachedHead => {
                write!(
                    f,
                    "仓库处于游离 HEAD（detached HEAD）状态，请先切回目标分支"
                )
            }
            Self::BranchMismatch { expected, actual } => write!(
                f,
                "当前检出分支为 {actual}，与配置目标分支 {expected} 不符（已跳过以保护当前分支）"
            ),
            Self::RemoteMissing { remote } => {
                write!(
                    f,
                    "未找到远端 {remote}，请先配置 git remote add {remote} <URL>"
                )
            }
            Self::MissingGitIdentity {
                missing_name,
                missing_email,
            } => {
                let missing = match (missing_name, missing_email) {
                    (true, true) => "user.name 和 user.email",
                    (true, false) => "user.name",
                    (false, true) => "user.email",
                    (false, false) => "Git 提交身份",
                };
                write!(
                    f,
                    "未配置 Git {missing}，请先执行 git config 配置后再启用自动提交"
                )
            }
        }
    }
}

/// Pure `gitReady` evaluator: strictly protects mismatched branches / detached HEAD.
pub fn evaluate_readiness(
    inspection: &RepoInspection,
    expected_remote: &str,
    expected_branch: &str,
    require_identity: bool,
) -> Result<(), GitNotReadyReason> {
    if !inspection.path_exists {
        return Err(GitNotReadyReason::PathMissing);
    }
    if !inspection.is_git_repo {
        return Err(GitNotReadyReason::NotAGitRepository);
    }
    if inspection.detached_head {
        return Err(GitNotReadyReason::DetachedHead);
    }
    match &inspection.current_branch {
        Some(actual) if actual != expected_branch => {
            return Err(GitNotReadyReason::BranchMismatch {
                expected: expected_branch.to_string(),
                actual: actual.clone(),
            });
        }
        None => return Err(GitNotReadyReason::DetachedHead),
        Some(_) => {}
    }
    if !inspection.remotes.iter().any(|r| r == expected_remote) {
        return Err(GitNotReadyReason::RemoteMissing {
            remote: expected_remote.to_string(),
        });
    }
    if require_identity && (!inspection.has_user_name || !inspection.has_user_email) {
        return Err(GitNotReadyReason::MissingGitIdentity {
            missing_name: !inspection.has_user_name,
            missing_email: !inspection.has_user_email,
        });
    }
    Ok(())
}

/// Per-repository state persisted across restarts in external `state.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct RepoPersistedState {
    #[serde(default)]
    pub last_auto_commit_at: Option<String>,
    #[serde(default)]
    pub last_scheduled_slot: Option<String>,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub pause_reason: Option<String>,
}

/// Cross-restart ledger persisted in `state.toml`
/// (defaults to `%APPDATA%\sync-tool\state.toml`, or co-located with custom `--config`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct AppStateLedger {
    #[serde(default)]
    pub repos: BTreeMap<String, RepoPersistedState>,
}

/// Structured in-memory log record exposed for live log views.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct LogEntry {
    pub timestamp: String,
    pub level: String,
    pub target: String,
    pub message: String,
}

/// High-signal user alert categories eligible for native OS notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    Conflict,
    FuseTripped,
    NotReady,
    Error,
    RemindDirty,
}

/// Domain notification payload dispatched through `NotificationPort`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserAlert {
    pub repo: String,
    pub kind: AlertKind,
    pub title: String,
    pub body: String,
}

/// Measured file size passed from infrastructure into pure domain safety checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSizeInfo {
    pub rel_path: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BranchDivergence {
    pub ahead: usize,
    pub behind: usize,
}

/// Formatting options for customizable commit messages.
#[derive(Debug, Clone, Copy)]
pub struct CommitMessageOptions<'a> {
    pub machine_name: &'a str,
    pub template: Option<&'a str>,
    pub include_body: bool,
    pub date: &'a str,
    pub time: &'a str,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkingTreeChanges {
    pub added: Vec<String>,
    pub modified: Vec<String>,
    pub deleted: Vec<String>,
    pub renamed: Vec<String>,
    /// Destination relative paths for renamed/copied files so safety size checks inspect them.
    pub renamed_target_paths: Vec<String>,
    /// Unmerged conflict index entries (`UU`, `AA`, `DD`, `AU`, `UA`, `DU`, `UD`).
    pub unmerged: Vec<String>,
}

impl WorkingTreeChanges {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty()
            && self.modified.is_empty()
            && self.deleted.is_empty()
            && self.renamed.is_empty()
            && self.unmerged.is_empty()
    }

    pub fn has_unmerged(&self) -> bool {
        !self.unmerged.is_empty()
    }

    pub fn total_count(&self) -> usize {
        self.added.len()
            + self.modified.len()
            + self.deleted.len()
            + self.renamed.len()
            + self.unmerged.len()
    }

    pub fn changed_content_paths(&self) -> Vec<String> {
        self.added
            .iter()
            .chain(self.modified.iter())
            .chain(self.renamed_target_paths.iter())
            .cloned()
            .collect()
    }

    pub fn summary_phrase(&self) -> String {
        let total = self.total_count();
        if total == 1 {
            if let Some(f) = self.added.first() {
                format!("新增 {f}")
            } else if let Some(f) = self.modified.first() {
                format!("更新 {f}")
            } else if let Some(f) = self.deleted.first() {
                format!("删除 {f}")
            } else if let Some(f) = self.renamed.first() {
                format!("重命名 {f}")
            } else {
                "同步变更".to_string()
            }
        } else {
            let mut parts = Vec::new();
            if !self.added.is_empty() {
                parts.push(format!("+{}", self.added.len()));
            }
            if !self.modified.is_empty() {
                parts.push(format!("~{}", self.modified.len()));
            }
            if !self.renamed.is_empty() {
                parts.push(format!("R{}", self.renamed.len()));
            }
            if !self.deleted.is_empty() {
                parts.push(format!("-{}", self.deleted.len()));
            }
            format!("汇总 {total} 处变更（{}）", parts.join(" "))
        }
    }

    /// Build a clean, concise commit message using the default subject format and categorized body.
    pub fn build_commit_message(&self, machine_name: &str) -> String {
        self.build_commit_message_with_options(&CommitMessageOptions {
            machine_name,
            template: None,
            include_body: true,
            date: "",
            time: "",
        })
    }

    /// Build a commit message using an optional subject template (`{{host}}`, `{{date}}`,
    /// `{{time}}`, `{{count}}`, `{{summary}}`) and optional categorized file body.
    pub fn build_commit_message_with_options(&self, opts: &CommitMessageOptions<'_>) -> String {
        let summary = self.summary_phrase();
        let total = self.total_count().to_string();
        let raw_template = opts
            .template
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or("sync: {{summary}}");

        let rendered = raw_template
            .replace("{{host}}", opts.machine_name)
            .replace("{{date}}", opts.date)
            .replace("{{time}}", opts.time)
            .replace("{{count}}", &total)
            .replace("{{summary}}", &summary);

        let subject = rendered
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let subject = if subject.is_empty() {
            format!("sync: {summary}")
        } else {
            subject
        };

        if !opts.include_body {
            return subject;
        }

        let mut body = String::new();
        append_section(&mut body, "新增", &self.added);
        append_section(&mut body, "修改", &self.modified);
        append_section(&mut body, "重命名", &self.renamed);
        append_section(&mut body, "删除", &self.deleted);

        if body.is_empty() {
            subject
        } else {
            format!("{subject}\n\n{}", body.trim_end())
        }
    }
}

fn append_section(buf: &mut String, title: &str, items: &[String]) {
    if items.is_empty() {
        return;
    }
    const MAX_LISTED: usize = 30;
    buf.push_str(title);
    buf.push_str(":\n");
    for item in items.iter().take(MAX_LISTED) {
        buf.push_str("- ");
        buf.push_str(item);
        buf.push('\n');
    }
    if items.len() > MAX_LISTED {
        buf.push_str(&format!(
            "- ... 其余 {} 项已省略\n",
            items.len() - MAX_LISTED
        ));
    }
    buf.push('\n');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_file_commit_subject_is_concise() {
        let changes = WorkingTreeChanges {
            modified: vec!["笔记/架构.md".into()],
            ..Default::default()
        };
        let msg = changes.build_commit_message("HomePC");
        assert!(msg.starts_with("sync: 更新 笔记/架构.md"));
        assert!(!msg.contains("HomePC"));
        assert!(msg.contains("- 笔记/架构.md"));
    }

    #[test]
    fn multi_file_commit_summarizes_counts_and_lists_body() {
        let changes = WorkingTreeChanges {
            added: vec!["1-4 传输与熔断.md".into()],
            modified: vec!["1-1 节点层.md".into()],
            deleted: vec!["旧草稿.md".into()],
            ..Default::default()
        };
        let msg = changes.build_commit_message("HomePC");
        assert!(msg.starts_with("sync: 汇总 3 处变更（+1 ~1 -1）"));
        assert!(!msg.contains("HomePC"));
        assert!(msg.contains("新增:\n- 1-4 传输与熔断.md"));
        assert!(msg.contains("删除:\n- 旧草稿.md"));
    }

    #[test]
    fn custom_commit_template_renders_variables_and_respects_body_toggle() {
        let changes = WorkingTreeChanges {
            added: vec!["新笔记.md".into()],
            modified: vec!["索引.md".into()],
            ..Default::default()
        };
        let msg_with_body = changes.build_commit_message_with_options(&CommitMessageOptions {
            machine_name: "WorkPC",
            template: Some("chore({{host}}): {{date}} {{time}} [{{count}}] {{summary}}"),
            include_body: true,
            date: "2026-12-29",
            time: "20:30:00",
        });
        assert!(
            msg_with_body.starts_with(
                "chore(WorkPC): 2026-12-29 20:30:00 [2] 汇总 2 处变更（+1 ~1）\n\n新增:"
            )
        );

        let msg_no_body = changes.build_commit_message_with_options(&CommitMessageOptions {
            machine_name: "WorkPC",
            template: Some("backup {{date}}: {{summary}}"),
            include_body: false,
            date: "2026-12-29",
            time: "20:30:00",
        });
        assert_eq!(msg_no_body, "backup 2026-12-29: 汇总 2 处变更（+1 ~1）");
    }

    #[test]
    fn evaluate_readiness_catches_branch_mismatch_detached_remote_and_identity() {
        let base = RepoInspection {
            path_exists: true,
            is_git_repo: true,
            current_branch: Some("main".into()),
            detached_head: false,
            remotes: vec!["origin".into()],
            has_user_name: true,
            has_user_email: true,
        };
        assert!(evaluate_readiness(&base, "origin", "main", true).is_ok());

        let wrong_branch = RepoInspection {
            current_branch: Some("dev".into()),
            ..base.clone()
        };
        assert_eq!(
            evaluate_readiness(&wrong_branch, "origin", "main", false),
            Err(GitNotReadyReason::BranchMismatch {
                expected: "main".into(),
                actual: "dev".into(),
            })
        );

        let detached = RepoInspection {
            detached_head: true,
            current_branch: None,
            ..base.clone()
        };
        assert_eq!(
            evaluate_readiness(&detached, "origin", "main", false),
            Err(GitNotReadyReason::DetachedHead)
        );

        let no_remote = RepoInspection {
            remotes: vec!["upstream".into()],
            ..base.clone()
        };
        assert_eq!(
            evaluate_readiness(&no_remote, "origin", "main", false),
            Err(GitNotReadyReason::RemoteMissing {
                remote: "origin".into(),
            })
        );

        let no_identity = RepoInspection {
            has_user_email: false,
            ..base
        };
        assert!(evaluate_readiness(&no_identity, "origin", "main", false).is_ok());
        assert_eq!(
            evaluate_readiness(&no_identity, "origin", "main", true),
            Err(GitNotReadyReason::MissingGitIdentity {
                missing_name: false,
                missing_email: true,
            })
        );
    }
}
