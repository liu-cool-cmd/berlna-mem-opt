// Copyright 2024, The Android Open Source Project
// Modified for berlna-mmd standalone daemon (Apache-2.0).

//! ZRAM sysfs stat parsers ported from AOSP libmmd `zram/stats.rs`.

use std::fmt;
use std::io;
use std::ops::Deref;

use crate::mmd::zram::SysfsZramApi;

#[derive(Debug)]
pub enum StatsError {
    Parse,
    Io(io::Error),
}

impl fmt::Display for StatsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StatsError::Parse => write!(f, "failed to parse zram stat"),
            StatsError::Io(e) => write!(f, "failed to read zram stat: {e}"),
        }
    }
}

impl From<io::Error> for StatsError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

fn parse_next<T: std::str::FromStr>(
    iter: &mut impl Iterator<Item = impl Deref<Target = str>>,
) -> Result<T, StatsError> {
    iter.next().ok_or(StatsError::Parse)?.parse().map_err(|_| StatsError::Parse)
}

fn parse_next_optional<T: std::str::FromStr>(
    iter: &mut impl Iterator<Item = impl Deref<Target = str>>,
) -> Result<Option<T>, StatsError> {
    iter.next().map(|v| v.parse()).transpose().map_err(|_| StatsError::Parse)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ZramMmStat {
    pub orig_data_size: u64,
    pub compr_data_size: u64,
    pub mem_used_total: u64,
    pub mem_limit: u64,
    pub mem_used_max: i64,
    pub same_pages: u64,
    pub pages_compacted: u64,
    pub huge_pages: Option<u64>,
    pub huge_pages_since: Option<u64>,
}

impl ZramMmStat {
    pub fn parse(contents: &str) -> Result<Self, StatsError> {
        let mut values = contents.split_whitespace();
        Ok(Self {
            orig_data_size: parse_next(&mut values)?,
            compr_data_size: parse_next(&mut values)?,
            mem_used_total: parse_next(&mut values)?,
            mem_limit: parse_next(&mut values)?,
            mem_used_max: parse_next(&mut values)?,
            same_pages: parse_next(&mut values)?,
            pages_compacted: parse_next(&mut values)?,
            huge_pages: parse_next_optional(&mut values)?,
            huge_pages_since: parse_next_optional(&mut values)?,
        })
    }

    pub fn load<Z: SysfsZramApi>(zram: &Z) -> Result<Self, StatsError> {
        Self::parse(&zram.read_mm_stat()?)
    }

    pub fn ratio(&self) -> f64 {
        if self.compr_data_size > 0 {
            self.orig_data_size as f64 / self.compr_data_size as f64
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_5_4_mm_stat() {
        let s = ZramMmStat::parse(
            "1191825408 330059490 347922432        0 359202816    17990     6753    12988\n",
        )
        .unwrap();
        assert_eq!(s.orig_data_size, 1191825408);
        assert_eq!(s.compr_data_size, 330059490);
        assert_eq!(s.mem_used_total, 347922432);
        assert_eq!(s.same_pages, 17990);
        assert_eq!(s.pages_compacted, 6753);
        assert_eq!(s.huge_pages, Some(12988));
        assert_eq!(s.huge_pages_since, None);
        assert!((s.ratio() - 3.61).abs() < 0.02);
    }

    #[test]
    fn parse_rejects_short() {
        assert!(ZramMmStat::parse("123 456").is_err());
    }
}
