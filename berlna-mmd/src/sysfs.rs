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
    pub screen_known: bool,
    pub charging: bool,
    pub battery_pct: Option<i32>,
    pub cpu_max_mc: Option<i32>,
    pub skin_max_mc: Option<i32>,
    pub psi: Option<PsiStats>,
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

    pub fn read_cpu_max_mc(&self) -> Option<i32> {
        read_max_temp(&self.cpu_zones)
    }

    pub fn read_skin_max_mc(&self) -> Option<i32> {
        read_max_temp(&self.skin_zones)
    }
}

fn read_max_temp(paths: &[String]) -> Option<i32> {
    if paths.is_empty() {
        return None;
    }
    let mut best: Option<i32> = None;
    let mut valid = 0usize;
    for p in paths {
        if let Ok(s) = fs::read_to_string(p) {
            if let Ok(v) = s.trim().parse::<i32>() {
                if v > 0 && v < 150_000 {
                    valid += 1;
                    if best.map_or(true, |b| v > b) {
                        best = Some(v);
                    }
                }
            }
        }
    }
    // Fail-safe: require all discovered zones to produce valid readings so a
    // partially unreadable thermal sensor cannot underestimate peak temperature.
    if valid == paths.len() {
        best
    } else {
        None
    }
}

pub fn read_screen_on() -> Option<bool> {
    let bl = "/sys/class/backlight/panel0-backlight/brightness";
    if Path::new(bl).exists() {
        if let Ok(s) = fs::read_to_string(bl) {
            if let Ok(v) = s.trim().parse::<i32>() {
                return Some(v > 0);
            }
        }
    }
    let dpms = "/sys/class/drm/card0-DSI-1/dpms";
    if let Ok(s) = fs::read_to_string(dpms) {
        let trimmed = s.trim();
        if trimmed.eq_ignore_ascii_case("On") {
            return Some(true);
        }
        if trimmed.eq_ignore_ascii_case("Off")
            || trimmed.eq_ignore_ascii_case("Standby")
            || trimmed.eq_ignore_ascii_case("Suspend")
        {
            return Some(false);
        }
    }
    None
}

pub fn read_battery() -> (bool, Option<i32>) {
    let status = fs::read_to_string("/sys/class/power_supply/battery/status")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let charging = status == "charging" || status == "full";
    let cap = fs::read_to_string("/sys/class/power_supply/battery/capacity")
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok())
        .filter(|&v| (0..=100).contains(&v));
    (charging, cap)
}

pub fn parse_psi(text: &str) -> Option<PsiStats> {
    let mut some_avg10: Option<f64> = None;
    let mut full_avg10: Option<f64> = None;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(kind) = parts.next() else {
            continue;
        };
        for kv in parts {
            if let Some(val_s) = kv.strip_prefix("avg10=") {
                if let Ok(v) = val_s.parse::<f64>() {
                    if !v.is_finite() || v < 0.0 {
                        return None;
                    }
                    if kind == "some" {
                        some_avg10 = Some(v);
                    } else if kind == "full" {
                        full_avg10 = Some(v);
                    }
                }
            }
        }
    }
    Some(PsiStats {
        some_avg10: some_avg10?,
        full_avg10: full_avg10?,
    })
}

pub fn read_psi() -> Option<PsiStats> {
    fs::read_to_string("/proc/pressure/memory")
        .ok()
        .and_then(|s| parse_psi(&s))
}

pub fn read_meminfo_raw() -> String {
    fs::read_to_string("/proc/meminfo").unwrap_or_default()
}

pub fn take_snapshot(thermal: &ThermalCache) -> DeviceSnapshot {
    let (charging, battery_pct) = read_battery();
    let screen = read_screen_on();
    DeviceSnapshot {
        screen_on: screen.unwrap_or(true),
        screen_known: screen.is_some(),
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
        let p = parse_psi(sample).expect("valid psi sample");
        assert!((p.some_avg10 - 1.23).abs() < 1e-6);
        assert!((p.full_avg10 - 0.45).abs() < 1e-6);
    }

    #[test]
    fn parse_psi_missing_field_returns_none() {
        assert!(parse_psi("").is_none());
        assert!(parse_psi("some avg10=1.23 avg60=1.63\n").is_none());
        assert!(parse_psi("full avg10=0.45 avg60=0.46\n").is_none());
        assert!(parse_psi("some avg10=bad\nfull avg10=0.1\n").is_none());
    }

    #[test]
    fn read_max_temp_rejects_partial_sensor_failure() {
        let p1 = format!("/tmp/berlna_temp1_{}", std::process::id());
        let p2 = format!("/tmp/berlna_temp2_missing_{}", std::process::id());
        let _ = fs::write(&p1, "42500\n");
        let _ = fs::remove_file(&p2);
        assert_eq!(read_max_temp(&[p1.clone()]), Some(42500));
        assert_eq!(read_max_temp(&[p1.clone(), p2.clone()]), None);
        assert_eq!(read_max_temp(&[]), None);
        let _ = fs::remove_file(&p1);
    }
}
