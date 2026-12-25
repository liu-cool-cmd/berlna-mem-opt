// Copyright 2024, The Android Open Source Project
// Modified for berlna-mmd standalone daemon (Apache-2.0).

//! ZRAM recompression command builder & policy ported from AOSP libmmd `zram/recompression.rs`,
//! extended with Linux 6.12+ `max_pages=` and `priority=` parameters for batched execution.

use std::io;
use std::time::Duration;

use crate::mmd::suspend_history::SuspendHistory;
use crate::mmd::time::BootTime;
use crate::mmd::zram::idle::set_zram_idle_time;
use crate::mmd::zram::SysfsZramApi;

#[derive(Debug, PartialEq, Eq)]
pub enum ZramRecompressionStatus {
    Unsupported,
    NotConfigured,
    Activated,
}

pub fn get_zram_recompression_status<Z: SysfsZramApi>(
    zram: &Z,
) -> io::Result<ZramRecompressionStatus> {
    match zram.read_recomp_algorithm() {
        Ok(s) => {
            if s.trim().is_empty() {
                Ok(ZramRecompressionStatus::NotConfigured)
            } else {
                Ok(ZramRecompressionStatus::Activated)
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(ZramRecompressionStatus::Unsupported),
        Err(e) => Err(e),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecompMode {
    Huge,
    Idle,
    #[allow(dead_code)]
    HugeIdle,
}

impl RecompMode {
    pub fn as_str(self) -> &'static str {
        match self {
            RecompMode::Huge => "huge",
            RecompMode::Idle => "idle",
            RecompMode::HugeIdle => "huge_idle",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RecompRequest {
    pub mode: RecompMode,
    pub threshold_bytes: u64,
    pub max_pages: Option<u64>,
    pub priority: Option<u32>,
}

impl RecompRequest {
    pub fn format_trigger(&self) -> String {
        let mut parts = vec![format!("type={}", self.mode.as_str())];
        if self.mode != RecompMode::Huge && self.threshold_bytes > 0 {
            parts.push(format!("threshold={}", self.threshold_bytes));
        }
        if let Some(mp) = self.max_pages {
            parts.push(format!("max_pages={mp}"));
        }
        if let Some(prio) = self.priority {
            if prio >= 1 {
                parts.push(format!("priority={prio}"));
            }
        }
        parts.join(" ")
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn mark_and_recompress<Z: SysfsZramApi>(
    zram: &Z,
    req: &RecompRequest,
    idle_age: Option<Duration>,
    suspend_history: &SuspendHistory,
    now: BootTime,
) -> io::Result<()> {
    if matches!(req.mode, RecompMode::Idle | RecompMode::HugeIdle) {
        let base_age = idle_age.unwrap_or(Duration::from_secs(180));
        let adjusted =
            base_age.saturating_add(suspend_history.calculate_total_suspend_duration(base_age, now));
        set_zram_idle_time(zram, adjusted)?;
    }
    let trigger = req.format_trigger();
    zram.recompress(&trigger)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct MockZram {
        recomp_alg: io::Result<String>,
        idle_writes: RefCell<Vec<String>>,
        recomp_writes: RefCell<Vec<String>>,
    }

    impl SysfsZramApi for MockZram {
        fn read_disksize(&self) -> io::Result<String> {
            Ok("8053063680\n".into())
        }
        fn read_mm_stat(&self) -> io::Result<String> {
            Ok("0 0 0 0 0 0 0 0\n".into())
        }
        fn read_bd_stat(&self) -> io::Result<String> {
            Ok("0 0 0\n".into())
        }
        fn read_recomp_algorithm(&self) -> io::Result<String> {
            match &self.recomp_alg {
                Ok(s) => Ok(s.clone()),
                Err(e) => Err(io::Error::new(e.kind(), e.to_string())),
            }
        }
        fn set_idle(&self, contents: &str) -> io::Result<()> {
            self.idle_writes.borrow_mut().push(contents.to_string());
            Ok(())
        }
        fn recompress(&self, contents: &str) -> io::Result<()> {
            self.recomp_writes.borrow_mut().push(contents.to_string());
            Ok(())
        }
        fn compact(&self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn trigger_format_huge_with_max_pages() {
        let req = RecompRequest {
            mode: RecompMode::Huge,
            threshold_bytes: 1024,
            max_pages: Some(1024),
            priority: Some(1),
        };
        assert_eq!(req.format_trigger(), "type=huge max_pages=1024 priority=1");
    }

    #[test]
    fn trigger_format_idle_with_threshold_and_max_pages() {
        let req = RecompRequest {
            mode: RecompMode::Idle,
            threshold_bytes: 1024,
            max_pages: Some(4096),
            priority: Some(1),
        };
        assert_eq!(req.format_trigger(), "type=idle threshold=1024 max_pages=4096 priority=1");
    }

    #[test]
    fn mark_and_recompress_adjusts_idle_for_suspend() {
        let mock = MockZram {
            recomp_alg: Ok("#1: lzo lzo-rle lz4 [zstd]\n".into()),
            idle_writes: RefCell::new(Vec::new()),
            recomp_writes: RefCell::new(Vec::new()),
        };
        let mut sh = SuspendHistory::new();
        sh.record_suspend_duration(
            Duration::from_secs(600),
            BootTime::from_duration(Duration::from_secs(700)),
            Duration::from_secs(3600),
        );
        let req = RecompRequest {
            mode: RecompMode::Idle,
            threshold_bytes: 1024,
            max_pages: Some(2048),
            priority: Some(1),
        };
        mark_and_recompress(
            &mock,
            &req,
            Some(Duration::from_secs(180)),
            &sh,
            BootTime::from_duration(Duration::from_secs(760)),
        )
        .unwrap();
        assert_eq!(*mock.idle_writes.borrow(), vec!["780"]);
        assert_eq!(
            *mock.recomp_writes.borrow(),
            vec!["type=idle threshold=1024 max_pages=2048 priority=1"]
        );
    }

    #[test]
    fn status_detection() {
        let m_ok = MockZram {
            recomp_alg: Ok("#1: [zstd]\n".into()),
            idle_writes: RefCell::new(vec![]),
            recomp_writes: RefCell::new(vec![]),
        };
        assert_eq!(
            get_zram_recompression_status(&m_ok).unwrap(),
            ZramRecompressionStatus::Activated
        );
        let m_empty = MockZram {
            recomp_alg: Ok("\n".into()),
            idle_writes: RefCell::new(vec![]),
            recomp_writes: RefCell::new(vec![]),
        };
        assert_eq!(
            get_zram_recompression_status(&m_empty).unwrap(),
            ZramRecompressionStatus::NotConfigured
        );
    }
}
