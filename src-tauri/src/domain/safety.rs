use std::path::Path;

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

/// Return `true` when `path` targets a Windows UNC network share (`\\server\share`,
/// `//server/share`, or `\\?\UNC\...`), while permitting local extended-length paths (`\\?\C:\...`).
pub fn is_unc_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with(r"\\?\unc\") || lower.starts_with("//?/unc/") {
        return true;
    }
    if trimmed.starts_with(r"\\?\")
        || trimmed.starts_with(r"\\.\")
        || trimmed.starts_with("//?/")
        || trimmed.starts_with("//./")
    {
        return false;
    }
    trimmed.starts_with(r"\\") || trimmed.starts_with("//")
}

/// Check whether a changed path falls inside `.git` or matches configured ignore patterns.
/// Strips Windows `\\?\` prefixes and compares prefixes case-insensitively on Windows so ancestor
/// directories outside `repo_root` are never scanned; supports both single-segment wildcards
/// (`*.tmp`, `~$*`, `node_modules/`) and relative path patterns (`.obsidian/workspace.json`).
pub fn should_ignore_path(path: &Path, repo_root: &Path, patterns: &[String]) -> bool {
    let Some(rel_parts) = relative_repo_segments(path, repo_root) else {
        return false;
    };
    if rel_parts.is_empty() {
        return false;
    }

    if rel_parts
        .iter()
        .any(|part| part.eq_ignore_ascii_case(".git"))
    {
        return true;
    }

    let rel_posix = rel_parts.join("/");
    for raw_pat in patterns {
        let normalized = raw_pat.trim().replace('\\', "/");
        let pat = normalized.trim_start_matches("./").trim_end_matches('/');
        if pat.is_empty() || pat == "*" || pat == "**" {
            continue;
        }
        if pat.contains('/') {
            if matches_relative_path_pattern(pat, &rel_parts, &rel_posix) {
                return true;
            }
        } else if rel_parts.iter().any(|part| wildcard_match(pat, part)) {
            return true;
        }
    }
    false
}

fn matches_relative_path_pattern(pat: &str, rel_parts: &[String], rel_posix: &str) -> bool {
    if wildcard_match(pat, rel_posix) {
        return true;
    }
    let mut prefix = String::new();
    for (idx, part) in rel_parts.iter().enumerate() {
        if idx > 0 {
            prefix.push('/');
        }
        prefix.push_str(part);
        if wildcard_match(pat, &prefix) {
            return true;
        }
    }
    false
}

fn relative_repo_segments(path: &Path, repo_root: &Path) -> Option<Vec<String>> {
    let path_parts = split_normalized_segments(path);
    let root_parts = split_normalized_segments(repo_root);
    let case_insensitive = cfg!(windows) || is_windows_drive_path(&root_parts);

    if !root_parts.is_empty() && path_parts.len() >= root_parts.len() {
        let matches_root = root_parts.iter().zip(path_parts.iter()).all(|(r, p)| {
            if case_insensitive {
                r.eq_ignore_ascii_case(p)
            } else {
                r == p
            }
        });
        if matches_root {
            return Some(path_parts[root_parts.len()..].to_vec());
        }
    }

    // If `path` is relative, inspect all its segments directly.
    if !path.is_absolute() && !is_windows_drive_path(&path_parts) {
        return Some(path_parts);
    }

    // Never fall back to scanning ancestor folders outside `repo_root`: inspect only the leaf name.
    path_parts.last().cloned().map(|leaf| vec![leaf])
}

fn split_normalized_segments(path: &Path) -> Vec<String> {
    let raw = path.to_string_lossy();
    let stripped = raw
        .strip_prefix(r"\\?\")
        .or_else(|| raw.strip_prefix("//?/"))
        .unwrap_or(&raw);
    let mut out = Vec::new();
    for seg in stripped.split(['\\', '/']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        out.push(seg.to_string());
    }
    out
}

fn is_windows_drive_path(segments: &[String]) -> bool {
    segments.first().is_some_and(|first| {
        let bytes = first.as_bytes();
        bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
    })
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

    #[test]
    fn handles_windows_extended_prefix_case_ancestors_and_nested_patterns() {
        let root = Path::new(r"C:\My_Backup\Notes");
        let patterns = vec![
            "*backup*".into(),
            ".obsidian/workspace.json".into(),
            "build/*.log".into(),
            "node_modules/".into(),
            "*".into(),
        ];

        // Ancestor folder `My_Backup` matches `*backup*`, but must NOT ignore repo files even when
        // `notify` reports `\\?\c:\my_backup\notes\...` with different casing.
        assert!(!should_ignore_path(
            Path::new(r"\\?\c:\my_backup\notes\chapter1.md"),
            root,
            &patterns
        ));
        // Relative path patterns with `/` match exact and nested paths.
        assert!(should_ignore_path(
            Path::new(r"\\?\c:\my_backup\notes\.obsidian\workspace.json"),
            root,
            &patterns
        ));
        assert!(!should_ignore_path(
            Path::new(r"C:\My_Backup\Notes\workspace.json"),
            root,
            &patterns
        ));
        assert!(should_ignore_path(
            Path::new(r"C:\My_Backup\Notes\build\debug.log"),
            root,
            &patterns
        ));
        assert!(should_ignore_path(
            Path::new(r"C:\My_Backup\Notes\web\node_modules\pkg\index.js"),
            root,
            &patterns
        ));
    }

    #[test]
    fn detects_unc_paths_without_blocking_local_extended_paths() {
        assert!(is_unc_path(Path::new(r"\\fileserver\share\repo")));
        assert!(is_unc_path(Path::new("//fileserver/share/repo")));
        assert!(is_unc_path(Path::new(r"\\?\UNC\fileserver\share\repo")));
        assert!(!is_unc_path(Path::new(r"C:\Notes\vault")));
        assert!(!is_unc_path(Path::new(r"\\?\C:\Notes\vault")));
    }
}
