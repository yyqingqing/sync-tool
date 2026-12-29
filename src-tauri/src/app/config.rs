use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use directories::BaseDirs;
use serde::{Deserialize, Serialize};

use crate::domain::error::ConfigError;
use crate::domain::model::{CommitStrategy, ConflictStrategy};
use crate::domain::safety::{SafetyRules, is_unc_path};
use crate::domain::strategy::{StrategyPolicy, parse_hh_mm};

const MAX_POLL_INTERVAL_SECONDS: u64 = 86_400;
const MAX_GIT_TIMEOUT_SECONDS: u64 = 600;
const MAX_FILE_SIZE_MB_LIMIT: u64 = 10_240;
const MAX_DELETE_COUNT_LIMIT: usize = 100_000;
const MAX_IDLE_COMMIT_MINUTES: u64 = 1_440;
const MAX_SESSION_MINUTES_LIMIT: u64 = 10_080;
const MAX_REMIND_DIRTY_MINUTES: u64 = 10_080;

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Top-level application configuration loaded from `config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct AppConfig {
    #[serde(default)]
    pub general: GeneralConfig,
    #[serde(default)]
    pub safety: SafetyConfig,
    #[serde(default)]
    pub repos: Vec<RepoConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct GeneralConfig {
    /// Background lightweight `git fetch` interval in seconds.
    pub poll_interval_seconds: u64,
    /// Timeout for each Git command execution (both network and local) in seconds.
    pub git_timeout_seconds: u64,
    /// Flush dirty repos when Windows session locks (`Win+L`).
    pub sync_on_lock: bool,
    /// Flush dirty repos before Windows sleep or shutdown/logoff.
    pub sync_on_sleep_or_shutdown: bool,
    /// Trigger lightweight pull across all repos on unlock or resume from sleep.
    pub pull_on_unlock_or_wake: bool,
    /// Machine label used in commit messages and conflict backup branches.
    pub machine_name: Option<String>,
    /// Optional custom path to `git.exe`; defaults to `"git"` on `PATH`.
    pub git_path: Option<PathBuf>,
    /// Optional global commit subject template (`{{host}}`, `{{date}}`, `{{time}}`, `{{count}}`, `{{summary}}`).
    pub commit_message_template: Option<String>,
    /// Whether to append the categorized file list body below the commit subject.
    pub include_commit_body: bool,
    /// Whether `scheduled` repos catch up the most recent missed slot on startup when dirty.
    pub catch_up_missed_schedule: bool,
    /// Whether native OS notifications are enabled for high-signal alerts and assist reminders.
    pub notifications_enabled: bool,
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
            git_path: None,
            commit_message_template: None,
            include_commit_body: true,
            catch_up_missed_schedule: true,
            notifications_enabled: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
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

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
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
    /// Optional per-repo commit subject template overriding `general.commit_message_template`.
    #[serde(default)]
    pub commit_message_template: Option<String>,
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

    pub fn effective_commit_template<'a>(&'a self, general: &'a GeneralConfig) -> Option<&'a str> {
        self.commit_message_template
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                general
                    .commit_message_template
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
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
    pub fn default_app_dir() -> Result<PathBuf, ConfigError> {
        let base = BaseDirs::new().ok_or(ConfigError::AppDirUnavailable)?;
        Ok(base.config_dir().join("sync-tool"))
    }

    pub fn default_config_path() -> Result<PathBuf, ConfigError> {
        Ok(Self::default_app_dir()?.join("config.toml"))
    }

    pub fn default_state_path() -> Result<PathBuf, ConfigError> {
        Ok(Self::default_app_dir()?.join("state.toml"))
    }

    pub fn default_log_dir() -> Result<PathBuf, ConfigError> {
        Ok(Self::default_app_dir()?.join("logs"))
    }

    pub fn load_from_path(path: &Path) -> Result<Self, ConfigError> {
        let content = fs::read_to_string(path).map_err(|source| ConfigError::ReadFailed {
            path: path.display().to_string(),
            source,
        })?;
        let config: Self = toml::from_str(&content).map_err(|e| ConfigError::ParseFailed {
            path: path.display().to_string(),
            message: e.to_string(),
        })?;
        config.validate()?;
        Ok(config)
    }

    /// Load an existing config file, or initialize a default empty-repo `config.toml` on first run.
    pub fn load_or_create_default(path: &Path) -> Result<(Self, bool), ConfigError> {
        if !path.exists() {
            let default_cfg = Self::default();
            default_cfg.save_to_path(path)?;
            return Ok((default_cfg, true));
        }
        let cfg = Self::load_from_path(path)?;
        Ok((cfg, false))
    }

    /// Validate and atomically write `config.toml` using a same-directory temporary file + rename.
    pub fn save_to_path(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate()?;
        let rendered = toml::to_string_pretty(self)
            .map_err(|e| ConfigError::SerializeFailed(e.to_string()))?;

        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| ConfigError::WriteFailed {
                path: parent.display().to_string(),
                source,
            })?;
        }

        let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let salt = (&TEMP_FILE_SEQ as *const AtomicU64 as usize) ^ (seq as usize);
        let tmp_name = format!(
            ".{}.tmp.{salt:x}.{nanos}.{seq}",
            path.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("config.toml"),
        );
        let tmp_path = path.with_file_name(tmp_name);
        write_and_sync_temp_file(&tmp_path, rendered.as_bytes()).map_err(|source| {
            let _ = fs::remove_file(&tmp_path);
            ConfigError::WriteFailed {
                path: tmp_path.display().to_string(),
                source,
            }
        })?;
        rename_with_windows_retry(&tmp_path, path).map_err(|source| {
            let _ = fs::remove_file(&tmp_path);
            ConfigError::WriteFailed {
                path: path.display().to_string(),
                source,
            }
        })?;
        Ok(())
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

    pub fn validate(&self) -> Result<(), ConfigError> {
        validate_general(&self.general)?;
        validate_safety(&self.safety)?;

        let mut names = HashSet::new();
        let mut paths = HashSet::new();
        for repo in &self.repos {
            validate_repo(repo, &mut names, &mut paths)?;
        }
        Ok(())
    }
}

fn validate_general(general: &GeneralConfig) -> Result<(), ConfigError> {
    if general.poll_interval_seconds < 30
        || general.poll_interval_seconds > MAX_POLL_INTERVAL_SECONDS
    {
        return Err(ConfigError::Validation(format!(
            "general.poll_interval_seconds 必须在 30 ~ {MAX_POLL_INTERVAL_SECONDS} 秒之间"
        )));
    }
    if general.git_timeout_seconds < 5 || general.git_timeout_seconds > MAX_GIT_TIMEOUT_SECONDS {
        return Err(ConfigError::Validation(format!(
            "general.git_timeout_seconds 必须在 5 ~ {MAX_GIT_TIMEOUT_SECONDS} 秒之间"
        )));
    }
    if let Some(git_path) = &general.git_path {
        let raw = git_path.to_string_lossy();
        if raw.trim().is_empty() {
            return Err(ConfigError::Validation(
                "general.git_path 不能为空白字符串（若使用系统 PATH 请省略该字段）".to_string(),
            ));
        }
        if raw.chars().any(char::is_control) {
            return Err(ConfigError::Validation(
                "general.git_path 不能包含控制字符".to_string(),
            ));
        }
        if is_unc_path(git_path) {
            return Err(ConfigError::Validation(
                "general.git_path 不允许指向网络共享（UNC）路径".to_string(),
            ));
        }
    }
    if let Some(tpl) = &general.commit_message_template
        && tpl.trim().is_empty()
    {
        return Err(ConfigError::Validation(
            "general.commit_message_template 不能为空白字符串（若使用默认模板请省略该字段）"
                .to_string(),
        ));
    }
    Ok(())
}

fn validate_safety(safety: &SafetyConfig) -> Result<(), ConfigError> {
    if safety.max_file_size_mb == 0 || safety.max_file_size_mb > MAX_FILE_SIZE_MB_LIMIT {
        return Err(ConfigError::Validation(format!(
            "safety.max_file_size_mb 必须在 1 ~ {MAX_FILE_SIZE_MB_LIMIT} MB 之间"
        )));
    }
    if safety.max_delete_count_per_commit > MAX_DELETE_COUNT_LIMIT {
        return Err(ConfigError::Validation(format!(
            "safety.max_delete_count_per_commit 不能大于 {MAX_DELETE_COUNT_LIMIT}"
        )));
    }
    let mut seen_patterns = HashSet::new();
    for raw in &safety.ignore_patterns {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ConfigError::Validation(
                "safety.ignore_patterns 不能包含空白条目".to_string(),
            ));
        }
        if trimmed.chars().any(char::is_control) {
            return Err(ConfigError::Validation(
                "safety.ignore_patterns 不能包含控制字符".to_string(),
            ));
        }
        if trimmed == "*" || trimmed == "**" {
            return Err(ConfigError::Validation(
                "safety.ignore_patterns 禁止配置全盘通配符 '*' 或 '**'".to_string(),
            ));
        }
        if !seen_patterns.insert(trimmed.to_ascii_lowercase()) {
            return Err(ConfigError::Validation(format!(
                "safety.ignore_patterns 存在重复规则: {trimmed}"
            )));
        }
    }
    Ok(())
}

fn write_and_sync_temp_file(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(data)?;
    file.sync_all()
}

fn rename_with_windows_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    const MAX_ATTEMPTS: usize = 5;
    for attempt in 1..=MAX_ATTEMPTS {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) if attempt < MAX_ATTEMPTS && is_retryable_rename_error(&err) => {
                std::thread::sleep(Duration::from_millis(20 * attempt as u64));
            }
            Err(err) => return Err(err),
        }
    }
    unreachable!("loop always returns on attempt == MAX_ATTEMPTS")
}

fn is_retryable_rename_error(err: &std::io::Error) -> bool {
    if err.kind() == ErrorKind::PermissionDenied {
        return true;
    }
    // Windows ERROR_ACCESS_DENIED (5), ERROR_SHARING_VIOLATION (32), ERROR_LOCK_VIOLATION (33)
    matches!(err.raw_os_error(), Some(5 | 32 | 33))
}

fn validate_repo(
    repo: &RepoConfig,
    names: &mut HashSet<String>,
    paths: &mut HashSet<String>,
) -> Result<(), ConfigError> {
    if repo.name.trim().is_empty() {
        return Err(ConfigError::Validation("仓库 name 不能为空".to_string()));
    }
    if repo.name != repo.name.trim() {
        return Err(ConfigError::Validation(format!(
            "仓库名称不能包含首尾空白字符: {:?}",
            repo.name
        )));
    }
    if repo.name.chars().any(char::is_control) {
        return Err(ConfigError::Validation(
            "仓库名称不能包含控制字符（如换行或空字符）".to_string(),
        ));
    }
    if !names.insert(repo.name.clone()) {
        return Err(ConfigError::Validation(format!(
            "存在重复的仓库名称: {}",
            repo.name
        )));
    }

    let path_str = repo.path.to_string_lossy();
    if path_str.trim().is_empty() {
        return Err(ConfigError::Validation(format!(
            "仓库 {} 的 path 不能为空",
            repo.name
        )));
    }
    if path_str.chars().any(char::is_control) {
        return Err(ConfigError::Validation(format!(
            "仓库 {} 的 path 不能包含控制字符",
            repo.name
        )));
    }
    if !repo.path.is_absolute() {
        return Err(ConfigError::Validation(format!(
            "仓库 {} 的 path 必须为绝对路径: {}",
            repo.name,
            repo.path.display()
        )));
    }
    let normalized_path = normalize_repo_path_key(&repo.path);
    if !paths.insert(normalized_path) {
        return Err(ConfigError::Validation(format!(
            "仓库 {} 与其他仓库指向了相同的本地目录: {}",
            repo.name,
            repo.path.display()
        )));
    }

    validate_git_ref_name(&repo.name, "remote", &repo.remote)?;
    validate_git_ref_name(&repo.name, "branch", &repo.branch)?;

    if let Some(tpl) = &repo.commit_message_template
        && tpl.trim().is_empty()
    {
        return Err(ConfigError::Validation(format!(
            "仓库 {} 的 commit_message_template 不能为空白字符串",
            repo.name
        )));
    }

    match repo.strategy {
        CommitStrategy::Session => {
            if repo.idle_commit_minutes == 0 || repo.idle_commit_minutes > MAX_IDLE_COMMIT_MINUTES {
                return Err(ConfigError::Validation(format!(
                    "仓库 {} 的 idle_commit_minutes 必须在 1 ~ {MAX_IDLE_COMMIT_MINUTES} 之间",
                    repo.name
                )));
            }
            if repo.max_session_minutes > MAX_SESSION_MINUTES_LIMIT {
                return Err(ConfigError::Validation(format!(
                    "仓库 {} 的 max_session_minutes 不能超过 {MAX_SESSION_MINUTES_LIMIT}",
                    repo.name
                )));
            }
            if repo.max_session_minutes < repo.idle_commit_minutes {
                return Err(ConfigError::Validation(format!(
                    "仓库 {} 的 max_session_minutes ({}) 不能小于 idle_commit_minutes ({})",
                    repo.name, repo.max_session_minutes, repo.idle_commit_minutes
                )));
            }
        }
        CommitStrategy::Scheduled => {
            if repo.schedule_times.is_empty() {
                return Err(ConfigError::Validation(format!(
                    "仓库 {} 使用 scheduled 策略时必须配置至少一个 schedule_times（如 \"12:00\"）",
                    repo.name
                )));
            }
            let mut seen_slots = HashSet::new();
            for slot in &repo.schedule_times {
                let parsed = parse_hh_mm(slot).map_err(|msg| {
                    ConfigError::Validation(format!(
                        "仓库 {} 的定时时间格式无效 ({}): {}",
                        repo.name, slot, msg
                    ))
                })?;
                if !seen_slots.insert(parsed) {
                    return Err(ConfigError::Validation(format!(
                        "仓库 {} 的 schedule_times 包含重复时刻: {}",
                        repo.name, slot
                    )));
                }
            }
        }
        CommitStrategy::Assist => {
            if repo.remind_dirty_minutes == 0
                || repo.remind_dirty_minutes > MAX_REMIND_DIRTY_MINUTES
            {
                return Err(ConfigError::Validation(format!(
                    "仓库 {} 的 remind_dirty_minutes 必须在 1 ~ {MAX_REMIND_DIRTY_MINUTES} 之间",
                    repo.name
                )));
            }
        }
    }
    Ok(())
}

fn validate_git_ref_name(repo_name: &str, field: &str, value: &str) -> Result<(), ConfigError> {
    if value.trim().is_empty() {
        return Err(ConfigError::Validation(format!(
            "仓库 {repo_name} 的 {field} 不能为空"
        )));
    }
    if value.starts_with('-') {
        return Err(ConfigError::Validation(format!(
            "仓库 {repo_name} 的 {field} 不能以 '-' 开头: {value}"
        )));
    }
    let has_forbidden_char = value.chars().any(|c| {
        c.is_whitespace()
            || c.is_control()
            || matches!(c, '+' | ':' | '~' | '^' | '?' | '*' | '[' | '\\')
    });
    let has_forbidden_seq = value == "@"
        || value.starts_with('.')
        || value.ends_with('.')
        || value.starts_with('/')
        || value.ends_with('/')
        || value.ends_with(".lock")
        || value.contains("..")
        || value.contains("//")
        || value.contains("@{");
    if has_forbidden_char || has_forbidden_seq {
        return Err(ConfigError::Validation(format!(
            "仓库 {repo_name} 的 {field} 包含非法 Git 名称字符: {value}"
        )));
    }
    Ok(())
}

fn normalize_repo_path_key(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = resolved.to_string_lossy();
    let unified = raw.replace('/', "\\");
    let stripped = unified.strip_prefix(r"\\?\").unwrap_or(&unified);
    let trimmed = stripped.trim_end_matches('\\');
    let key = if trimmed.is_empty() {
        stripped
    } else {
        trimmed
    };
    if cfg!(windows) {
        key.to_ascii_lowercase()
    } else {
        key.to_string()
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

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn parses_multi_strategy_config_and_templates() {
        let raw = r#"
[general]
poll_interval_seconds = 300
git_timeout_seconds = 30
commit_message_template = "sync({{host}}): {{date}} {{summary}}"
include_commit_body = false
catch_up_missed_schedule = true

[[repos]]
name = "notes"
path = "C:\\Notes"
strategy = "session"
idle_commit_minutes = 20
max_session_minutes = 120
commit_message_template = "notes({{host}}): {{summary}}"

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
        assert!(!cfg.general.include_commit_body);
        assert_eq!(
            cfg.repos[0].effective_commit_template(&cfg.general),
            Some("notes({{host}}): {{summary}}")
        );
        assert_eq!(
            cfg.repos[1].effective_commit_template(&cfg.general),
            Some("sync({{host}}): {{date}} {{summary}}")
        );
    }

    #[test]
    fn allows_empty_repos_and_creates_default_config_atomically() {
        let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_dir = std::env::temp_dir().join(format!("sync-tool-cfg-test-{nanos}-{seq}"));
        let _ = fs::remove_dir_all(&tmp_dir);
        let _guard = TempDirGuard(tmp_dir.clone());
        let cfg_path = tmp_dir.join("config.toml");

        let (cfg, created) =
            AppConfig::load_or_create_default(&cfg_path).expect("auto-create default config");
        assert!(created);
        assert!(cfg.repos.is_empty());
        assert!(cfg_path.exists());

        let (reloaded, created_again) =
            AppConfig::load_or_create_default(&cfg_path).expect("reload existing config");
        assert!(!created_again);
        assert_eq!(reloaded, cfg);

        let mut invalid = cfg;
        invalid.safety.max_file_size_mb = 0;
        assert!(matches!(
            invalid.validate(),
            Err(ConfigError::Validation(_))
        ));
    }
}
