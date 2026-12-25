// SPDX-License-Identifier: Apache-2.0
//! Standalone lightweight ZRAM recompression daemon for Motorola Edge 2021 (`berlna`).

mod config;
mod mmd;
mod psi;
mod sysfs;

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use config::Config;
use mmd::suspend_history::{SuspendHistory, SuspendMonitor};
use mmd::time::{TimeApi, TimeApiImpl};
use mmd::zram::idle::calculate_idle_time_from_meminfo;
use mmd::zram::recompression::{
    get_zram_recompression_status, mark_and_recompress, RecompMode, RecompRequest,
    ZramRecompressionStatus,
};
use mmd::zram::stats::ZramMmStat;
use mmd::zram::{RealSysfsZram, SysfsZramApi};
use psi::PsiWatcher;
use sysfs::{take_snapshot, DeviceSnapshot, ThermalCache};

const VERSION: &str = "1.0.1";
static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_signal(_sig: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

fn install_signal_handlers() {
    // SAFETY: signal handler only executes an async-signal-safe atomic store.
    unsafe {
        libc::signal(libc::SIGTERM, handle_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, handle_signal as *const () as libc::sighandler_t);
    }
}

#[derive(Default)]
struct Telemetry {
    cycles_ok: u64,
    cycles_skipped: u64,
    cycles_err: u64,
    psi_wakeups: u64,
    compacts: u64,
    total_compr_saved_bytes: i64,
    total_mem_saved_bytes: i64,
    last_action: String,
    last_reason: String,
}

#[derive(Debug, PartialEq, Eq)]
enum ForceMode {
    None,
    ScreenOff,
    ScreenOn,
}

fn decide_gate(
    cfg: &Config,
    snap: &DeviceSnapshot,
    mm: &ZramMmStat,
    screen_on: bool,
) -> Result<&'static str, &'static str> {
    if !cfg.enable_recompress {
        return Err("disabled");
    }
    if mm.orig_data_size < cfg.min_zram_orig_mb * 1024 * 1024 {
        return Err("zram_orig_low");
    }
    if !snap.charging && snap.battery_pct < cfg.min_battery_pct {
        return Err("battery_low");
    }
    if screen_on {
        if !cfg.screen_on_huge_enable {
            return Err("screen_on_disabled");
        }
        if snap.psi.full_avg10 > cfg.screen_on_max_psi_full
            && !(mm.mem_used_total >= cfg.screen_on_high_mem_mb * 1024 * 1024
                && snap.psi.full_avg10 <= cfg.screen_on_high_mem_max_psi_full)
        {
            return Err("psi_full_high");
        }
        let max_cpu = if mm.mem_used_total >= cfg.screen_on_high_mem_mb * 1024 * 1024 {
            cfg.screen_on_high_mem_max_cpu_mc
        } else {
            cfg.screen_on_max_cpu_mc
        };
        if snap.cpu_max_mc > max_cpu {
            return Err("cpu_hot");
        }
        if snap.skin_max_mc > cfg.screen_on_max_skin_mc {
            return Err("skin_hot");
        }
        let huge = mm.huge_pages.unwrap_or(0);
        let high_mem = mm.mem_used_total >= cfg.screen_on_high_mem_mb * 1024 * 1024;
        if huge < cfg.screen_on_min_huge_pages && !high_mem {
            return Err("below_screen_on_threshold");
        }
        if snap.psi.some_avg10 > cfg.screen_on_max_psi_some && !high_mem {
            return Err("psi_some_high");
        }
        Ok("screen_on_micro")
    } else {
        if snap.cpu_max_mc > cfg.screen_off_max_cpu_mc {
            return Err("cpu_hot");
        }
        if snap.skin_max_mc > cfg.screen_off_max_skin_mc {
            return Err("skin_hot");
        }
        Ok("screen_off_maint")
    }
}

fn is_oom(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::OutOfMemory || err.raw_os_error() == Some(libc::ENOMEM)
}

/// Ratio-normalized compressed-bytes savings between `before` and `after`,
/// removing noise from concurrent background swap-out during the maintenance pass.
fn normalized_compr_saved_bytes(before: &ZramMmStat, after: &ZramMmStat) -> i64 {
    let before_ratio = before.ratio();
    if before_ratio > 0.0 && after.orig_data_size > 0 {
        let expected_compr = (after.orig_data_size as f64 / before_ratio) as i64;
        expected_compr - after.compr_data_size as i64
    } else {
        before.compr_data_size as i64 - after.compr_data_size as i64
    }
}

fn should_compact(
    cfg: &Config,
    before: &ZramMmStat,
    after: &ZramMmStat,
    partial_oom: bool,
) -> (bool, i64) {
    let norm_saved = normalized_compr_saved_bytes(before, after);
    let huge_dropped = before
        .huge_pages
        .unwrap_or(0)
        .saturating_sub(after.huge_pages.unwrap_or(0));
    let min_saved = (cfg.compact_min_saved_kb * 1024) as i64;
    let trigger = partial_oom || norm_saved >= min_saved || huge_dropped >= 256;
    (trigger, norm_saved)
}

fn run_pass<Z: SysfsZramApi>(
    cfg: &Config,
    zram: &Z,
    thermal: &ThermalCache,
    suspend_history: &SuspendHistory,
    force_mode: &ForceMode,
    t: &mut Telemetry,
    psi_active: bool,
) {
    let snap = take_snapshot(thermal);
    let screen_on = match force_mode {
        ForceMode::ScreenOff => false,
        ForceMode::ScreenOn => true,
        ForceMode::None => snap.screen_on,
    };

    let status = get_zram_recompression_status(zram);
    let mm_before = match ZramMmStat::load(zram) {
        Ok(m) => m,
        Err(e) => {
            t.cycles_err += 1;
            t.last_action = "error".into();
            t.last_reason = format!("mm_stat: {e}");
            write_status(cfg, &snap, None, t, psi_active);
            return;
        }
    };

    match status {
        Ok(ZramRecompressionStatus::Activated) => {}
        Ok(ZramRecompressionStatus::NotConfigured) => {
            t.cycles_skipped += 1;
            t.last_action = "skip".into();
            t.last_reason = "recomp_not_configured".into();
            write_status(cfg, &snap, Some(&mm_before), t, psi_active);
            return;
        }
        Ok(ZramRecompressionStatus::Unsupported) => {
            t.cycles_skipped += 1;
            t.last_action = "skip".into();
            t.last_reason = "kernel_unsupported".into();
            write_status(cfg, &snap, Some(&mm_before), t, psi_active);
            return;
        }
        Err(e) => {
            t.cycles_err += 1;
            t.last_action = "error".into();
            t.last_reason = format!("status: {e}");
            write_status(cfg, &snap, Some(&mm_before), t, psi_active);
            return;
        }
    }

    let mode_label = match decide_gate(cfg, &snap, &mm_before, screen_on) {
        Ok(lbl) => lbl,
        Err(reason) => {
            t.cycles_skipped += 1;
            t.last_action = "skip".into();
            t.last_reason = reason.into();
            write_status(cfg, &snap, Some(&mm_before), t, psi_active);
            return;
        }
    };

    let now = TimeApiImpl::get_boot_time();
    let prio = if cfg.recomp_priority >= 1 {
        Some(cfg.recomp_priority)
    } else {
        None
    };
    let meminfo = sysfs::read_meminfo_raw();
    let idle_age = calculate_idle_time_from_meminfo(
        &meminfo,
        Duration::from_secs(cfg.idle_min_age_sec),
        Duration::from_secs(cfg.idle_max_age_sec),
    )
    .unwrap_or_else(|| Duration::from_secs(cfg.idle_min_age_sec));

    let mut actions = Vec::new();
    let mut had_err = None;
    let mut partial_oom = false;

    if !screen_on {
        if mm_before.huge_pages.unwrap_or(0) >= 256 && cfg.screen_off_huge_batch > 0 {
            let req = RecompRequest {
                mode: RecompMode::Huge,
                threshold_bytes: 0,
                max_pages: Some(cfg.screen_off_huge_batch),
                priority: prio,
            };
            if let Err(e) = mark_and_recompress(zram, &req, None, suspend_history, now) {
                if is_oom(&e) {
                    partial_oom = true;
                    actions.push(format!("huge({}:oom)", cfg.screen_off_huge_batch));
                } else {
                    had_err = Some(format!("huge: {e}"));
                }
            } else {
                actions.push(format!("huge({})", cfg.screen_off_huge_batch));
            }
        }
        if had_err.is_none() && !partial_oom && cfg.screen_off_idle_batch > 0 {
            let req = RecompRequest {
                mode: RecompMode::Idle,
                threshold_bytes: cfg.recomp_threshold_bytes,
                max_pages: Some(cfg.screen_off_idle_batch),
                priority: prio,
            };
            if let Err(e) = mark_and_recompress(zram, &req, Some(idle_age), suspend_history, now) {
                if is_oom(&e) {
                    partial_oom = true;
                    actions.push(format!("idle({}s,{}:oom)", idle_age.as_secs(), cfg.screen_off_idle_batch));
                } else {
                    had_err = Some(format!("idle: {e}"));
                }
            } else {
                actions.push(format!("idle({}s,{})", idle_age.as_secs(), cfg.screen_off_idle_batch));
            }
        }
    } else {
        if mm_before.huge_pages.unwrap_or(0) >= cfg.screen_on_min_huge_pages
            && cfg.screen_on_huge_batch > 0
        {
            let req = RecompRequest {
                mode: RecompMode::Huge,
                threshold_bytes: 0,
                max_pages: Some(cfg.screen_on_huge_batch),
                priority: prio,
            };
            if let Err(e) = mark_and_recompress(zram, &req, None, suspend_history, now) {
                if is_oom(&e) {
                    partial_oom = true;
                    actions.push(format!("huge({}:oom)", cfg.screen_on_huge_batch));
                } else {
                    had_err = Some(format!("on_huge: {e}"));
                }
            } else {
                actions.push(format!("huge({})", cfg.screen_on_huge_batch));
            }
        }
        if had_err.is_none()
            && !partial_oom
            && mm_before.mem_used_total >= cfg.screen_on_high_mem_mb * 1024 * 1024
            && cfg.screen_on_high_mem_idle_batch > 0
        {
            let req = RecompRequest {
                mode: RecompMode::Idle,
                threshold_bytes: cfg.recomp_threshold_bytes,
                max_pages: Some(cfg.screen_on_high_mem_idle_batch),
                priority: prio,
            };
            let short_age = Duration::from_secs(120.min(cfg.idle_min_age_sec));
            if let Err(e) = mark_and_recompress(zram, &req, Some(short_age), suspend_history, now) {
                if is_oom(&e) {
                    partial_oom = true;
                    actions.push(format!("idle({}s,{}:oom)", short_age.as_secs(), cfg.screen_on_high_mem_idle_batch));
                } else {
                    had_err = Some(format!("on_idle: {e}"));
                }
            } else {
                actions.push(format!(
                    "idle({}s,{})",
                    short_age.as_secs(),
                    cfg.screen_on_high_mem_idle_batch
                ));
            }
        }
    }

    let mut mm_after = ZramMmStat::load(zram).unwrap_or(mm_before);
    let (do_compact, norm_saved) = should_compact(cfg, &mm_before, &mm_after, partial_oom);
    if had_err.is_none() && do_compact {
        if zram.compact().is_ok() {
            t.compacts += 1;
            actions.push("compact".into());
            mm_after = ZramMmStat::load(zram).unwrap_or(mm_after);
        }
    }

    let compr_delta = normalized_compr_saved_bytes(&mm_before, &mm_after);
    let mem_delta = mm_before.mem_used_total as i64 - mm_after.mem_used_total as i64;
    t.total_compr_saved_bytes += compr_delta;
    t.total_mem_saved_bytes += mem_delta;

    if let Some(e) = had_err {
        t.cycles_err += 1;
        t.last_action = "error".into();
        t.last_reason = e;
    } else if actions.is_empty() {
        t.cycles_skipped += 1;
        t.last_action = "noop".into();
        t.last_reason = mode_label.into();
    } else {
        t.cycles_ok += 1;
        t.last_action = actions.join("+");
        let oom_tag = if partial_oom { ":partial_oom" } else { "" };
        t.last_reason = format!(
            "{mode_label}{oom_tag}:norm_saved_kb={}",
            norm_saved / 1024
        );
    }

    write_status(cfg, &snap, Some(&mm_after), t, psi_active);
}

fn write_status(
    cfg: &Config,
    snap: &DeviceSnapshot,
    mm: Option<&ZramMmStat>,
    t: &Telemetry,
    psi_active: bool,
) {
    let pid = std::process::id();
    let (orig, compr, mem, huge, compacted, ratio) = match mm {
        Some(m) => (
            m.orig_data_size,
            m.compr_data_size,
            m.mem_used_total,
            m.huge_pages.unwrap_or(0),
            m.pages_compacted,
            m.ratio(),
        ),
        None => (0, 0, 0, 0, 0, 0.0),
    };
    let text = format!(
        "version={VERSION}\n\
         pid={pid}\n\
         boot_sec={}\n\
         psi_poll={}\n\
         psi_wakeups={}\n\
         cycles_ok={}\n\
         cycles_skipped={}\n\
         cycles_err={}\n\
         compacts={}\n\
         total_compr_saved_bytes={}\n\
         total_mem_saved_bytes={}\n\
         last_action={}\n\
         last_reason={}\n\
         screen_on={}\n\
         charging={}\n\
         battery_pct={}\n\
         cpu_max_mc={}\n\
         skin_max_mc={}\n\
         psi_some_avg10={:.2}\n\
         psi_full_avg10={:.2}\n\
         zram_orig_bytes={orig}\n\
         zram_compr_bytes={compr}\n\
         zram_mem_used_bytes={mem}\n\
         zram_ratio={ratio:.2}\n\
         zram_huge_pages={huge}\n\
         zram_pages_compacted={compacted}\n",
        TimeApiImpl::get_boot_time().as_secs(),
        if psi_active { 1 } else { 0 },
        t.psi_wakeups,
        t.cycles_ok,
        t.cycles_skipped,
        t.cycles_err,
        t.compacts,
        t.total_compr_saved_bytes,
        t.total_mem_saved_bytes,
        t.last_action,
        t.last_reason,
        if snap.screen_on { 1 } else { 0 },
        if snap.charging { 1 } else { 0 },
        snap.battery_pct,
        snap.cpu_max_mc,
        snap.skin_max_mc,
        snap.psi.some_avg10,
        snap.psi.full_avg10,
    );
    let tmp = format!("{}.tmp", cfg.status_path);
    if fs::write(&tmp, text).is_ok() {
        let _ = fs::rename(&tmp, &cfg.status_path);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut cfg_path = "/data/adb/modules/berlna_mem_opt/config.conf".to_string();
    let mut once = false;
    let mut force_mode = ForceMode::None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--version" | "-V" => {
                println!("berlna-mmd {VERSION} (AOSP libmmd core + berlna PSI/thermal gating)");
                return;
            }
            "--config" | "-c" => {
                if let Some(p) = args.get(i + 1) {
                    cfg_path = p.clone();
                    i += 1;
                }
            }
            "--once" => once = true,
            "--force-mode" => {
                if let Some(m) = args.get(i + 1) {
                    force_mode = match m.as_str() {
                        "screen_off" => ForceMode::ScreenOff,
                        "screen_on" => ForceMode::ScreenOn,
                        _ => ForceMode::None,
                    };
                    i += 1;
                }
            }
            "--status" => {
                let cfg = Config::from_file(&cfg_path);
                match fs::read_to_string(&cfg.status_path) {
                    Ok(s) => print!("{s}"),
                    Err(e) => {
                        eprintln!("no status at {}: {e}", cfg.status_path);
                        std::process::exit(1);
                    }
                }
                return;
            }
            _ => {}
        }
        i += 1;
    }

    install_signal_handlers();
    let cfg = Config::from_file(&cfg_path);
    let zram = RealSysfsZram::new(&cfg.zram_device);
    let thermal = ThermalCache::discover();
    let mut suspend_monitor = SuspendMonitor::<TimeApiImpl>::new();
    let mut suspend_history = SuspendHistory::new();
    let mut telemetry = Telemetry::default();

    let psi = PsiWatcher::open(cfg.psi_trigger_stall_us, cfg.psi_trigger_window_us);

    if once {
        let (sd, now) = suspend_monitor.generate_suspend_duration();
        if !sd.is_zero() {
            suspend_history.record_suspend_duration(sd, now, Duration::from_secs(24 * 3600));
        }
        run_pass(
            &cfg,
            &zram,
            &thermal,
            &suspend_history,
            &force_mode,
            &mut telemetry,
            psi.is_active(),
        );
        return;
    }

    // Initial telemetry publish right at startup.
    let snap = take_snapshot(&thermal);
    let mm = ZramMmStat::load(&zram).ok();
    telemetry.last_action = "started".into();
    telemetry.last_reason = "init".into();
    write_status(&cfg, &snap, mm.as_ref(), &telemetry, psi.is_active());

    let mut last_pass_at = TimeApiImpl::get_boot_time();
    while !STOP.load(Ordering::SeqCst) {
        let is_on = sysfs::read_screen_on();
        let interval_sec = if is_on {
            cfg.screen_on_interval_sec
        } else {
            cfg.screen_off_interval_sec
        };
        let fired = psi.wait(Duration::from_secs(interval_sec));
        if STOP.load(Ordering::SeqCst) {
            break;
        }
        let now_boot = TimeApiImpl::get_boot_time();
        if fired {
            telemetry.psi_wakeups += 1;
            let min_cooldown = Duration::from_secs(if is_on { 20 } else { 60 });
            if now_boot.saturating_duration_since(last_pass_at) < min_cooldown {
                std::thread::sleep(Duration::from_secs(5));
                continue;
            }
        }
        let (sd, now) = suspend_monitor.generate_suspend_duration();
        if !sd.is_zero() {
            suspend_history.record_suspend_duration(sd, now, Duration::from_secs(24 * 3600));
        }
        run_pass(
            &cfg,
            &zram,
            &thermal,
            &suspend_history,
            &force_mode,
            &mut telemetry,
            psi.is_active(),
        );
        last_pass_at = TimeApiImpl::get_boot_time();
    }

    let snap = take_snapshot(&thermal);
    let mm = ZramMmStat::load(&zram).ok();
    telemetry.last_action = "stopped".into();
    telemetry.last_reason = "signal".into();
    write_status(&cfg, &snap, mm.as_ref(), &telemetry, psi.is_active());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_blocks_hot_screen_on() {
        let cfg = Config::default();
        let snap = DeviceSnapshot {
            screen_on: true,
            charging: true,
            battery_pct: 80,
            cpu_max_mc: 50000,
            skin_max_mc: 32000,
            psi: sysfs::PsiStats { some_avg10: 0.5, full_avg10: 0.1 },
        };
        let mm = ZramMmStat {
            orig_data_size: 2 * 1024 * 1024 * 1024,
            mem_used_total: 800 * 1024 * 1024,
            huge_pages: Some(5000),
            ..Default::default()
        };
        assert_eq!(decide_gate(&cfg, &snap, &mm, true), Err("cpu_hot"));
    }

    #[test]
    fn gate_allows_cool_screen_on_huge() {
        let cfg = Config::default();
        let snap = DeviceSnapshot {
            screen_on: true,
            charging: false,
            battery_pct: 60,
            cpu_max_mc: 37000,
            skin_max_mc: 30000,
            psi: sysfs::PsiStats { some_avg10: 1.0, full_avg10: 0.2 },
        };
        let mm = ZramMmStat {
            orig_data_size: 2 * 1024 * 1024 * 1024,
            mem_used_total: 800 * 1024 * 1024,
            huge_pages: Some(5000),
            ..Default::default()
        };
        assert_eq!(decide_gate(&cfg, &snap, &mm, true), Ok("screen_on_micro"));
    }

    #[test]
    fn gate_blocks_low_battery_unplugged() {
        let cfg = Config::default();
        let snap = DeviceSnapshot {
            screen_on: false,
            charging: false,
            battery_pct: 10,
            cpu_max_mc: 30000,
            skin_max_mc: 28000,
            psi: sysfs::PsiStats::default(),
        };
        let mm = ZramMmStat {
            orig_data_size: 2 * 1024 * 1024 * 1024,
            ..Default::default()
        };
        assert_eq!(decide_gate(&cfg, &snap, &mm, false), Err("battery_low"));
    }

    #[test]
    fn normalized_gain_handles_concurrent_swapout() {
        let before = ZramMmStat {
            orig_data_size: 4000,
            compr_data_size: 2000, // 2.0x
            huge_pages: Some(1000),
            ..Default::default()
        };
        let after = ZramMmStat {
            orig_data_size: 6000, // +2000 swapped out concurrently
            compr_data_size: 2800, // raw delta is -800, but expected at 2.0x is 3000 -> +200 saved!
            huge_pages: Some(600),
            ..Default::default()
        };
        assert_eq!(normalized_compr_saved_bytes(&before, &after), 200);
        let cfg = Config::default();
        let (compact, _) = should_compact(&cfg, &before, &after, false);
        assert!(compact); // huge_pages dropped by 400 >= 256
    }

    #[test]
    fn oom_detection_triggers_compact() {
        let err = std::io::Error::from_raw_os_error(libc::ENOMEM);
        assert!(is_oom(&err));
        let other = std::io::Error::from_raw_os_error(libc::EINVAL);
        assert!(!is_oom(&other));
        let z = ZramMmStat::default();
        assert!(should_compact(&Config::default(), &z, &z, true).0);
    }
}
