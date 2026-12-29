use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::bounded;
use jiff::ZonedDateTime;
use tracing::warn;

use crate::domain::error::GitError;
use crate::domain::model::{BranchDivergence, FileSizeInfo, RepoInspection, WorkingTreeChanges};
use crate::domain::ports::GitPort;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Cap captured stdout/stderr per `git` invocation to guard against unbounded memory growth.
const MAX_GIT_OUTPUT_BYTES: u64 = 16 * 1024 * 1024;
/// Cap stored stderr in `GitError::CommandFailed` to prevent multi-MB text entering logs/UI/tray.
const MAX_GIT_STDERR_BYTES: usize = 4096;

/// Bounded wait when reclaiming stdout/stderr reader threads after killing a timed-out `git.exe`.
const TIMEOUT_READER_RECLAIM_WAIT: Duration = Duration::from_millis(500);

/// Infrastructure adapter executing system `git.exe` so Windows proxies, GCM credentials,
/// and Chinese filenames work natively without `libgit2` incompatibilities.
#[derive(Debug, Clone)]
pub struct GitCliAdapter {
    repo_path: PathBuf,
    timeout: Duration,
    git_bin: PathBuf,
    cached_git_dir: Arc<Mutex<Option<PathBuf>>>,
}

impl GitCliAdapter {
    pub fn new(repo_path: impl Into<PathBuf>, timeout: Duration) -> Self {
        Self::with_git_bin(repo_path, timeout, None)
    }

    pub fn with_git_bin(
        repo_path: impl Into<PathBuf>,
        timeout: Duration,
        git_bin: Option<PathBuf>,
    ) -> Self {
        let resolved_bin = git_bin
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from("git"));
        Self {
            repo_path: repo_path.into(),
            timeout,
            git_bin: resolved_bin,
            cached_git_dir: Arc::new(Mutex::new(None)),
        }
    }

    /// Standalone folder probe helper (usable by UI folder pickers to auto-detect Git metadata).
    pub fn inspect_path(
        repo_path: impl Into<PathBuf>,
        timeout: Duration,
        git_bin: Option<PathBuf>,
    ) -> Result<RepoInspection, GitError> {
        let adapter = Self::with_git_bin(repo_path, timeout, git_bin);
        adapter.inspect()
    }

    fn run(&self, args: &[&str]) -> Result<String, GitError> {
        self.run_in_dir_with_stdin(Some(&self.repo_path), true, args, None)
    }

    fn run_with_stdin(&self, args: &[&str], stdin_data: &[u8]) -> Result<String, GitError> {
        self.run_in_dir_with_stdin(Some(&self.repo_path), true, args, Some(stdin_data))
    }

    fn run_in_dir_with_stdin(
        &self,
        dir: Option<&Path>,
        disable_quotepath: bool,
        args: &[&str],
        stdin_data: Option<&[u8]>,
    ) -> Result<String, GitError> {
        let mut cmd = Command::new(&self.git_bin);
        if let Some(work_dir) = dir {
            cmd.current_dir(work_dir);
        }
        if disable_quotepath {
            cmd.args(["-c", "core.quotepath=false"]);
        }
        cmd.args(args)
            .stdin(if stdin_data.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|e| {
            if e.kind() == ErrorKind::NotFound {
                GitError::NotFound(self.git_bin.display().to_string())
            } else {
                GitError::SpawnFailed(e.to_string())
            }
        })?;

        let stdin_writer = stdin_data.and_then(|bytes| {
            let mut pipe = child.stdin.take()?;
            let payload = bytes.to_vec();
            Some(std::thread::spawn(move || {
                let _ = pipe.write_all(&payload);
            }))
        });

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        // Drain stdout/stderr concurrently with a bounded cap to avoid pipe deadlocks and OOM.
        let (stdout_tx, stdout_rx) = bounded::<(String, bool)>(1);
        let stdout_reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(out) = stdout_pipe {
                let _ = out.take(MAX_GIT_OUTPUT_BYTES + 1).read_to_end(&mut buf);
            }
            let truncated = (buf.len() as u64) > MAX_GIT_OUTPUT_BYTES;
            if truncated {
                buf.truncate(MAX_GIT_OUTPUT_BYTES as usize);
            }
            let _ = stdout_tx.send((String::from_utf8_lossy(&buf).into_owned(), truncated));
        });

        let (stderr_tx, stderr_rx) = bounded::<String>(1);
        let stderr_reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(err) = stderr_pipe {
                let _ = err.take(MAX_GIT_OUTPUT_BYTES).read_to_end(&mut buf);
            }
            let _ = stderr_tx.send(String::from_utf8_lossy(&buf).into_owned());
        });

        let start = Instant::now();
        let args_joined = args.join(" ");

        let status = loop {
            if let Some(status) = child
                .try_wait()
                .map_err(|e| GitError::SpawnFailed(e.to_string()))?
            {
                break status;
            }
            if start.elapsed() >= self.timeout {
                let pid = child.id();
                terminate_process_tree(pid);
                let _ = child.kill();
                let _ = child.wait();
                reclaim_reader_bounded(stdout_rx, stdout_reader, &args_joined, "stdout");
                reclaim_reader_bounded(stderr_rx, stderr_reader, &args_joined, "stderr");
                if let Some(writer) = stdin_writer {
                    let _ = writer.join();
                }
                return Err(GitError::Timeout {
                    args: args_joined,
                    timeout_secs: self.timeout.as_secs(),
                });
            }
            std::thread::sleep(Duration::from_millis(25));
        };

        let (stdout, stdout_truncated) = stdout_rx.recv().unwrap_or_default();
        let stderr = stderr_rx.recv().unwrap_or_default();
        let _ = stdout_reader.join();
        let _ = stderr_reader.join();
        if let Some(writer) = stdin_writer {
            let _ = writer.join();
        }

        if !status.success() {
            return Err(GitError::CommandFailed {
                args: args_joined,
                code: status.code(),
                stderr: truncate_tail_utf8(stderr.trim(), MAX_GIT_STDERR_BYTES),
            });
        }
        if stdout_truncated {
            return Err(GitError::CommandFailed {
                args: args_joined,
                code: status.code(),
                stderr: "git 输出超出 16 MiB 安全上限，已中止以防遗漏文件检查".to_string(),
            });
        }

        Ok(stdout)
    }

    fn resolve_git_dir_uncached(&self) -> Result<Option<PathBuf>, GitError> {
        match self.run(&["rev-parse", "--git-dir"]) {
            Ok(out) => {
                let trimmed = out.trim();
                if trimmed.is_empty() {
                    return Ok(None);
                }
                let candidate = PathBuf::from(trimmed);
                let resolved = if candidate.is_absolute() {
                    candidate
                } else {
                    self.repo_path.join(candidate)
                };
                if let Ok(mut cache) = self.cached_git_dir.lock() {
                    *cache = Some(resolved.clone());
                }
                Ok(Some(resolved))
            }
            Err(GitError::CommandFailed { .. }) => {
                if let Ok(mut cache) = self.cached_git_dir.lock() {
                    *cache = None;
                }
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    fn resolve_git_dir(&self) -> Option<PathBuf> {
        if let Ok(cache) = self.cached_git_dir.lock()
            && let Some(dir) = cache.as_ref()
            && dir.exists()
        {
            return Some(dir.clone());
        }
        self.resolve_git_dir_uncached().ok().flatten()
    }
}

fn terminate_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
    }
}

fn reclaim_reader_bounded<T>(
    rx: crossbeam_channel::Receiver<T>,
    handle: std::thread::JoinHandle<()>,
    args: &str,
    stream: &str,
) {
    if rx.recv_timeout(TIMEOUT_READER_RECLAIM_WAIT).is_ok() {
        let _ = handle.join();
    } else {
        warn!(
            args = %args,
            stream = %stream,
            "git 超时终止后管道仍被子孙进程占用，放弃同步等待读线程以避免阻塞"
        );
    }
}

/// Parse `git config --get-regexp ^user\.(name|email)$` respecting Git's last-entry-wins order.
fn parse_git_identity_output(raw: &str) -> (bool, bool) {
    let mut has_name = false;
    let mut has_email = false;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("user.name")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            has_name = !rest.trim().is_empty();
        } else if let Some(rest) = line.strip_prefix("user.email")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            has_email = !rest.trim().is_empty();
        }
    }
    (has_name, has_email)
}

impl GitPort for GitCliAdapter {
    fn inspect(&self) -> Result<RepoInspection, GitError> {
        if !self.repo_path.is_dir() {
            return Ok(RepoInspection {
                path_exists: false,
                ..Default::default()
            });
        }

        // Single call verifies both `git.exe` availability and valid repo/worktree metadata.
        let Some(_git_dir) = self.resolve_git_dir_uncached()? else {
            return Ok(RepoInspection {
                path_exists: true,
                is_git_repo: false,
                ..Default::default()
            });
        };

        // Reject bare repositories and subdirectories of a parent repository so `git add -A`
        // cannot accidentally commit a parent monorepo and `measure_file_sizes` always resolves accurately.
        let is_work_tree = match self.run(&["rev-parse", "--is-inside-work-tree"]) {
            Ok(out) => out.trim().eq_ignore_ascii_case("true"),
            Err(GitError::CommandFailed { .. }) => false,
            Err(e) => return Err(e),
        };
        if !is_work_tree {
            return Ok(RepoInspection {
                path_exists: true,
                is_git_repo: false,
                ..Default::default()
            });
        }
        let toplevel = match self.run(&["rev-parse", "--show-toplevel"]) {
            Ok(out) => PathBuf::from(out.trim()),
            Err(GitError::CommandFailed { .. }) => {
                return Ok(RepoInspection {
                    path_exists: true,
                    is_git_repo: false,
                    ..Default::default()
                });
            }
            Err(e) => return Err(e),
        };
        if !paths_refer_to_same_dir(&toplevel, &self.repo_path) {
            return Ok(RepoInspection {
                path_exists: true,
                is_git_repo: false,
                ..Default::default()
            });
        }

        let (current_branch, detached_head) =
            match self.run(&["symbolic-ref", "--quiet", "--short", "HEAD"]) {
                Ok(out) => {
                    let branch = out.trim().to_string();
                    if branch.is_empty() {
                        (None, true)
                    } else {
                        (Some(branch), false)
                    }
                }
                Err(GitError::CommandFailed { .. }) => {
                    let has_head = match self.run(&["rev-parse", "--verify", "--quiet", "HEAD"]) {
                        Ok(_) => true,
                        Err(GitError::CommandFailed { .. }) => false,
                        Err(e) => return Err(e),
                    };
                    (None, has_head)
                }
                Err(e) => return Err(e),
            };

        let remotes = match self.run(&["remote"]) {
            Ok(out) => out
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect(),
            Err(GitError::CommandFailed { .. }) => Vec::new(),
            Err(e) => return Err(e),
        };

        let (has_user_name, has_user_email) =
            match self.run(&["config", "--get-regexp", "^user\\.(name|email)$"]) {
                Ok(out) => parse_git_identity_output(&out),
                Err(GitError::CommandFailed { .. }) => (false, false),
                Err(e) => return Err(e),
            };

        Ok(RepoInspection {
            path_exists: true,
            is_git_repo: true,
            current_branch,
            detached_head,
            remotes,
            has_user_name,
            has_user_email,
        })
    }

    fn is_in_broken_git_state(&self) -> bool {
        let git_dir = self
            .resolve_git_dir()
            .unwrap_or_else(|| self.repo_path.join(".git"));
        [
            "MERGE_HEAD",
            "REBASE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "BISECT_LOG",
            "rebase-merge",
            "rebase-apply",
            "sequencer",
        ]
        .iter()
        .any(|marker| git_dir.join(marker).exists())
    }

    fn status(&self) -> Result<WorkingTreeChanges, GitError> {
        let out = self.run(&["status", "--porcelain=v1", "-uall", "-z"])?;
        Ok(parse_porcelain_z(&out))
    }

    fn measure_file_sizes(&self, rel_paths: &[String]) -> Vec<FileSizeInfo> {
        let mut sizes = Vec::new();
        for rel in rel_paths {
            let full_path = self.repo_path.join(rel);
            if let Ok(meta) = fs::metadata(&full_path)
                && meta.is_file()
            {
                sizes.push(FileSizeInfo {
                    rel_path: rel.clone(),
                    bytes: meta.len(),
                });
            }
        }
        sizes
    }

    fn stage_all_and_commit(&self, message: &str) -> Result<bool, GitError> {
        self.run(&["add", "-A"])?;
        let has_staged = if self.has_local_commits()? {
            match self.run(&["diff", "--cached", "--quiet"]) {
                Ok(_) => false,
                Err(GitError::CommandFailed { code: Some(1), .. }) => true,
                Err(e) => return Err(e),
            }
        } else {
            !self.run(&["ls-files", "--cached"])?.trim().is_empty()
        };
        if !has_staged {
            return Ok(false);
        }
        self.run_with_stdin(&["commit", "-F", "-"], message.as_bytes())?;
        Ok(true)
    }

    fn fetch(&self, remote: &str) -> Result<(), GitError> {
        self.run(&["fetch", "--", remote])?;
        Ok(())
    }

    fn has_local_commits(&self) -> Result<bool, GitError> {
        match self.run(&["rev-parse", "--verify", "--quiet", "HEAD"]) {
            Ok(_) => Ok(true),
            Err(GitError::CommandFailed { .. }) => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn remote_branch_exists(&self, remote: &str, branch: &str) -> Result<bool, GitError> {
        let target = format!("refs/remotes/{remote}/{branch}");
        match self.run(&["rev-parse", "--verify", "--quiet", &target]) {
            Ok(_) => Ok(true),
            Err(GitError::CommandFailed { .. }) => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn divergence(&self, remote: &str, branch: &str) -> Result<BranchDivergence, GitError> {
        let range = format!("HEAD...refs/remotes/{remote}/{branch}");
        let out = self.run(&["rev-list", "--left-right", "--count", &range, "--"])?;
        let mut parts = out.split_whitespace();
        let ahead = parts
            .next()
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or_else(|| GitError::CommandFailed {
                args: format!("rev-list --left-right --count {range}"),
                code: Some(0),
                stderr: format!("无法解析分支差异输出: {}", out.trim()),
            })?;
        let behind = parts
            .next()
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or_else(|| GitError::CommandFailed {
                args: format!("rev-list --left-right --count {range}"),
                code: Some(0),
                stderr: format!("无法解析分支差异输出: {}", out.trim()),
            })?;
        Ok(BranchDivergence { ahead, behind })
    }

    fn merge_ff_only(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        let upstream = format!("refs/remotes/{remote}/{branch}");
        self.run(&["merge", "--ff-only", &upstream])?;
        Ok(())
    }

    fn rebase_onto_remote(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        let upstream = format!("refs/remotes/{remote}/{branch}");
        self.run(&["rebase", &upstream])?;
        Ok(())
    }

    fn rebase_abort(&self) -> Result<(), GitError> {
        self.run(&["rebase", "--abort"])?;
        Ok(())
    }

    fn push(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
        self.run(&["push", "--", remote, &refspec])?;
        Ok(())
    }

    fn push_set_upstream(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
        self.run(&["push", "-u", "--", remote, &refspec])?;
        Ok(())
    }

    fn push_conflict_backup_branch(
        &self,
        remote: &str,
        machine_name: &str,
    ) -> Result<String, GitError> {
        let now = ZonedDateTime::now();
        let d = now.date();
        let stamp = format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            d.year(),
            d.month(),
            d.day(),
            now.hour(),
            now.minute(),
            now.second()
        );
        let short_sha = self
            .run(&["rev-parse", "--short=7", "HEAD"])
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()));
        let backup_branch = match short_sha {
            Some(sha) => format!("conflict/{machine_name}-{stamp}-{sha}"),
            None => format!("conflict/{machine_name}-{stamp}"),
        };
        let refspec = format!("HEAD:refs/heads/{backup_branch}");
        self.run(&["push", "--", remote, &refspec])?;
        Ok(backup_branch)
    }
}

fn truncate_tail_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_string();
    }
    let mut start = input.len().saturating_sub(max_bytes);
    while start < input.len() && !input.is_char_boundary(start) {
        start += 1;
    }
    format!("...[stderr truncated]\n{}", &input[start..])
}

fn paths_refer_to_same_dir(a: &Path, b: &Path) -> bool {
    if let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        return ca == cb;
    }
    let norm = |p: &Path| {
        let s = p.to_string_lossy().replace('/', "\\");
        let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
        let trimmed = stripped.trim_end_matches('\\');
        if cfg!(windows) {
            trimmed.to_ascii_lowercase()
        } else {
            trimmed.to_string()
        }
    };
    norm(a) == norm(b)
}

/// Lossless parser for `git status --porcelain=v1 -uall -z` output.
/// Handles Chinese paths, spaces, quotes, mixed staged/unstaged flags, unmerged conflicts, and `R`/`C` pairs.
pub fn parse_porcelain_z(raw: &str) -> WorkingTreeChanges {
    let mut changes = WorkingTreeChanges::default();
    let mut entries = raw.split('\0');

    while let Some(entry) = entries.next() {
        let raw_bytes = entry.as_bytes();
        if raw_bytes.len() < 4
            || !raw_bytes[0].is_ascii()
            || !raw_bytes[1].is_ascii()
            || raw_bytes[2] != b' '
        {
            continue;
        }
        let status = &entry[..2];
        let path = entry[3..].to_string();
        if path.is_empty() {
            continue;
        }

        let bytes = status.as_bytes();
        let is_unmerged = bytes[0] == b'U' || bytes[1] == b'U' || matches!(status, "AA" | "DD");
        if is_unmerged {
            changes.unmerged.push(path);
            continue;
        }

        let is_rename_or_copy = matches!(bytes[0], b'R' | b'C') || matches!(bytes[1], b'R' | b'C');

        if is_rename_or_copy {
            let old_path = entries.next().unwrap_or_default();
            if bytes[1] == b'D' {
                // Staged rename/copy subsequently deleted in worktree: only `RD` removes a tracked file.
                if bytes[0] == b'R' {
                    let target = if old_path.is_empty() {
                        path
                    } else {
                        old_path.to_string()
                    };
                    changes.deleted.push(target);
                }
            } else {
                let display = if old_path.is_empty() {
                    path.clone()
                } else {
                    format!("{old_path} -> {path}")
                };
                changes.renamed.push(display);
                changes.renamed_target_paths.push(path);
            }
        } else if matches!(status, "AD" | "CD") {
            // Newly staged file deleted from worktree before committing: net no-op on `git add -A`.
            continue;
        } else if status == "??" || bytes[0] == b'A' {
            changes.added.push(path);
        } else if bytes[0] == b'D' || bytes[1] == b'D' {
            changes.deleted.push(path);
        } else {
            changes.modified.push(path);
        }
    }

    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nul_delimited_porcelain_with_chinese_spaces_and_renames() {
        let raw = concat!(
            "?? 1-4 传输 与 熔断.md\0",
            " M 1-1 节点层.md\0",
            "R  目录/新名称 笔记.md\0目录/旧名称.md\0",
            "AM 新增并修改.md\0",
            " D 旧草稿.md\0",
            "AD 暂存后删除.md\0",
            "RD 重命名后删除.md\0原路径.md\0",
        );
        let changes = parse_porcelain_z(raw);
        assert_eq!(changes.added, vec!["1-4 传输 与 熔断.md", "新增并修改.md"]);
        assert_eq!(changes.modified, vec!["1-1 节点层.md"]);
        assert_eq!(
            changes.renamed,
            vec!["目录/旧名称.md -> 目录/新名称 笔记.md"]
        );
        assert_eq!(changes.renamed_target_paths, vec!["目录/新名称 笔记.md"]);
        assert_eq!(changes.deleted, vec!["旧草稿.md", "原路径.md"]);
        assert!(
            changes
                .changed_content_paths()
                .contains(&"目录/新名称 笔记.md".to_string())
        );
    }

    #[test]
    fn identity_parser_applies_last_entry_wins_precedence() {
        let raw = "user.name GlobalAlice\nuser.email alice@example.com\nuser.name \n";
        assert_eq!(parse_git_identity_output(raw), (false, true));

        let restored = "user.name GlobalAlice\nuser.name LocalBob\nuser.email bob@example.com\n";
        assert_eq!(parse_git_identity_output(restored), (true, true));
    }

    #[test]
    fn porcelain_parser_detects_unmerged_conflicts_and_handles_malformed_utf8_safely() {
        let raw = concat!(
            "UU 冲突文件.md\0",
            "AA 双方新增.md\0",
            "DD 双方删除.md\0",
            "AU 本地新增.md\0",
            "UA 远端新增.md\0",
            "DU 本地删除.md\0",
            "UD 远端删除.md\0",
            "中文非状态行\0",
        );
        let changes = parse_porcelain_z(raw);
        assert!(changes.has_unmerged());
        assert_eq!(changes.unmerged.len(), 7);
        assert!(changes.added.is_empty());
        assert!(changes.modified.is_empty());
        assert!(changes.deleted.is_empty());
    }

    #[test]
    fn truncates_tail_of_oversized_utf8_stderr_preserving_boundaries() {
        let huge = format!("{}尾部错误原因：权限不足", "冗余输出行\n".repeat(400));
        let truncated = truncate_tail_utf8(&huge, 128);
        assert!(truncated.starts_with("...[stderr truncated]\n"));
        assert!(truncated.ends_with("尾部错误原因：权限不足"));
        assert!(truncated.len() <= 128 + "...[stderr truncated]\n".len());
        assert_eq!(truncate_tail_utf8("short err", 128), "short err");
    }
}
