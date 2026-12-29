use std::path::{Component, Path};

use crate::domain::error::SafetyViolation;
use crate::domain::model::{FileSizeInfo, WorkingTreeChanges};

/// Pure safety thresholds used to guard automated commits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafetyRules {
    pub max_file_size_mb: u64,
    pub max_delete_count_per_commit: usize,
}

/// Evaluate safety fuse rules without performing any filesystem I/O.
pub fn evaluate_safety(
    changes: &WorkingTreeChanges,
    file_sizes: &[FileSizeInfo],
    rules: &SafetyRules,
) -> Result<(), SafetyViolation> {
    if changes.deleted.len() > rules.max_delete_count_per_commit {
        return Err(SafetyViolation::TooManyDeletions {
            actual: changes.deleted.len(),
            limit: rules.max_delete_count_per_commit,
        });
    }

    let max_bytes = rules.max_file_size_mb.saturating_mul(1024 * 1024);
    for info in file_sizes {
        if info.bytes > max_bytes {
            let size_mb = format!("{:.1} MB", info.bytes as f64 / (1024.0 * 1024.0));
            return Err(SafetyViolation::FileTooLarge {
                path: info.rel_path.clone(),
                size_mb,
                limit_mb: rules.max_file_size_mb,
            });
        }
    }

    Ok(())
}

/// Check whether a changed path falls inside `.git` or matches configured ignore patterns.
pub fn should_ignore_path(path: &Path, repo_root: &Path, patterns: &[String]) -> bool {
    let rel = path.strip_prefix(repo_root).unwrap_or(path);
    for comp in rel.components() {
        if let Component::Normal(os_name) = comp {
            let name = os_name.to_string_lossy();
            if name.eq_ignore_ascii_case(".git") {
                return true;
            }
            for pat in patterns {
                if wildcard_match(pat, &name) {
                    return true;
                }
            }
        }
    }
    false
}

/// Case-insensitive `*` wildcard matcher supporting arbitrary prefixes, suffixes, and infixes
/// (e.g. `*.tmp`, `~$*`, `*backup*`, `pre*suf`).
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pat: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let txt: Vec<char> = text.to_ascii_lowercase().chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star_p, mut match_t) = (None, 0usize);

    while t < txt.len() {
        if p < pat.len() && pat[p] == txt[t] {
            p += 1;
            t += 1;
        } else if p < pat.len() && pat[p] == '*' {
            star_p = Some(p);
            match_t = t;
            p += 1;
        } else if let Some(sp) = star_p {
            p = sp + 1;
            match_t += 1;
            t = match_t;
        } else {
            return false;
        }
    }

    while p < pat.len() && pat[p] == '*' {
        p += 1;
    }
    p == pat.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trips_fuse_on_mass_deletions_and_large_files() {
        let rules = SafetyRules {
            max_file_size_mb: 50,
            max_delete_count_per_commit: 2,
        };
        let deletions = WorkingTreeChanges {
            deleted: vec!["a.md".into(), "b.md".into(), "c.md".into()],
            ..Default::default()
        };
        assert!(matches!(
            evaluate_safety(&deletions, &[], &rules),
            Err(SafetyViolation::TooManyDeletions {
                actual: 3,
                limit: 2
            })
        ));

        let ok_changes = WorkingTreeChanges {
            added: vec!["video.mp4".into()],
            ..Default::default()
        };
        let oversized = vec![FileSizeInfo {
            rel_path: "video.mp4".into(),
            bytes: 60 * 1024 * 1024,
        }];
        assert!(matches!(
            evaluate_safety(&ok_changes, &oversized, &rules),
            Err(SafetyViolation::FileTooLarge { .. })
        ));
    }

    #[test]
    fn ignores_git_temp_and_infix_wildcard_files() {
        let root = Path::new("C:\\Notes");
        let patterns = vec![
            ".git".into(),
            "*.tmp".into(),
            "~$*".into(),
            "*backup*".into(),
            "draft_*.md".into(),
            "Thumbs.db".into(),
        ];

        assert!(should_ignore_path(
            Path::new("C:\\Notes\\.git\\index.lock"),
            root,
            &patterns
        ));
        assert!(should_ignore_path(
            Path::new("C:\\Notes\\~$draft.docx"),
            root,
            &patterns
        ));
        assert!(should_ignore_path(
            Path::new("C:\\Notes\\sub\\save.tmp"),
            root,
            &patterns
        ));
        assert!(should_ignore_path(
            Path::new("C:\\Notes\\note_backup_01.md"),
            root,
            &patterns
        ));
        assert!(should_ignore_path(
            Path::new("C:\\Notes\\draft_2026.md"),
            root,
            &patterns
        ));
        assert!(!should_ignore_path(
            Path::new("C:\\Notes\\第1章\\笔记.md"),
            root,
            &patterns
        ));
    }
}
