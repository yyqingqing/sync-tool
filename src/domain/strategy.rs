use std::time::{Duration, Instant};

use jiff::ZonedDateTime;

use crate::domain::model::CommitStrategy;

/// Decision produced by the per-repo commit strategy evaluator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrategyAction {
    None,
    /// Stage & commit working tree changes, then perform linear sync with remote.
    CommitAndSync,
    /// Pull remote updates (fast-forward only) and push any user-created manual commits.
    PullOrPushManual,
    /// Remind the user via tray/notification that uncommitted changes exist (`assist` mode).
    RemindDirty,
}

/// Pure configuration slice consumed by `StrategyTracker`.
#[derive(Debug, Clone)]
pub struct StrategyPolicy {
    pub strategy: CommitStrategy,
    pub idle_commit_minutes: u64,
    pub max_session_minutes: u64,
    pub schedule_slots: Vec<(u8, u8)>,
    pub remind_dirty_minutes: u64,
}

/// Runtime clock snapshot passed into strategy evaluation for deterministic testing.
#[derive(Debug, Clone, Copy)]
pub struct ClockSnapshot {
    pub now: Instant,
    pub year: i16,
    pub month: i8,
    pub day: i8,
    pub hour: u8,
    pub minute: u8,
}

impl ClockSnapshot {
    pub fn current() -> Self {
        let zdt = ZonedDateTime::now();
        let date = zdt.date();
        Self {
            now: Instant::now(),
            year: date.year(),
            month: date.month(),
            day: date.day(),
            hour: zdt.hour().max(0) as u8,
            minute: zdt.minute().max(0) as u8,
        }
    }

    fn slot_key(&self, hour: u8, minute: u8) -> (i16, i8, i8, u8, u8) {
        (self.year, self.month, self.day, hour, minute)
    }
}

/// Parse an `"HH:MM"` clock string into `(hour, minute)`.
pub fn parse_hh_mm(input: &str) -> Result<(u8, u8), String> {
    let parts: Vec<&str> = input.trim().split(':').collect();
    if parts.len() != 2 {
        return Err("期望格式为 HH:MM".to_string());
    }
    let hour: u8 = parts[0].parse().map_err(|_| "小时必须是数字".to_string())?;
    let minute: u8 = parts[1].parse().map_err(|_| "分钟必须是数字".to_string())?;
    if hour > 23 || minute > 59 {
        return Err("时间范围必须在 00:00 到 23:59 之间".to_string());
    }
    Ok((hour, minute))
}

/// Stateful per-repository commit cadence controller.
#[derive(Debug)]
pub struct StrategyTracker {
    strategy: CommitStrategy,
    idle_commit_window: Duration,
    max_session_window: Duration,
    schedule_slots: Vec<(u8, u8)>,
    remind_dirty_window: Duration,

    first_dirty_at: Option<Instant>,
    last_dirty_at: Option<Instant>,
    last_scheduled_slot: Option<(i16, i8, i8, u8, u8)>,
    last_reminded_at: Option<Instant>,
}

impl StrategyTracker {
    pub fn new(policy: StrategyPolicy) -> Self {
        Self {
            strategy: policy.strategy,
            idle_commit_window: Duration::from_secs(policy.idle_commit_minutes * 60),
            max_session_window: Duration::from_secs(policy.max_session_minutes * 60),
            schedule_slots: policy.schedule_slots,
            remind_dirty_window: Duration::from_secs(policy.remind_dirty_minutes * 60),
            first_dirty_at: None,
            last_dirty_at: None,
            last_scheduled_slot: None,
            last_reminded_at: None,
        }
    }

    pub fn strategy(&self) -> CommitStrategy {
        self.strategy
    }

    pub fn is_dirty(&self) -> bool {
        self.last_dirty_at.is_some()
    }

    pub fn mark_dirty(&mut self, now: Instant) {
        if self.first_dirty_at.is_none() {
            self.first_dirty_at = Some(now);
        }
        self.last_dirty_at = Some(now);
    }

    pub fn mark_clean(&mut self) {
        self.first_dirty_at = None;
        self.last_dirty_at = None;
        self.last_reminded_at = None;
    }

    pub fn on_tick(&mut self, clock: ClockSnapshot) -> StrategyAction {
        match self.strategy {
            CommitStrategy::Session => {
                let (Some(first), Some(last)) = (self.first_dirty_at, self.last_dirty_at) else {
                    return StrategyAction::None;
                };
                if clock.now.saturating_duration_since(last) >= self.idle_commit_window
                    || clock.now.saturating_duration_since(first) >= self.max_session_window
                {
                    StrategyAction::CommitAndSync
                } else {
                    StrategyAction::None
                }
            }
            CommitStrategy::Scheduled => {
                if !self.is_dirty() {
                    return StrategyAction::None;
                }
                for &(h, m) in &self.schedule_slots {
                    if clock.hour == h && clock.minute == m {
                        let key = clock.slot_key(h, m);
                        if self.last_scheduled_slot != Some(key) {
                            self.last_scheduled_slot = Some(key);
                            return StrategyAction::CommitAndSync;
                        }
                    }
                }
                StrategyAction::None
            }
            CommitStrategy::Assist => {
                let Some(first) = self.first_dirty_at else {
                    return StrategyAction::None;
                };
                if clock.now.saturating_duration_since(first) < self.remind_dirty_window {
                    return StrategyAction::None;
                }
                let already_reminded_recently = self.last_reminded_at.is_some_and(|t| {
                    clock.now.saturating_duration_since(t) < self.remind_dirty_window
                });
                if !already_reminded_recently {
                    self.last_reminded_at = Some(clock.now);
                    StrategyAction::RemindDirty
                } else {
                    StrategyAction::None
                }
            }
        }
    }

    pub fn on_session_flush(&mut self, now: Instant) -> StrategyAction {
        if !self.is_dirty() {
            return StrategyAction::PullOrPushManual;
        }
        match self.strategy {
            CommitStrategy::Session | CommitStrategy::Scheduled => StrategyAction::CommitAndSync,
            CommitStrategy::Assist => {
                self.last_reminded_at = Some(now);
                StrategyAction::RemindDirty
            }
        }
    }

    pub fn on_manual_sync(&self) -> StrategyAction {
        match self.strategy {
            CommitStrategy::Session | CommitStrategy::Scheduled => StrategyAction::CommitAndSync,
            CommitStrategy::Assist => StrategyAction::PullOrPushManual,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_policy(strategy: CommitStrategy) -> StrategyPolicy {
        StrategyPolicy {
            strategy,
            idle_commit_minutes: 25,
            max_session_minutes: 120,
            schedule_slots: vec![(12, 0), (23, 0)],
            remind_dirty_minutes: 60,
        }
    }

    #[test]
    fn session_waits_for_idle_window() {
        let mut tracker = StrategyTracker::new(sample_policy(CommitStrategy::Session));
        let start = Instant::now();
        tracker.mark_dirty(start);

        let before_idle = ClockSnapshot {
            now: start + Duration::from_secs(20 * 60),
            year: 2026,
            month: 12,
            day: 29,
            hour: 10,
            minute: 20,
        };
        assert_eq!(tracker.on_tick(before_idle), StrategyAction::None);

        let after_idle = ClockSnapshot {
            now: start + Duration::from_secs(25 * 60),
            ..before_idle
        };
        assert_eq!(tracker.on_tick(after_idle), StrategyAction::CommitAndSync);
    }

    #[test]
    fn scheduled_triggers_once_per_slot() {
        let mut tracker = StrategyTracker::new(sample_policy(CommitStrategy::Scheduled));
        let start = Instant::now();
        tracker.mark_dirty(start);

        let noon = ClockSnapshot {
            now: start + Duration::from_secs(60),
            year: 2026,
            month: 12,
            day: 29,
            hour: 12,
            minute: 0,
        };
        assert_eq!(tracker.on_tick(noon), StrategyAction::CommitAndSync);
        assert_eq!(tracker.on_tick(noon), StrategyAction::None);
    }

    #[test]
    fn assist_never_auto_commits() {
        let mut tracker = StrategyTracker::new(sample_policy(CommitStrategy::Assist));
        let start = Instant::now();
        tracker.mark_dirty(start);

        let later = ClockSnapshot {
            now: start + Duration::from_secs(61 * 60),
            year: 2026,
            month: 12,
            day: 29,
            hour: 11,
            minute: 1,
        };
        assert_eq!(tracker.on_tick(later), StrategyAction::RemindDirty);
        assert_eq!(tracker.on_manual_sync(), StrategyAction::PullOrPushManual);
    }

    #[test]
    fn validates_hh_mm_parsing() {
        assert!(parse_hh_mm("24:00").is_err());
        assert!(parse_hh_mm("12:60").is_err());
        assert_eq!(parse_hh_mm("09:05").unwrap(), (9, 5));
    }
}
