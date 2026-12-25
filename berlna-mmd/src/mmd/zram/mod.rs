// Copyright 2024, The Android Open Source Project
// Modified for berlna-mmd standalone daemon (Apache-2.0).

//! Sysfs interface abstraction for `/sys/block/<zram_dev>` (ported from AOSP libmmd).

pub mod idle;
pub mod recompression;
pub mod stats;

use std::io;

pub trait SysfsZramApi {
    #[allow(dead_code)]
    fn read_disksize(&self) -> io::Result<String>;
    fn read_mm_stat(&self) -> io::Result<String>;
    #[allow(dead_code)]
    fn read_bd_stat(&self) -> io::Result<String>;
    fn read_recomp_algorithm(&self) -> io::Result<String>;
    fn set_idle(&self, contents: &str) -> io::Result<()>;
    fn recompress(&self, contents: &str) -> io::Result<()>;
    fn compact(&self) -> io::Result<()>;
}

pub struct RealSysfsZram {
    base: String,
}

impl RealSysfsZram {
    pub fn new(dev_name: &str) -> Self {
        Self { base: format!("/sys/block/{dev_name}") }
    }
}

impl SysfsZramApi for RealSysfsZram {
    fn read_disksize(&self) -> io::Result<String> {
        std::fs::read_to_string(format!("{}/disksize", self.base))
    }

    fn read_mm_stat(&self) -> io::Result<String> {
        std::fs::read_to_string(format!("{}/mm_stat", self.base))
    }

    fn read_bd_stat(&self) -> io::Result<String> {
        std::fs::read_to_string(format!("{}/bd_stat", self.base))
    }

    fn read_recomp_algorithm(&self) -> io::Result<String> {
        std::fs::read_to_string(format!("{}/recomp_algorithm", self.base))
    }

    fn set_idle(&self, contents: &str) -> io::Result<()> {
        std::fs::write(format!("{}/idle", self.base), contents)
    }

    fn recompress(&self, contents: &str) -> io::Result<()> {
        std::fs::write(format!("{}/recompress", self.base), contents)
    }

    fn compact(&self) -> io::Result<()> {
        std::fs::write(format!("{}/compact", self.base), "1")
    }
}
