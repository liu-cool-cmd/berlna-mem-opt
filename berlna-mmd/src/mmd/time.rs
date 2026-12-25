// Copyright 2024, The Android Open Source Project
// Modified for berlna-mmd standalone daemon (Apache-2.0).
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0

//! Clock types based on `CLOCK_MONOTONIC` and `CLOCK_BOOTTIME` (ported from AOSP libmmd).

use std::time::Duration;

/// Mockable interface over `clock_gettime(2)`.
pub trait TimeApi {
    fn get_monotonic_time() -> MonotonicTime;
    fn get_boot_time() -> BootTime;
}

pub struct TimeApiImpl;

fn clock_gettime(clock_id: libc::clockid_t) -> Duration {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `ts` is a valid mutable stack allocation and both clock ids are valid on Linux.
    let rc = unsafe { libc::clock_gettime(clock_id, &mut ts) };
    assert_eq!(rc, 0, "clock_gettime failed");
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

impl TimeApi for TimeApiImpl {
    fn get_monotonic_time() -> MonotonicTime {
        MonotonicTime(clock_gettime(libc::CLOCK_MONOTONIC))
    }

    fn get_boot_time() -> BootTime {
        BootTime(clock_gettime(libc::CLOCK_BOOTTIME))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Debug)]
pub struct MonotonicTime(Duration);

impl MonotonicTime {
    pub fn saturating_duration_since(&self, earlier: Self) -> Duration {
        self.0.saturating_sub(earlier.0)
    }

    #[allow(dead_code)]
    #[cfg(test)]
    pub const fn from_duration(value: Duration) -> Self {
        Self(value)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Debug)]
pub struct BootTime(Duration);

impl BootTime {
    pub const ZERO: BootTime = BootTime(Duration::ZERO);

    pub fn saturating_duration_since(&self, earlier: Self) -> Duration {
        self.0.saturating_sub(earlier.0)
    }

    #[allow(dead_code)]
    pub fn checked_add(&self, duration: Duration) -> Option<Self> {
        self.0.checked_add(duration).map(Self)
    }

    pub fn checked_sub(&self, duration: Duration) -> Option<Self> {
        self.0.checked_sub(duration).map(Self)
    }

    pub fn as_secs(&self) -> u64 {
        self.0.as_secs()
    }

    #[cfg(test)]
    pub const fn from_duration(value: Duration) -> Self {
        Self(value)
    }
}
