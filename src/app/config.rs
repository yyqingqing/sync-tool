use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use directories::BaseDirs;
use serde::{Deserialize, Serialize};

use crate::domain::model::{CommitStrategy, ConflictStrategy};
use crate::domain::safety::SafetyRules;
use crate::domain::strategy::{StrategyPolicy, parse_hh_mm};

/// Top-level application configuration loaded from `config.toml`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AppConfig {
    #[serde(default)]
    pub general: GeneralConfig,
    #[serde(default)]
    pub safety: SafetyConfig,
    #[serde(default)]
    pub repos: Vec<RepoConfig>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct GeneralConfig {
    /// Background lightweight `git fetch` interval in seconds.
    pub poll_interval_seconds: u64,
    /// Timeout for each network Git command (`fetch` / `push` / `pull`) in seconds.
    pub git_timeout_seconds: u64,
    /// Flush dirty repos when Windows session locks (`Win+L`).
    pub sync_on_lock: bool,
    /// Flush dirty repos before Windows sleep or shutdown/logoff.
    pub sync_on_sleep_or_shutdown: bool,
    /// Trigger lightweight pull across all repos on unlock or resume from sleep.
    pub pull_on_unlock_or_wake: bool,
    /// Machine label used in commit messages and conflict backup branches.
    pub machine_name: Option<String>,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            poll_interval_seconds: 300,
            git_timeout_seconds: 30,
            sync_on_lock: true,
            sync_on_sleep_or_shutdown: true,
            pull_on_unlock_or_wake: true,
            machine_name: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct SafetyConfig {
    /// Maximum allowed single file size (MB) before tripping the auto-commit fuse.
    pub max_file_size_mb: u64,
    /// Maximum allowed deleted file count in a single auto-commit before tripping the fuse.
    pub max_delete_count_per_commit: usize,
    /// File/directory patterns ignored by the filesystem watcher.
    pub ignore_patterns: Vec<String>,
}

impl Default for SafetyConfig {
    fn default() -> Self {
        Self {
            max_file_size_mb: 50,
            max_delete_count_per_commit: 10,
            ignore_patterns: vec![
                ".git".into(),
                "Thumbs.db".into(),
                "desktop.ini".into(),
                "*.tmp".into(),
                "~$*".into(),
                ".DS_Store".into(),
            ],
        }
    }
}

impl SafetyConfig {
    pub fn to_rules(&self) -> SafetyRules {
        SafetyRules {
            max_file_size_mb: self.max_file_size_mb,
            max_delete_count_per_commit: self.max_delete_count_per_commit,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RepoConfig {
    pub name: String,
    pub path: PathBuf,
    #[serde(default = "default_remote")]
    pub remote: String,
    #[serde(default = "default_branch")]
    pub branch: String,
    #[serde(default)]
    pub strategy: CommitStrategy,
    #[serde(default = "default_idle_commit_minutes")]
    pub idle_commit_minutes: u64,
    #[serde(default = "default_max_session_minutes")]
    pub max_session_minutes: u64,
    #[serde(default)]
    pub schedule_times: Vec<String>,
    #[serde(default = "default_remind_dirty_minutes")]
    pub remind_dirty_minutes: u64,
    #[serde(default)]
    pub conflict_strategy: ConflictStrategy,
}

impl RepoConfig {
    pub fn to_strategy_policy(&self) -> StrategyPolicy {
        let schedule_slots = self
            .schedule_times
            .iter()
            .filter_map(|s| parse_hh_mm(s).ok())
            .collect();
        StrategyPolicy {
            strategy: self.strategy,
            idle_commit_minutes: self.idle_commit_minutes,
            max_session_minutes: self.max_session_minutes,
            schedule_slots,
            remind_dirty_minutes: self.remind_dirty_minutes,
        }
    }
}

fn default_remote() -> String {
    "origin".to_string()
}

fn default_branch() -> String {
    "main".to_string()
}

fn default_idle_commit_minutes() -> u64 {
    25
}

fn default_max_session_minutes() -> u64 {
    120
}

fn default_remind_dirty_minutes() -> u64 {
    60
}

impl AppConfig {
    /// Resolve default external runtime directory (`%APPDATA%\sync-tool` on Windows).
    pub fn default_app_dir() -> Result<PathBuf> {
        let base = BaseDirs::new().context("无法获取系统用户配置目录")?;
        Ok(base.config_dir().join("sync-tool"))
    }

    pub fn default_config_path() -> Result<PathBuf> {
        Ok(Self::default_app_dir()?.join("config.toml"))
    }

    pub fn default_log_dir() -> Result<PathBuf> {
        Ok(Self::default_app_dir()?.join("logs"))
    }

    pub fn load_from_path(path: &Path) -> Result<Self> {
        let content = fs::read_to_string(path)
            .with_context(|| format!("无法读取配置文件: {}", path.display()))?;
        let config: Self = toml::from_str(&content)
            .with_context(|| format!("配置文件 TOML 语法或字段错误: {}", path.display()))?;
        config.validate()?;
        Ok(config)
    }

    pub fn effective_machine_name(&self) -> String {
        if let Some(name) = &self.general.machine_name {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                return sanitize_branch_token(trimmed);
            }
        }
        std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .map(|s| sanitize_branch_token(&s))
            .unwrap_or_else(|_| "PC".to_string())
    }

    pub fn validate(&self) -> Result<()> {
        if self.general.poll_interval_seconds < 30 {
            bail!("general.poll_interval_seconds 不能小于 30 秒");
        }
        if self.general.git_timeout_seconds < 5 {
            bail!("general.git_timeout_seconds 不能小于 5 秒");
        }
        if self.repos.is_empty() {
            bail!("至少需要配置一个 [[repos]] 仓库");
        }

        let mut names = HashSet::new();
        for repo in &self.repos {
            if repo.name.trim().is_empty() {
                bail!("仓库 name 不能为空");
            }
            if !names.insert(repo.name.clone()) {
                bail!("存在重复的仓库名称: {}", repo.name);
            }
            if repo.remote.trim().is_empty() || repo.branch.trim().is_empty() {
                bail!("仓库 {} 的 remote 和 branch 不能为空", repo.name);
            }
            match repo.strategy {
                CommitStrategy::Session => {
                    if repo.idle_commit_minutes == 0 {
                        bail!("仓库 {} 的 idle_commit_minutes 必须大于 0", repo.name);
                    }
                    if repo.max_session_minutes < repo.idle_commit_minutes {
                        bail!(
                            "仓库 {} 的 max_session_minutes ({}) 不能小于 idle_commit_minutes ({})",
                            repo.name,
                            repo.max_session_minutes,
                            repo.idle_commit_minutes
                        );
                    }
                }
                CommitStrategy::Scheduled => {
                    if repo.schedule_times.is_empty() {
                        bail!(
                            "仓库 {} 使用 scheduled 策略时必须配置至少一个 schedule_times（如 \"12:00\"）",
                            repo.name
                        );
                    }
                    for slot in &repo.schedule_times {
                        parse_hh_mm(slot).map_err(|msg| {
                            anyhow!("仓库 {} 的定时时间格式无效 ({}): {}", repo.name, slot, msg)
                        })?;
                    }
                }
                CommitStrategy::Assist => {
                    if repo.remind_dirty_minutes == 0 {
                        bail!("仓库 {} 的 remind_dirty_minutes 必须大于 0", repo.name);
                    }
                }
            }
        }
        Ok(())
    }
}

fn sanitize_branch_token(input: &str) -> String {
    let cleaned: String = input
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "PC".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multi_strategy_config() {
        let raw = r#"
[general]
poll_interval_seconds = 300
git_timeout_seconds = 30

[[repos]]
name = "notes"
path = "C:\\Notes"
strategy = "session"
idle_commit_minutes = 20
max_session_minutes = 120

[[repos]]
name = "archive"
path = "D:\\Archive"
strategy = "scheduled"
schedule_times = ["12:00", "23:00"]

[[repos]]
name = "code"
path = "E:\\Code"
strategy = "assist"
remind_dirty_minutes = 45
"#;
        let cfg: AppConfig = toml::from_str(raw).expect("valid TOML");
        cfg.validate().expect("valid config");
        assert_eq!(cfg.repos.len(), 3);
        assert_eq!(cfg.repos[0].strategy, CommitStrategy::Session);
        assert_eq!(cfg.repos[1].strategy, CommitStrategy::Scheduled);
        assert_eq!(cfg.repos[2].strategy, CommitStrategy::Assist);
    }
}
