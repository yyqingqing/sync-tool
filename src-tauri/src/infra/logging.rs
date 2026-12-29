use std::collections::VecDeque;
use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer;
use tracing_subscriber::fmt as tracing_fmt;
use tracing_subscriber::layer::Context;
use tracing_subscriber::prelude::*;

use crate::domain::error::InfraError;
use crate::domain::model::LogEntry;
use crate::domain::strategy::ClockSnapshot;

const MAX_RECENT_LOGS: usize = 500;
const MAX_LOG_FILES: usize = 14;
const MAX_LOG_ENTRY_BYTES: usize = 4096;

/// Thread-safe bounded ring buffer retaining recent structured logs for live UI inspection.
#[derive(Debug, Clone)]
pub struct LogRingBuffer {
    entries: Arc<Mutex<VecDeque<LogEntry>>>,
    capacity: usize,
}

impl LogRingBuffer {
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: Arc::new(Mutex::new(VecDeque::with_capacity(capacity))),
            capacity: capacity.max(1),
        }
    }

    pub fn push(&self, entry: LogEntry) {
        if let Ok(mut guard) = self.entries.lock() {
            if guard.len() >= self.capacity {
                guard.pop_front();
            }
            guard.push_back(entry);
        }
    }

    /// Return up to `limit` most recent log entries in chronological order.
    pub fn recent(&self, limit: usize) -> Vec<LogEntry> {
        let Ok(guard) = self.entries.lock() else {
            return Vec::new();
        };
        let take = limit.min(guard.len());
        guard
            .iter()
            .skip(guard.len().saturating_sub(take))
            .cloned()
            .collect()
    }
}

struct RingBufferLayer {
    buffer: LogRingBuffer,
}

#[derive(Default)]
struct MessageVisitor {
    message: Option<String>,
    fields: Vec<String>,
}

impl Visit for MessageVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = Some(value.to_string());
        } else {
            self.fields.push(format!("{}={}", field.name(), value));
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.message = Some(format!("{value:?}"));
        } else {
            self.fields.push(format!("{}={value:?}", field.name()));
        }
    }
}

impl<S: Subscriber> Layer<S> for RingBufferLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);

        let base = visitor.message.unwrap_or_default();
        let formatted = if visitor.fields.is_empty() {
            base
        } else if base.is_empty() {
            visitor.fields.join(" ")
        } else {
            format!("{base} ({})", visitor.fields.join(", "))
        };

        self.buffer.push(LogEntry {
            timestamp: ClockSnapshot::current().timestamp_string(),
            level: meta.level().to_string(),
            target: meta.target().to_string(),
            message: truncate_head_utf8(&formatted, MAX_LOG_ENTRY_BYTES),
        });
    }
}

fn truncate_head_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_string();
    }
    let mut end = max_bytes.min(input.len());
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    format!("{} ...[truncated]", &input[..end])
}

/// Initialize daily rolling file logging outside all managed Git repositories (retaining up to 14
/// daily log files), together with a bounded in-memory ring buffer for live log viewing.
pub fn init_logging(log_dir: &Path) -> Result<(WorkerGuard, LogRingBuffer), InfraError> {
    fs::create_dir_all(log_dir).map_err(|source| InfraError::LogDirCreate {
        path: log_dir.display().to_string(),
        source,
    })?;

    let file_appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("sync-tool.log")
        .max_log_files(MAX_LOG_FILES)
        .build(log_dir)
        .map_err(|e| InfraError::LogInit(format!("初始化滚动日志文件失败: {e}")))?;
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);

    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("sync_tool=info,notify=warn"));

    let ring = LogRingBuffer::new(MAX_RECENT_LOGS);
    let ring_layer = RingBufferLayer {
        buffer: ring.clone(),
    };

    let file_layer = tracing_fmt::layer()
        .with_ansi(false)
        .with_target(true)
        .with_writer(non_blocking);

    #[cfg(debug_assertions)]
    {
        let stdout_layer = tracing_fmt::layer().with_target(true);
        tracing_subscriber::registry()
            .with(env_filter)
            .with(file_layer)
            .with(ring_layer)
            .with(stdout_layer)
            .try_init()
            .map_err(|e| InfraError::LogInit(e.to_string()))?;
    }

    #[cfg(not(debug_assertions))]
    {
        tracing_subscriber::registry()
            .with(env_filter)
            .with(file_layer)
            .with(ring_layer)
            .try_init()
            .map_err(|e| InfraError::LogInit(e.to_string()))?;
    }

    Ok((guard, ring))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_evicts_oldest_entries_past_capacity() {
        let ring = LogRingBuffer::new(3);
        for i in 1..=5 {
            ring.push(LogEntry {
                timestamp: format!("2026-12-29 20:00:0{i}"),
                level: "INFO".into(),
                target: "sync_tool".into(),
                message: format!("msg-{i}"),
            });
        }
        let recent = ring.recent(10);
        assert_eq!(recent.len(), 3);
        assert_eq!(recent[0].message, "msg-3");
        assert_eq!(recent[2].message, "msg-5");
    }

    #[test]
    fn truncates_oversized_utf8_log_messages_cleanly() {
        let chinese = "中文日志内容".repeat(500);
        let truncated = truncate_head_utf8(&chinese, 64);
        assert!(truncated.ends_with(" ...[truncated]"));
        assert!(truncated.len() <= 64 + " ...[truncated]".len());
        assert_eq!(truncate_head_utf8("短消息", 64), "短消息");
    }
}
