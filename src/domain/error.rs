use thiserror::Error;

/// Strong-typed errors returned by Git infrastructure implementations.
#[derive(Debug, Error)]
pub enum GitError {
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
