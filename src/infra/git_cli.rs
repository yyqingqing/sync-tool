use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use jiff::ZonedDateTime;

use crate::domain::error::GitError;
use crate::domain::model::{BranchDivergence, FileSizeInfo, WorkingTreeChanges};
use crate::domain::ports::GitPort;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Infrastructure adapter executing system `git.exe` so Windows proxies, GCM credentials,
/// and Chinese filenames work natively without `libgit2` incompatibilities.
#[derive(Debug, Clone)]
pub struct GitCliAdapter {
    repo_path: PathBuf,
    timeout: Duration,
}

impl GitCliAdapter {
    pub fn new(repo_path: impl Into<PathBuf>, timeout: Duration) -> Self {
        Self {
            repo_path: repo_path.into(),
            timeout,
        }
    }

    fn run(&self, args: &[&str]) -> Result<String, GitError> {
        let mut cmd = Command::new("git");
        cmd.current_dir(&self.repo_path)
            .args(["-c", "core.quotepath=false"])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| GitError::SpawnFailed(e.to_string()))?;
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        // Drain stdout/stderr concurrently to avoid OS pipe buffer deadlocks on large outputs.
        let stdout_reader = std::thread::spawn(move || {
            let mut buf = String::new();
            if let Some(mut out) = stdout_pipe {
                let _ = out.read_to_string(&mut buf);
            }
            buf
        });
        let stderr_reader = std::thread::spawn(move || {
            let mut buf = String::new();
            if let Some(mut err) = stderr_pipe {
                let _ = err.read_to_string(&mut buf);
            }
            buf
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
                let _ = child.kill();
                let _ = child.wait();
                return Err(GitError::Timeout {
                    args: args_joined,
                    timeout_secs: self.timeout.as_secs(),
                });
            }
            std::thread::sleep(Duration::from_millis(25));
        };

        let stdout = stdout_reader.join().unwrap_or_default();
        let stderr = stderr_reader.join().unwrap_or_default();

        if !status.success() {
            return Err(GitError::CommandFailed {
                args: args_joined,
                code: status.code(),
                stderr: stderr.trim().to_string(),
            });
        }

        Ok(stdout)
    }
}

impl GitPort for GitCliAdapter {
    fn repo_exists(&self) -> bool {
        self.repo_path.exists()
    }

    fn is_in_broken_git_state(&self) -> bool {
        let git_dir = self.repo_path.join(".git");
        [
            "MERGE_HEAD",
            "REBASE_HEAD",
            "CHERRY_PICK_HEAD",
            "rebase-merge",
            "rebase-apply",
        ]
        .iter()
        .any(|marker| git_dir.join(marker).exists())
    }

    fn status(&self) -> Result<WorkingTreeChanges, GitError> {
        let out = self.run(&["status", "--porcelain=v1", "-uall"])?;
        Ok(parse_porcelain_status(&out))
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

    fn stage_all_and_commit(&self, message: &str) -> Result<(), GitError> {
        self.run(&["add", "-A"])?;
        self.run(&["commit", "-m", message])?;
        Ok(())
    }

    fn fetch(&self, remote: &str) -> Result<(), GitError> {
        self.run(&["fetch", remote])?;
        Ok(())
    }

    fn divergence(&self, remote: &str, branch: &str) -> Result<BranchDivergence, GitError> {
        let range = format!("HEAD...{remote}/{branch}");
        let out = self.run(&["rev-list", "--left-right", "--count", &range])?;
        let mut parts = out.split_whitespace();
        let ahead = parts
            .next()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        let behind = parts
            .next()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        Ok(BranchDivergence { ahead, behind })
    }

    fn pull_ff_only(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        self.run(&["pull", "--ff-only", remote, branch])?;
        Ok(())
    }

    fn pull_rebase(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        self.run(&["pull", "--rebase", remote, branch])?;
        Ok(())
    }

    fn rebase_abort(&self) -> Result<(), GitError> {
        self.run(&["rebase", "--abort"])?;
        Ok(())
    }

    fn push(&self, remote: &str, branch: &str) -> Result<(), GitError> {
        self.run(&["push", remote, branch])?;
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
        let backup_branch = format!("conflict/{machine_name}-{stamp}");
        let refspec = format!("HEAD:refs/heads/{backup_branch}");
        self.run(&["push", remote, &refspec])?;
        Ok(backup_branch)
    }
}

pub fn parse_porcelain_status(raw: &str) -> WorkingTreeChanges {
    let mut changes = WorkingTreeChanges::default();
    for line in raw.lines() {
        if line.len() < 4 {
            continue;
        }
        let status = &line[..2];
        let path = line[3..].trim().trim_matches('"').to_string();
        if status == "??" || status.contains('A') {
            changes.added.push(path);
        } else if status.contains('D') {
            changes.deleted.push(path);
        } else if status.contains('R') || status.contains('C') {
            changes.renamed.push(path);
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
    fn parses_chinese_porcelain_paths() {
        let output = "?? 1-4 传输与熔断.md\n M 1-1 节点层.md\n D 旧草稿.md\n";
        let changes = parse_porcelain_status(output);
        assert_eq!(changes.added, vec!["1-4 传输与熔断.md"]);
        assert_eq!(changes.modified, vec!["1-1 节点层.md"]);
        assert_eq!(changes.deleted, vec!["旧草稿.md"]);
    }
}
