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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoStatusKind {
    Synced,
    Dirty,
    Syncing,
    OfflinePending,
    Conflict,
    FuseTripped,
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
            Self::Paused => "已暂停",
            Self::Error => "同步异常",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoStatusSnapshot {
    pub name: String,
    pub strategy_label: &'static str,
    pub status: RepoStatusKind,
    pub detail: String,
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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkingTreeChanges {
    pub added: Vec<String>,
    pub modified: Vec<String>,
    pub deleted: Vec<String>,
    pub renamed: Vec<String>,
}

impl WorkingTreeChanges {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty()
            && self.modified.is_empty()
            && self.deleted.is_empty()
            && self.renamed.is_empty()
    }

    pub fn total_count(&self) -> usize {
        self.added.len() + self.modified.len() + self.deleted.len() + self.renamed.len()
    }

    pub fn changed_content_paths(&self) -> Vec<String> {
        self.added
            .iter()
            .chain(self.modified.iter())
            .cloned()
            .collect()
    }

    /// Build a clean, concise commit message: short single-line subject + categorized body.
    pub fn build_commit_message(&self, machine_name: &str) -> String {
        let total = self.total_count();
        let subject = if total == 1 {
            if let Some(f) = self.added.first() {
                format!("sync({machine_name}): 新增 {f}")
            } else if let Some(f) = self.modified.first() {
                format!("sync({machine_name}): 更新 {f}")
            } else if let Some(f) = self.deleted.first() {
                format!("sync({machine_name}): 删除 {f}")
            } else if let Some(f) = self.renamed.first() {
                format!("sync({machine_name}): 重命名 {f}")
            } else {
                format!("sync({machine_name}): 同步变更")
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
            format!(
                "sync({machine_name}): 汇总 {total} 处变更（{}）",
                parts.join(" ")
            )
        };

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
        assert!(msg.starts_with("sync(HomePC): 更新 笔记/架构.md"));
        assert!(msg.contains("- 笔记/架构.md"));
    }

    #[test]
    fn multi_file_commit_summarizes_counts_and_lists_body() {
        let changes = WorkingTreeChanges {
            added: vec!["1-4 传输与熔断.md".into()],
            modified: vec!["1-1 节点层.md".into()],
            deleted: vec!["旧草稿.md".into()],
            renamed: vec![],
        };
        let msg = changes.build_commit_message("HomePC");
        assert!(msg.starts_with("sync(HomePC): 汇总 3 处变更（+1 ~1 -1）"));
        assert!(msg.contains("新增:\n- 1-4 传输与熔断.md"));
        assert!(msg.contains("删除:\n- 旧草稿.md"));
    }
}
