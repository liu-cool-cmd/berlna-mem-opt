// SPDX-License-Identifier: Apache-2.0
//! Simple key=value config parser for `berlna-mmd`.

#[derive(Debug, Clone)]
pub struct Config {
    pub enable_recompress: bool,
    pub zram_device: String,
    pub recomp_priority: u32,
    pub recomp_threshold_bytes: u64,
    pub idle_min_age_sec: u64,
    pub idle_max_age_sec: u64,
    pub screen_off_interval_sec: u64,
    pub screen_off_huge_batch: u64,
    pub screen_off_idle_batch: u64,
    pub screen_off_max_cpu_mc: i32,
    pub screen_off_charging_max_cpu_mc: i32,
    pub screen_off_max_skin_mc: i32,
    pub screen_off_max_psi_full: f64,
    pub screen_off_settle_sec: u64,
    pub screen_on_huge_enable: bool,
    pub screen_on_interval_sec: u64,
    pub screen_on_huge_batch: u64,
    pub screen_on_max_cpu_mc: i32,
    pub screen_on_max_skin_mc: i32,
    pub screen_on_max_psi_some: f64,
    pub screen_on_max_psi_full: f64,
    pub screen_on_min_huge_pages: u64,
    pub screen_on_high_mem_mb: u64,
    pub screen_on_high_mem_idle_batch: u64,
    pub min_battery_pct: i32,
    pub min_zram_orig_mb: u64,
    pub compact_min_saved_kb: u64,
    pub compact_cooldown_sec: u64,
    pub psi_trigger_stall_us: u64,
    pub psi_trigger_window_us: u64,
    pub status_path: String,
    pub lock_path: String,
    pub recomp_chunk_pages: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enable_recompress: true,
            zram_device: "zram0".into(),
            recomp_priority: 1,
            recomp_threshold_bytes: 0,
            idle_min_age_sec: 180,
            idle_max_age_sec: 600,
            screen_off_interval_sec: 300,
            screen_off_huge_batch: 16384,
            screen_off_idle_batch: 24576,
            screen_off_max_cpu_mc: 45000,
            screen_off_charging_max_cpu_mc: 48000,
            screen_off_max_skin_mc: 38000,
            screen_off_max_psi_full: 2.0,
            screen_off_settle_sec: 60,
            screen_on_huge_enable: true,
            screen_on_interval_sec: 90,
            screen_on_huge_batch: 1024,
            screen_on_max_cpu_mc: 46000,
            screen_on_max_skin_mc: 36000,
            screen_on_max_psi_some: 3.0,
            screen_on_max_psi_full: 0.5,
            screen_on_min_huge_pages: 1024,
            screen_on_high_mem_mb: 1800,
            screen_on_high_mem_idle_batch: 0,
            min_battery_pct: 15,
            min_zram_orig_mb: 256,
            compact_min_saved_kb: 8192,
            compact_cooldown_sec: 300,
            psi_trigger_stall_us: 50000,
            psi_trigger_window_us: 1_000_000,
            status_path: "/dev/berlna_mmd.status".into(),
            lock_path: "/dev/berlna_mmd.lock".into(),
            recomp_chunk_pages: 4096,
        }
    }
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

impl Config {
    pub fn from_file(path: &str) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(_) => Self::default(),
        }
    }

    pub fn parse(text: &str) -> Self {
        let mut cfg = Self::default();
        for raw in text.lines() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let k = k.trim();
            let v = v.trim().trim_matches('"').trim_matches('\'');
            match k {
                "enable_recompress" | "ENABLE_RECOMPRESS" => {
                    if let Some(b) = parse_bool(v) {
                        cfg.enable_recompress = b;
                    }
                }
                "zram_device" | "ZRAM_DEVICE" => cfg.zram_device = v.to_string(),
                "recomp_priority" | "RECOMP_PRIORITY" => {
                    if let Ok(n) = v.parse() {
                        cfg.recomp_priority = n;
                    }
                }
                "recomp_threshold_bytes" | "RECOMP_THRESHOLD_BYTES" => {
                    if let Ok(n) = v.parse() {
                        cfg.recomp_threshold_bytes = n;
                    }
                }
                "idle_min_age_sec" | "IDLE_MIN_AGE_SEC" => {
                    if let Ok(n) = v.parse() {
                        cfg.idle_min_age_sec = n;
                    }
                }
                "idle_max_age_sec" | "IDLE_MAX_AGE_SEC" => {
                    if let Ok(n) = v.parse() {
                        cfg.idle_max_age_sec = n;
                    }
                }
                "screen_off_interval_sec" | "SCREEN_OFF_INTERVAL_SEC" => {
                    if let Ok(n) = v.parse::<u64>() {
                        cfg.screen_off_interval_sec = n.max(10);
                    }
                }
                "screen_off_huge_batch" | "SCREEN_OFF_HUGE_BATCH" => {
                    if let Ok(n) = v.parse() {
                        cfg.screen_off_huge_batch = n;
                    }
                }
                "screen_off_idle_batch" | "SCREEN_OFF_IDLE_BATCH" => {
                    if let Ok(n) = v.parse() {
                        cfg.screen_off_idle_batch = n;
                    }
                }
                "screen_off_max_cpu_mc" | "SCREEN_OFF_MAX_CPU_MC" => {
                    if let Ok(n) = v.parse() {
                        cfg.screen_off_max_cpu_mc = n;
                    }
                }
                "screen_off_charging_max_cpu_mc" | "SCREEN_OFF_CHARGING_MAX_CPU_MC" => {
                    if let Ok(n) = v.parse() {
                        cfg.screen_off_charging_max_cpu_mc = n;
                    }
                }
                "screen_off_max_skin_mc" | "SCREEN_OFF_MAX_SKIN_MC" => {
                    if let Ok(n) = v.parse() {
                        cfg.screen_off_max_skin_mc = n;
                    }
                }
                "screen_off_max_psi_full" | "SCREEN_OFF_MAX_PSI_FULL" => {
                    if let Ok(n) = v.parse() {
                        cfg.screen_off_max_psi_full = n;
                    }
                }
                "screen_off_settle_sec" | "SCREEN_OFF_SETTLE_SEC" => {
                    if let Ok(n) = v.parse() {
                        cfg.screen_off_settle_sec = n;
                    }
                }
                "screen_on_huge_enable" | "SCREEN_ON_HUGE_ENABLE" => {
                    if let Some(b) = parse_bool(v) {
                        cfg.screen_on_huge_enable = b;
                    }
                }
                "screen_on_interval_sec" | "SCREEN_ON_INTERVAL_SEC" => {
                    if let Ok(n) = v.parse::<u64>() {
                        cfg.screen_on_interval_sec = n.max(10);
                    }
                }
                "screen_on_huge_batch" | "SCREEN_ON_HUGE_BATCH" => {
                    if let Ok(n) = v.parse() {
                        cfg.screen_on_huge_batch = n;
                    }
                }
                "screen_on_max_cpu_mc" | "SCREEN_ON_MAX_CPU_MC" => {
                    if let Ok(n) = v.parse() {
                        cfg.screen_on_max_cpu_mc = n;
                    }
                }
                "screen_on_max_skin_mc" | "SCREEN_ON_MAX_SKIN_MC" => {
                    if let Ok(n) = v.parse() {
                        cfg.screen_on_max_skin_mc = n;
                    }
                }
                "screen_on_max_psi_some" | "SCREEN_ON_MAX_PSI_SOME" => {
                    if let Ok(n) = v.parse() {
                        cfg.screen_on_max_psi_some = n;
                    }
                }
                "screen_on_max_psi_full" | "SCREEN_ON_MAX_PSI_FULL" => {
                    if let Ok(n) = v.parse() {
                        cfg.screen_on_max_psi_full = n;
                    }
                }
                "screen_on_min_huge_pages" | "SCREEN_ON_MIN_HUGE_PAGES" => {
                    if let Ok(n) = v.parse() {
                        cfg.screen_on_min_huge_pages = n;
                    }
                }
                "screen_on_high_mem_mb" | "SCREEN_ON_HIGH_MEM_MB" => {
                    if let Ok(n) = v.parse() {
                        cfg.screen_on_high_mem_mb = n;
                    }
                }
                "screen_on_high_mem_idle_batch" | "SCREEN_ON_HIGH_MEM_IDLE_BATCH" => {
                    if let Ok(n) = v.parse() {
                        cfg.screen_on_high_mem_idle_batch = n;
                    }
                }
                // Deprecated in v1.0.3 (screen-on never loosens CPU/PSI under high mem);
                // silently ignored for backward compatibility with older config files.
                "screen_on_high_mem_max_cpu_mc"
                | "SCREEN_ON_HIGH_MEM_MAX_CPU_MC"
                | "screen_on_high_mem_max_psi_full"
                | "SCREEN_ON_HIGH_MEM_MAX_PSI_FULL" => {}
                "min_battery_pct" | "MIN_BATTERY_PCT" => {
                    if let Ok(n) = v.parse() {
                        cfg.min_battery_pct = n;
                    }
                }
                "min_zram_orig_mb" | "MIN_ZRAM_ORIG_MB" => {
                    if let Ok(n) = v.parse() {
                        cfg.min_zram_orig_mb = n;
                    }
                }
                "compact_min_saved_kb" | "COMPACT_MIN_SAVED_KB" => {
                    if let Ok(n) = v.parse() {
                        cfg.compact_min_saved_kb = n;
                    }
                }
                "compact_cooldown_sec" | "COMPACT_COOLDOWN_SEC" => {
                    if let Ok(n) = v.parse() {
                        cfg.compact_cooldown_sec = n;
                    }
                }
                "psi_trigger_stall_us" | "PSI_TRIGGER_STALL_US" => {
                    if let Ok(n) = v.parse() {
                        cfg.psi_trigger_stall_us = n;
                    }
                }
                "psi_trigger_window_us" | "PSI_TRIGGER_WINDOW_US" => {
                    if let Ok(n) = v.parse() {
                        cfg.psi_trigger_window_us = n;
                    }
                }
                "status_path" | "STATUS_PATH" => cfg.status_path = v.to_string(),
                "lock_path" | "LOCK_PATH" => cfg.lock_path = v.to_string(),
                "recomp_chunk_pages" | "RECOMP_CHUNK_PAGES" => {
                    if let Ok(n) = v.parse::<u64>() {
                        cfg.recomp_chunk_pages = n.max(256);
                    }
                }
                _ => {}
            }
        }
        if cfg.idle_max_age_sec < cfg.idle_min_age_sec {
            cfg.idle_max_age_sec = cfg.idle_min_age_sec;
        }
        cfg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_mixed_case_and_comments() {
        let txt = "
        # Header comment
        ENABLE_RECOMPRESS=1
        ZRAM_SIZE_MB=7680 # ignored by daemon
        screen_on_huge_batch=512
        screen_on_max_psi_some=3.5
        idle_min_age_sec=200
        idle_max_age_sec=100
        ";
        let c = Config::parse(txt);
        assert!(c.enable_recompress);
        assert_eq!(c.screen_on_huge_batch, 512);
        assert!((c.screen_on_max_psi_some - 3.5).abs() < 1e-6);
        assert_eq!(c.idle_min_age_sec, 200);
        assert_eq!(c.idle_max_age_sec, 200);
    }

    #[test]
    fn parse_lock_path_chunk_clamping_and_v103_defaults() {
        let d = Config::default();
        assert_eq!(d.lock_path, "/dev/berlna_mmd.lock");
        assert_eq!(d.recomp_threshold_bytes, 0);
        assert_eq!(d.recomp_chunk_pages, 4096);
        assert_eq!(d.screen_off_huge_batch, 16384);
        assert_eq!(d.screen_off_idle_batch, 24576);
        assert_eq!(d.screen_off_max_cpu_mc, 45000);
        assert_eq!(d.screen_off_charging_max_cpu_mc, 48000);
        assert!((d.screen_off_max_psi_full - 2.0).abs() < 1e-6);
        assert_eq!(d.screen_off_settle_sec, 60);
        assert_eq!(d.screen_on_max_cpu_mc, 46000);
        assert!((d.screen_on_max_psi_some - 3.0).abs() < 1e-6);
        assert!((d.screen_on_max_psi_full - 0.5).abs() < 1e-6);
        assert_eq!(d.screen_on_high_mem_idle_batch, 0);
        assert_eq!(d.compact_min_saved_kb, 8192);
        assert_eq!(d.compact_cooldown_sec, 300);

        let c = Config::parse(
            "LOCK_PATH=/tmp/test.lock\n\
             RECOMP_CHUNK_PAGES=0\n\
             SCREEN_OFF_CHARGING_MAX_CPU_MC=47500\n\
             SCREEN_OFF_MAX_PSI_FULL=1.5\n\
             SCREEN_OFF_SETTLE_SEC=45\n\
             COMPACT_COOLDOWN_SEC=600\n",
        );
        assert_eq!(c.lock_path, "/tmp/test.lock");
        assert_eq!(c.recomp_chunk_pages, 256);
        assert_eq!(c.screen_off_charging_max_cpu_mc, 47500);
        assert!((c.screen_off_max_psi_full - 1.5).abs() < 1e-6);
        assert_eq!(c.screen_off_settle_sec, 45);
        assert_eq!(c.compact_cooldown_sec, 600);

        let c2 = Config::parse("lock_path=/tmp/a.lock\nrecomp_chunk_pages=2048\n");
        assert_eq!(c2.lock_path, "/tmp/a.lock");
        assert_eq!(c2.recomp_chunk_pages, 2048);
    }
}
