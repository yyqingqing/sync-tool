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
    pub second: u8,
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
            hour: u8::try_from(zdt.hour()).unwrap_or(0),
            minute: u8::try_from(zdt.minute()).unwrap_or(0),
            second: u8::try_from(zdt.second()).unwrap_or(0),
        }
    }

    pub fn date_string(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    pub fn time_string(&self) -> String {
        format!("{:02}:{:02}:{:02}", self.hour, self.minute, self.second)
    }

    pub fn timestamp_string(&self) -> String {
        format!("{} {}", self.date_string(), self.time_string())
    }

    pub fn slot_key(&self, hour: u8, minute: u8) -> String {
        format_slot_key(self.year, self.month, self.day, hour, minute)
    }

    /// Return the most recent scheduled slot at or before `self` (looking back to yesterday's
    /// last slot if `self` is earlier than today's first slot).
    pub fn most_recent_passed_slot(&self, slots: &[(u8, u8)]) -> Option<String> {
        if slots.is_empty() {
            return None;
        }
        let mut sorted = slots.to_vec();
        sorted.sort_unstable();
        let now_hm = (self.hour, self.minute);

        if let Some(&(h, m)) = sorted.iter().rev().find(|&&(h, m)| (h, m) <= now_hm) {
            return Some(format_slot_key(self.year, self.month, self.day, h, m));
        }

        let (py, pm, pd) = prev_calendar_date(self.year, self.month, self.day);
        let &(last_h, last_m) = sorted.last()?;
        Some(format_slot_key(py, pm, pd, last_h, last_m))
    }
}

pub fn format_slot_key(year: i16, month: i8, day: i8, hour: u8, minute: u8) -> String {
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

fn prev_calendar_date(year: i16, month: i8, day: i8) -> (i16, i8, i8) {
    if day > 1 {
        return (year, month, day - 1);
    }
    let (prev_year, prev_month) = if month == 1 {
        (year - 1, 12)
    } else {
        (year, month - 1)
    };
    let prev_day = days_in_month(prev_year, prev_month);
    (prev_year, prev_month, prev_day)
}

fn days_in_month(year: i16, month: i8) -> i8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let y = i32::from(year);
            let is_leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
            if is_leap { 29 } else { 28 }
        }
        _ => 30,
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
    /// Confirmed scheduled slot persisted after a commit actually succeeds.
    last_scheduled_slot: Option<String>,
    /// Pending scheduled slot awaiting commit confirmation.
    pending_scheduled_slot: Option<String>,
    /// Last live-tick slot attempted, preventing 15s spam within the same minute on error.
    last_tick_attempt_slot: Option<String>,
    last_reminded_at: Option<Instant>,
}

impl StrategyTracker {
    pub fn new(policy: StrategyPolicy) -> Self {
        Self {
            strategy: policy.strategy,
            idle_commit_window: Duration::from_secs(policy.idle_commit_minutes.saturating_mul(60)),
            max_session_window: Duration::from_secs(policy.max_session_minutes.saturating_mul(60)),
            schedule_slots: policy.schedule_slots,
            remind_dirty_window: Duration::from_secs(
                policy.remind_dirty_minutes.saturating_mul(60),
            ),
            first_dirty_at: None,
            last_dirty_at: None,
            last_scheduled_slot: None,
            pending_scheduled_slot: None,
            last_tick_attempt_slot: None,
            last_reminded_at: None,
        }
    }

    pub fn with_last_scheduled_slot(mut self, slot: Option<String>) -> Self {
        self.last_scheduled_slot = slot;
        self
    }

    /// Update policy during hot-reload while preserving active dirty timers and recorded slot.
    pub fn update_policy(&mut self, policy: StrategyPolicy) {
        self.strategy = policy.strategy;
        self.idle_commit_window =
            Duration::from_secs(policy.idle_commit_minutes.saturating_mul(60));
        self.max_session_window =
            Duration::from_secs(policy.max_session_minutes.saturating_mul(60));
        self.schedule_slots = policy.schedule_slots;
        self.remind_dirty_window =
            Duration::from_secs(policy.remind_dirty_minutes.saturating_mul(60));
    }

    pub fn strategy(&self) -> CommitStrategy {
        self.strategy
    }

    pub fn is_dirty(&self) -> bool {
        self.last_dirty_at.is_some()
    }

    pub fn last_scheduled_slot(&self) -> Option<&str> {
        self.last_scheduled_slot.as_deref()
    }

    /// Promote any pending scheduled slot once a commit succeeds.
    pub fn confirm_commit(&mut self) {
        if let Some(slot) = self.pending_scheduled_slot.take() {
            self.last_scheduled_slot = Some(slot);
        }
    }

    /// Discard an uncommitted pending slot so failed attempts do not corrupt persisted slot state.
    pub fn discard_pending_slot(&mut self) {
        self.pending_scheduled_slot = None;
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

    /// Handle leftover uncommitted changes detected at application startup.
    /// - `Scheduled`: if `catch_up_missed` is enabled and the most recent passed slot has not been
    ///   confirmed yet, returns `CommitAndSync` and stages that slot as pending until commit succeeds.
    /// - `Session` / `Assist`: adopts the dirty state and begins countdowns cleanly.
    pub fn on_startup_dirty(
        &mut self,
        clock: ClockSnapshot,
        catch_up_missed: bool,
    ) -> StrategyAction {
        self.mark_dirty(clock.now);
        match self.strategy {
            CommitStrategy::Scheduled if catch_up_missed => {
                if let Some(recent_slot) = clock.most_recent_passed_slot(&self.schedule_slots) {
                    let already_covered = self
                        .last_scheduled_slot
                        .as_deref()
                        .is_some_and(|recorded| recorded >= recent_slot.as_str());
                    if !already_covered {
                        self.pending_scheduled_slot = Some(recent_slot);
                        return StrategyAction::CommitAndSync;
                    }
                }
                StrategyAction::None
            }
            CommitStrategy::Scheduled | CommitStrategy::Session | CommitStrategy::Assist => {
                StrategyAction::None
            }
        }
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
                        let already_done =
                            self.last_scheduled_slot.as_deref() == Some(key.as_str());
                        let already_tried_this_minute =
                            self.last_tick_attempt_slot.as_deref() == Some(key.as_str());
                        if !already_done && !already_tried_this_minute {
                            self.last_tick_attempt_slot = Some(key.clone());
                            self.pending_scheduled_slot = Some(key);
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
            schedule_slots: vec![(12, 0), (18, 0), (23, 0)],
            remind_dirty_minutes: 60,
        }
    }

    fn make_clock(
        now: Instant,
        year: i16,
        month: i8,
        day: i8,
        hour: u8,
        minute: u8,
    ) -> ClockSnapshot {
        ClockSnapshot {
            now,
            year,
            month,
            day,
            hour,
            minute,
            second: 0,
        }
    }

    #[test]
    fn session_waits_for_idle_window() {
        let mut tracker = StrategyTracker::new(sample_policy(CommitStrategy::Session));
        let start = Instant::now();
        tracker.mark_dirty(start);

        let before_idle = make_clock(start + Duration::from_secs(20 * 60), 2026, 12, 29, 10, 20);
        assert_eq!(tracker.on_tick(before_idle), StrategyAction::None);

        let after_idle = make_clock(start + Duration::from_secs(25 * 60), 2026, 12, 29, 10, 25);
        assert_eq!(tracker.on_tick(after_idle), StrategyAction::CommitAndSync);
    }

    #[test]
    fn scheduled_triggers_once_per_slot_and_only_records_after_commit_confirm() {
        let mut tracker = StrategyTracker::new(sample_policy(CommitStrategy::Scheduled));
        let start = Instant::now();
        tracker.mark_dirty(start);

        let noon = make_clock(start + Duration::from_secs(60), 2026, 12, 29, 12, 0);
        assert_eq!(tracker.on_tick(noon), StrategyAction::CommitAndSync);
        assert_eq!(tracker.last_scheduled_slot(), None);
        // Same-minute tick does not spam while uncommitted.
        assert_eq!(tracker.on_tick(noon), StrategyAction::None);
        tracker.confirm_commit();
        assert_eq!(tracker.last_scheduled_slot(), Some("2026-12-29 12:00"));
    }

    #[test]
    fn scheduled_catches_up_missed_overnight_slot_only_confirmed_on_success() {
        let mut tracker = StrategyTracker::new(sample_policy(CommitStrategy::Scheduled))
            .with_last_scheduled_slot(Some("2026-12-28 18:00".into()));
        let morning = make_clock(Instant::now(), 2026, 12, 29, 9, 0);

        // First attempt fails (e.g. NotReady): discarding pending keeps old confirmed slot intact.
        assert_eq!(
            tracker.on_startup_dirty(morning, true),
            StrategyAction::CommitAndSync
        );
        tracker.discard_pending_slot();
        assert_eq!(tracker.last_scheduled_slot(), Some("2026-12-28 18:00"));

        // Retry succeeds and confirms slot; subsequent call does not repeat.
        assert_eq!(
            tracker.on_startup_dirty(morning, true),
            StrategyAction::CommitAndSync
        );
        tracker.confirm_commit();
        assert_eq!(tracker.last_scheduled_slot(), Some("2026-12-28 23:00"));
        assert_eq!(
            tracker.on_startup_dirty(morning, true),
            StrategyAction::None
        );
    }

    #[test]
    fn session_adopts_startup_dirty_without_immediate_commit() {
        let mut tracker = StrategyTracker::new(sample_policy(CommitStrategy::Session));
        let start = Instant::now();
        let morning = make_clock(start, 2026, 12, 29, 9, 0);

        assert_eq!(
            tracker.on_startup_dirty(morning, true),
            StrategyAction::None
        );
        assert!(tracker.is_dirty());

        let after_idle = make_clock(start + Duration::from_secs(25 * 60), 2026, 12, 29, 9, 25);
        assert_eq!(tracker.on_tick(after_idle), StrategyAction::CommitAndSync);
    }

    #[test]
    fn prev_calendar_date_handles_year_and_leap_boundaries() {
        assert_eq!(prev_calendar_date(2026, 1, 1), (2025, 12, 31));
        assert_eq!(prev_calendar_date(2024, 3, 1), (2024, 2, 29));
        assert_eq!(prev_calendar_date(2026, 3, 1), (2026, 2, 28));
    }

    #[test]
    fn assist_never_auto_commits() {
        let mut tracker = StrategyTracker::new(sample_policy(CommitStrategy::Assist));
        let start = Instant::now();
        tracker.mark_dirty(start);

        let later = make_clock(start + Duration::from_secs(61 * 60), 2026, 12, 29, 11, 1);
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
