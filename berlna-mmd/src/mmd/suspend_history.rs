// Copyright 2024, The Android Open Source Project
// Modified for berlna-mmd standalone daemon (Apache-2.0).

//! Suspend duration tracker ported from AOSP libmmd `suspend_history.rs`.

use std::collections::VecDeque;
use std::marker::PhantomData;
use std::time::Duration;

use crate::mmd::time::{BootTime, MonotonicTime, TimeApi};

pub struct SuspendMonitor<T: TimeApi> {
    monotonic_time: MonotonicTime,
    boot_time: BootTime,
    negative_adjustment: Duration,
    _phantom_data: PhantomData<T>,
}

impl<T: TimeApi> SuspendMonitor<T> {
    pub fn new() -> Self {
        Self {
            monotonic_time: T::get_monotonic_time(),
            boot_time: T::get_boot_time(),
            negative_adjustment: Duration::ZERO,
            _phantom_data: PhantomData,
        }
    }

    pub fn generate_suspend_duration(&mut self) -> (Duration, BootTime) {
        let monotonic_time = T::get_monotonic_time();
        let boot_time = T::get_boot_time();

        let monotonic_diff = monotonic_time.saturating_duration_since(self.monotonic_time);
        let boot_diff = boot_time.saturating_duration_since(self.boot_time);

        let suspend_duration = if boot_diff < monotonic_diff {
            self.negative_adjustment =
                self.negative_adjustment.saturating_add(monotonic_diff - boot_diff);
            Duration::ZERO
        } else {
            let suspend_duration = boot_diff - monotonic_diff;
            if suspend_duration >= self.negative_adjustment {
                let adj = self.negative_adjustment;
                self.negative_adjustment = Duration::ZERO;
                suspend_duration - adj
            } else {
                self.negative_adjustment =
                    self.negative_adjustment.saturating_sub(suspend_duration);
                Duration::ZERO
            }
        };

        self.monotonic_time = monotonic_time;
        self.boot_time = boot_time;

        (suspend_duration, boot_time)
    }
}

impl<T: TimeApi> Default for SuspendMonitor<T> {
    fn default() -> Self {
        Self::new()
    }
}

struct Entry {
    suspend_duration: Duration,
    time: BootTime,
}

pub struct SuspendHistory {
    history: VecDeque<Entry>,
    total_awake_duration: Duration,
}

impl SuspendHistory {
    pub fn new() -> Self {
        let mut history = VecDeque::new();
        history.push_front(Entry { suspend_duration: Duration::ZERO, time: BootTime::ZERO });
        Self { history, total_awake_duration: Duration::ZERO }
    }

    pub fn record_suspend_duration(
        &mut self,
        suspend_duration: Duration,
        time: BootTime,
        max_idle_duration: Duration,
    ) {
        assert!(!self.history.is_empty());
        let awake_duration = time
            .saturating_duration_since(self.history.front().expect("history non-empty").time)
            .saturating_sub(suspend_duration);
        self.total_awake_duration = self.total_awake_duration.saturating_add(awake_duration);

        while self.total_awake_duration > max_idle_duration && self.history.len() >= 2 {
            let oldest_wake_at = self.history.pop_back().expect("history non-empty").time;
            let oldest_entry = self.history.back().expect("history has >=2 entries");
            let oldest_awake = oldest_entry
                .time
                .saturating_duration_since(oldest_wake_at)
                .saturating_sub(oldest_entry.suspend_duration);
            self.total_awake_duration = self.total_awake_duration.saturating_sub(oldest_awake);
        }

        self.history.push_front(Entry { suspend_duration, time });
    }

    pub fn calculate_total_suspend_duration(
        &self,
        target_idle_duration: Duration,
        now: BootTime,
    ) -> Duration {
        let Some(target_time) = now.checked_sub(target_idle_duration) else {
            return Duration::ZERO;
        };

        let mut total_suspend = Duration::ZERO;
        for entry in &self.history {
            let Some(adjusted) = target_time.checked_sub(total_suspend) else {
                break;
            };
            if entry.time > adjusted {
                total_suspend = total_suspend.saturating_add(entry.suspend_duration);
            } else {
                break;
            }
        }
        total_suspend
    }
}

impl Default for SuspendHistory {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjust_idle_for_suspend_gap() {
        let mut h = SuspendHistory::new();
        // Device boots, awake 100s, suspends 300s (at boot=400), awake 60s (now=460).
        h.record_suspend_duration(
            Duration::from_secs(300),
            BootTime::from_duration(Duration::from_secs(400)),
            Duration::from_secs(3600),
        );
        let extra = h.calculate_total_suspend_duration(
            Duration::from_secs(180),
            BootTime::from_duration(Duration::from_secs(460)),
        );
        assert_eq!(extra, Duration::from_secs(300));
    }

    #[test]
    fn no_adjust_when_no_overlap() {
        let mut h = SuspendHistory::new();
        h.record_suspend_duration(
            Duration::from_secs(300),
            BootTime::from_duration(Duration::from_secs(400)),
            Duration::from_secs(3600),
        );
        let extra = h.calculate_total_suspend_duration(
            Duration::from_secs(120),
            BootTime::from_duration(Duration::from_secs(1000)),
        );
        assert_eq!(extra, Duration::ZERO);
    }

    #[test]
    fn evicts_old_entries() {
        let mut h = SuspendHistory::new();
        for i in 1..=20 {
            h.record_suspend_duration(
                Duration::from_secs(10),
                BootTime::from_duration(Duration::from_secs(i * 100)),
                Duration::from_secs(500),
            );
        }
        assert!(h.history.len() <= 10);
    }
}
