use thiserror::Error;

/// Strong-typed errors returned by Git infrastructure implementations.
#[derive(Debug, Error)]
pub enum GitError {
    #[error("未找到 git 可执行文件: {0}")]
    NotFound(String),
    #[error("无法启动 git.exe: {0}")]
    SpawnFailed(String),
    #[error("git 命令超时 ({timeout_secs}s): git {args}")]
    Timeout { args: String, timeout_secs: u64 },
    #[error("git 命令执行失败 (exit={code:?}): git {args}\n{stderr}")]
    CommandFailed {
        args: String,
        code: Option<i32>,
        stderr: String,
    },
}

/// Pure domain errors raised when safety fuses trip before auto-committing.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SafetyViolation {
    #[error("单次删除文件数 ({actual}) 超过安全阈值 ({limit})")]
    TooManyDeletions { actual: usize, limit: usize },
    #[error("文件 {path} 体积 ({size_mb}) 超过上限 ({limit_mb} MB)")]
    FileTooLarge {
        path: String,
        size_mb: String,
        limit_mb: u64,
    },
}

/// Strong-typed configuration loading, validation, and atomic persistence errors.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("无法获取系统用户配置目录")]
    AppDirUnavailable,
    #[error("无法读取配置文件 {path}: {source}")]
    ReadFailed {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("无法写入配置文件 {path}: {source}")]
    WriteFailed {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("配置文件 TOML 语法或字段错误 ({path}): {message}")]
    ParseFailed { path: String, message: String },
    #[error("序列化配置失败: {0}")]
    SerializeFailed(String),
    #[error("配置校验失败: {0}")]
    Validation(String),
}

/// Strong-typed errors for the external cross-restart state ledger (`state.toml`).
#[derive(Debug, Error)]
pub enum StateStoreError {
    #[error("无法读取状态账本 {path}: {source}")]
    ReadFailed {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("无法写入状态账本 {path}: {source}")]
    WriteFailed {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("状态账本 TOML 解析失败 ({path}): {message}")]
    ParseFailed { path: String, message: String },
    #[error("状态账本序列化失败: {0}")]
    SerializeFailed(String),
}

/// Strong-typed errors for filesystem watching and external logging infrastructure.
#[derive(Debug, Error)]
pub enum InfraError {
    #[error("无法为仓库 {repo} 创建文件监听器: {message}")]
    WatcherInit { repo: String, message: String },
    #[error("无法监听仓库 {repo} 的目录 ({path}): {message}")]
    WatcherWatch {
        repo: String,
        path: String,
        message: String,
    },
    #[error("无法创建日志目录 {path}: {source}")]
    LogDirCreate {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("初始化日志订阅器失败: {0}")]
    LogInit(String),
}
