// Copyright 2024, The Android Open Source Project
// Modified for berlna-mmd standalone daemon (Apache-2.0).

//! Idle-page marking & adaptive age calculation ported from AOSP libmmd `zram/idle.rs`.

use std::io;
use std::time::Duration;

use crate::mmd::zram::SysfsZramApi;

pub fn set_zram_idle_time<Z: SysfsZramApi>(zram: &Z, idle_age: Duration) -> io::Result<()> {
    zram.set_idle(&idle_age.as_secs().to_string())
}

pub fn parse_meminfo(content: &str) -> Option<(u64, u64)> {
    let mut total = None;
    let mut available = None;
    for line in content.lines() {
        let container = if line.starts_with("MemTotal:") {
            &mut total
        } else if line.starts_with("MemAvailable:") {
            &mut available
        } else {
            continue;
        };
        let Some(number_str) = line.split_whitespace().nth(1) else {
            continue;
        };
        let Ok(number) = number_str.parse::<u64>() else {
            continue;
        };
        *container = Some(number);
    }
    match (total, available) {
        (Some(t), Some(a)) if t > 0 => Some((t, a)),
        _ => None,
    }
}

/// Exponential decay from `max_idle` to `min_idle` based on RAM utilization (AOSP libmmd).
pub fn calculate_idle_time_from_meminfo(
    meminfo: &str,
    min_idle: Duration,
    max_idle: Duration,
) -> Option<Duration> {
    if min_idle > max_idle {
        return None;
    }
    let (total, available) = parse_meminfo(meminfo)?;
    let mem_utilization = (1.0 - (available as f64) / (total as f64)).clamp(0.0, 1.0);
    const LAMBDA: f64 = 5.0;
    let seconds = ((max_idle - min_idle).as_secs() as f64)
        * std::f64::consts::E.powf(-LAMBDA * mem_utilization)
        + (min_idle.as_secs() as f64);
    Some(Duration::from_secs(seconds as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_idle_aosp_formula() {
        let meminfo = "MemTotal: 8144296 kB\nMemAvailable: 346452 kB\n";
        let d = calculate_idle_time_from_meminfo(
            meminfo,
            Duration::from_secs(72000),
            Duration::from_secs(90000),
        )
        .unwrap();
        assert_eq!(d, Duration::from_secs(72150));
    }

    #[test]
    fn adaptive_idle_invalid() {
        assert!(calculate_idle_time_from_meminfo(
            "MemTotal: 0 kB\nMemAvailable: 1 kB\n",
            Duration::from_secs(10),
            Duration::from_secs(20),
        )
        .is_none());
        assert!(calculate_idle_time_from_meminfo(
            "MemTotal: 100 kB\nMemAvailable: 50 kB\n",
            Duration::from_secs(30),
            Duration::from_secs(20),
        )
        .is_none());
    }
}
