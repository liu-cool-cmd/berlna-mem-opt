// SPDX-License-Identifier: Apache-2.0
//! Hardware telemetry readers for Motorola Edge 2021 (`berlna`, SM7325).

use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Default)]
pub struct PsiStats {
    pub some_avg10: f64,
    pub full_avg10: f64,
}

#[derive(Debug, Clone, Default)]
pub struct DeviceSnapshot {
    pub screen_on: bool,
    pub charging: bool,
    pub battery_pct: i32,
    pub cpu_max_mc: i32,
    pub skin_max_mc: i32,
    pub psi: PsiStats,
}

pub struct ThermalCache {
    cpu_zones: Vec<String>,
    skin_zones: Vec<String>,
}

impl ThermalCache {
    pub fn discover() -> Self {
        let mut cpu_zones = Vec::new();
        let mut skin_zones = Vec::new();
        if let Ok(entries) = fs::read_dir("/sys/class/thermal") {
            for ent in entries.flatten() {
                let name = ent.file_name();
                let name_s = name.to_string_lossy();
                if !name_s.starts_with("thermal_zone") {
                    continue;
                }
                let base = ent.path();
                let ty = fs::read_to_string(base.join("type"))
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase();
                let temp_path = base.join("temp");
                if !temp_path.exists() {
                    continue;
                }
                if (ty.starts_with("cpu-") || ty.starts_with("cpuss-")) && ty.ends_with("-usr") {
                    cpu_zones.push(temp_path.to_string_lossy().into_owned());
                } else if ty == "msm-skin-therm-usr" || ty == "quiet_therm" {
                    skin_zones.push(temp_path.to_string_lossy().into_owned());
                }
            }
        }
        Self { cpu_zones, skin_zones }
    }

    pub fn read_cpu_max_mc(&self) -> i32 {
        read_max_temp(&self.cpu_zones)
    }

    pub fn read_skin_max_mc(&self) -> i32 {
        read_max_temp(&self.skin_zones)
    }
}

fn read_max_temp(paths: &[String]) -> i32 {
    let mut best = 0i32;
    for p in paths {
        if let Ok(s) = fs::read_to_string(p) {
            if let Ok(v) = s.trim().parse::<i32>() {
                if v > best && v < 150_000 {
                    best = v;
                }
            }
        }
    }
    best
}

pub fn read_screen_on() -> bool {
    let bl = "/sys/class/backlight/panel0-backlight/brightness";
    if Path::new(bl).exists() {
        if let Ok(s) = fs::read_to_string(bl) {
            if let Ok(v) = s.trim().parse::<i32>() {
                return v > 0;
            }
        }
    }
    let dpms = "/sys/class/drm/card0-DSI-1/dpms";
    if let Ok(s) = fs::read_to_string(dpms) {
        return s.trim().eq_ignore_ascii_case("On");
    }
    true
}

pub fn read_battery() -> (bool, i32) {
    let status = fs::read_to_string("/sys/class/power_supply/battery/status")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let charging = status == "charging" || status == "full";
    let cap = fs::read_to_string("/sys/class/power_supply/battery/capacity")
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok())
        .unwrap_or(100);
    (charging, cap)
}

pub fn parse_psi(text: &str) -> PsiStats {
    let mut out = PsiStats::default();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(kind) = parts.next() else {
            continue;
        };
        for kv in parts {
            if let Some(val_s) = kv.strip_prefix("avg10=") {
                if let Ok(v) = val_s.parse::<f64>() {
                    if kind == "some" {
                        out.some_avg10 = v;
                    } else if kind == "full" {
                        out.full_avg10 = v;
                    }
                }
            }
        }
    }
    out
}

pub fn read_psi() -> PsiStats {
    fs::read_to_string("/proc/pressure/memory")
        .map(|s| parse_psi(&s))
        .unwrap_or_default()
}

pub fn read_meminfo_raw() -> String {
    fs::read_to_string("/proc/meminfo").unwrap_or_default()
}

pub fn take_snapshot(thermal: &ThermalCache) -> DeviceSnapshot {
    let (charging, battery_pct) = read_battery();
    DeviceSnapshot {
        screen_on: read_screen_on(),
        charging,
        battery_pct,
        cpu_max_mc: thermal.read_cpu_max_mc(),
        skin_max_mc: thermal.read_skin_max_mc(),
        psi: read_psi(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_psi_sample() {
        let sample = "some avg10=1.23 avg60=1.63 avg300=1.15 total=5269615\n\
                      full avg10=0.45 avg60=0.46 avg300=0.27 total=1546468\n";
        let p = parse_psi(sample);
        assert!((p.some_avg10 - 1.23).abs() < 1e-6);
        assert!((p.full_avg10 - 0.45).abs() < 1e-6);
    }
}
