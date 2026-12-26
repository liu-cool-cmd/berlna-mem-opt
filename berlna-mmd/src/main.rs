// SPDX-License-Identifier: Apache-2.0
//! Standalone lightweight ZRAM recompression daemon for Motorola Edge 2021 (`berlna`).

mod config;
mod mmd;
mod psi;
mod sysfs;

use std::fs::{self, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::os::unix::io::{AsRawFd, RawFd};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::{Duration, Instant};

use config::Config;
use mmd::suspend_history::{SuspendHistory, SuspendMonitor};
use mmd::time::{BootTime, TimeApi, TimeApiImpl};
use mmd::zram::idle::{calculate_idle_time_from_meminfo, set_zram_idle_time};
use mmd::zram::recompression::{
    get_zram_recompression_status, RecompMode, RecompRequest, ZramRecompressionStatus,
};
use mmd::zram::stats::ZramMmStat;
use mmd::zram::{RealSysfsZram, SysfsZramApi};
use psi::{poll_sleep, PsiWaitResult, PsiWatcher};
use sysfs::{take_snapshot, DeviceSnapshot, ThermalCache};

const VERSION: &str = "1.0.3";
static STOP: AtomicBool = AtomicBool::new(false);
static WAKE_WR_FD: AtomicI32 = AtomicI32::new(-1);

struct WakePipe {
    rd: RawFd,
    wr: RawFd,
}

impl WakePipe {
    fn new() -> Option<Self> {
        let mut fds = [-1i32; 2];
        // SAFETY: valid 2-element array for pipe2.
        let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) };
        if rc != 0 {
            return None;
        }
        WAKE_WR_FD.store(fds[1], Ordering::Release);
        Some(Self { rd: fds[0], wr: fds[1] })
    }

    fn read_fd(&self) -> RawFd {
        self.rd
    }
}

impl Drop for WakePipe {
    fn drop(&mut self) {
        WAKE_WR_FD.store(-1, Ordering::Release);
        // SAFETY: owned valid file descriptors.
        unsafe {
            libc::close(self.rd);
            libc::close(self.wr);
        }
    }
}

struct InstanceLock {
    _file: fs::File,
}

impl InstanceLock {
    fn acquire(path: &str) -> Result<Self, String> {
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| format!("open lock {path}: {e}"))?;
        // SAFETY: file descriptor is valid for the lifetime of `file`.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            return if err.kind() == std::io::ErrorKind::WouldBlock
                || err.raw_os_error() == Some(libc::EWOULDBLOCK)
            {
                Err(format!("lock held at {path}"))
            } else {
                Err(format!("flock {path}: {err}"))
            };
        }
        let _ = file.set_len(0);
        let _ = file.seek(SeekFrom::Start(0));
        let _ = write!(file, "{}\n", std::process::id());
        let _ = file.flush();
        Ok(Self { _file: file })
    }
}

extern "C" fn handle_signal(_sig: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
    let fd = WAKE_WR_FD.load(Ordering::Acquire);
    if fd >= 0 {
        let b = 1u8;
        // SAFETY: POSIX write() on non-blocking pipe fd is async-signal-safe.
        unsafe {
            let _ = libc::write(fd, &b as *const u8 as *const libc::c_void, 1);
        }
    }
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
    cycles_partial: u64,
    cycles_skipped: u64,
    cycles_err: u64,
    psi_wakeups: u64,
    psi_reopen: u64,
    compacts: u64,
    compact_err: u64,
    total_compr_saved_bytes: i64,
    total_mem_saved_bytes: i64,
    last_batch_ms: u64,
    max_batch_ms: u64,
    pass_ms_last: u64,
    pass_ms_max: u64,
    chunks_aborted: u64,
    abort_screen: u64,
    abort_thermal: u64,
    abort_psi: u64,
    sensor_err: u64,
    compact_ms_last: u64,
    compact_ms_max: u64,
    last_compact_at: Option<BootTime>,
    screen_off_since: Option<BootTime>,
    cpu_hot_last_mc: i32,
    cpu_hot_b42_46: u64,
    cpu_hot_b46_50: u64,
    cpu_hot_b50_55: u64,
    cpu_hot_gt55: u64,
    last_action: String,
    last_reason: String,
}

impl Telemetry {
    fn record_cpu_hot(&mut self, cpu_mc: i32) {
        self.cpu_hot_last_mc = cpu_mc;
        if cpu_mc < 46_000 {
            self.cpu_hot_b42_46 += 1;
        } else if cpu_mc < 50_000 {
            self.cpu_hot_b46_50 += 1;
        } else if cpu_mc < 55_000 {
            self.cpu_hot_b50_55 += 1;
        } else {
            self.cpu_hot_gt55 += 1;
        }
    }

    fn record_abort(&mut self, reason: &str, snap: &DeviceSnapshot) {
        match reason {
            "screen_turned_on" => {
                self.abort_screen += 1;
                self.screen_off_since = None;
            }
            "cpu_hot" => {
                self.abort_thermal += 1;
                if let Some(cpu) = snap.cpu_max_mc {
                    self.record_cpu_hot(cpu);
                }
            }
            "skin_hot" => self.abort_thermal += 1,
            "psi_some_high" | "psi_full_high" => self.abort_psi += 1,
            "sensor_unknown" => self.sensor_err += 1,
            _ => {}
        }
    }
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
    if !snap.screen_known {
        return Err("sensor_unknown");
    }
    let cpu = snap.cpu_max_mc.ok_or("sensor_unknown")?;
    let skin = snap.skin_max_mc.ok_or("sensor_unknown")?;
    let psi = snap.psi.as_ref().ok_or("sensor_unknown")?;
    if !snap.charging {
        let pct = snap.battery_pct.ok_or("sensor_unknown")?;
        if pct < cfg.min_battery_pct {
            return Err("battery_low");
        }
    }
    if screen_on {
        if !cfg.screen_on_huge_enable {
            return Err("screen_on_disabled");
        }
        // Never loosen CPU/PSI limits when ZRAM physical memory is high.
        if psi.full_avg10 > cfg.screen_on_max_psi_full {
            return Err("psi_full_high");
        }
        if psi.some_avg10 > cfg.screen_on_max_psi_some {
            return Err("psi_some_high");
        }
        if cpu > cfg.screen_on_max_cpu_mc {
            return Err("cpu_hot");
        }
        if skin > cfg.screen_on_max_skin_mc {
            return Err("skin_hot");
        }
        let huge = mm.huge_pages.unwrap_or(0);
        let high_mem = mm.mem_used_total >= cfg.screen_on_high_mem_mb * 1024 * 1024;
        if huge < cfg.screen_on_min_huge_pages
            && !(cfg.screen_on_high_mem_idle_batch > 0 && high_mem)
        {
            return Err("below_screen_on_threshold");
        }
        Ok("screen_on_micro")
    } else {
        let max_cpu = if snap.charging {
            cfg.screen_off_charging_max_cpu_mc
        } else {
            cfg.screen_off_max_cpu_mc
        };
        if cpu > max_cpu {
            return Err("cpu_hot");
        }
        if skin > cfg.screen_off_max_skin_mc {
            return Err("skin_hot");
        }
        if psi.full_avg10 > cfg.screen_off_max_psi_full {
            return Err("psi_full_high");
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
    let trigger = partial_oom || norm_saved >= min_saved || huge_dropped >= 1024;
    (trigger, norm_saved)
}

fn check_pre_compact_gate(
    cfg: &Config,
    snap: &DeviceSnapshot,
    mm: &ZramMmStat,
    expected_screen_on: bool,
    force_mode: &ForceMode,
    stopped: bool,
) -> Result<(), &'static str> {
    if stopped {
        return Err("signal");
    }
    let fresh_screen_on = match force_mode {
        ForceMode::ScreenOff => false,
        ForceMode::ScreenOn => true,
        ForceMode::None => snap.screen_on,
    };
    if !expected_screen_on && fresh_screen_on {
        return Err("screen_turned_on");
    }
    decide_gate(cfg, snap, mm, fresh_screen_on).map(|_| ())
}

fn should_run_compact_now(
    cfg: &Config,
    norm_saved: i64,
    now: BootTime,
    last_compact_at: Option<BootTime>,
) -> bool {
    if norm_saved >= 16 * 1024 * 1024 {
        return true;
    }
    last_compact_at.map_or(true, |last| {
        now.saturating_duration_since(last) >= Duration::from_secs(cfg.compact_cooldown_sec)
    })
}

struct ChunkOutcome {
    pages_requested: u64,
    partial_oom: bool,
    aborted_reason: Option<&'static str>,
    err: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn run_chunked_recomp<Z, FSnap, FStop>(
    cfg: &Config,
    zram: &Z,
    mode: RecompMode,
    total_pages: u64,
    threshold_bytes: u64,
    idle_age: Option<Duration>,
    prio: Option<u32>,
    suspend_history: &SuspendHistory,
    now: BootTime,
    expected_screen_on: bool,
    force_mode: &ForceMode,
    t: &mut Telemetry,
    mut sample_snap: FSnap,
    mut is_stopped: FStop,
) -> ChunkOutcome
where
    Z: SysfsZramApi,
    FSnap: FnMut() -> DeviceSnapshot,
    FStop: FnMut() -> bool,
{
    let mut out = ChunkOutcome {
        pages_requested: 0,
        partial_oom: false,
        aborted_reason: None,
        err: None,
    };
    if total_pages == 0 {
        return out;
    }

    // Mark idle pages ONCE before chunk 0 to avoid redundant full-table scans on chunks 2..N.
    if matches!(mode, RecompMode::Idle | RecompMode::HugeIdle) {
        let base_age = idle_age.unwrap_or(Duration::from_secs(180));
        let adjusted =
            base_age.saturating_add(suspend_history.calculate_total_suspend_duration(base_age, now));
        if let Err(e) = set_zram_idle_time(zram, adjusted) {
            out.err = Some(format!("idle_mark: {e}"));
            return out;
        }
        // Re-check STOP, screen, thermal, and PSI right after full-table idle mark before chunk 0.
        if is_stopped() {
            out.aborted_reason = Some("signal");
            t.chunks_aborted += 1;
            return out;
        }
        let fresh_snap = sample_snap();
        let fresh_mm = ZramMmStat::load(zram).unwrap_or_default();
        let fresh_screen_on = match force_mode {
            ForceMode::ScreenOff => false,
            ForceMode::ScreenOn => true,
            ForceMode::None => fresh_snap.screen_on,
        };
        if !expected_screen_on && fresh_screen_on {
            out.aborted_reason = Some("screen_turned_on");
            t.chunks_aborted += 1;
            t.record_abort("screen_turned_on", &fresh_snap);
            return out;
        }
        if let Err(reason) = decide_gate(cfg, &fresh_snap, &fresh_mm, fresh_screen_on) {
            out.aborted_reason = Some(reason);
            t.chunks_aborted += 1;
            t.record_abort(reason, &fresh_snap);
            return out;
        }
    }

    let chunk_cap = cfg.recomp_chunk_pages.max(256);
    while out.pages_requested < total_pages {
        let this_chunk = (total_pages - out.pages_requested).min(chunk_cap);
        let req = RecompRequest {
            mode,
            threshold_bytes,
            max_pages: Some(this_chunk),
            priority: prio,
        };
        let t0 = Instant::now();
        let res = zram.recompress(&req.format_trigger());
        let ms = t0.elapsed().as_millis() as u64;
        t.last_batch_ms = ms;
        if ms > t.max_batch_ms {
            t.max_batch_ms = ms;
        }
        match res {
            Ok(()) => {
                out.pages_requested += this_chunk;
            }
            Err(e) => {
                if is_oom(&e) {
                    out.partial_oom = true;
                } else {
                    out.err = Some(format!("{}: {e}", mode.as_str()));
                }
                break;
            }
        }
        if out.pages_requested >= total_pages {
            break;
        }
        // Inter-chunk re-check before launching the next chunk.
        if is_stopped() {
            out.aborted_reason = Some("signal");
            t.chunks_aborted += 1;
            break;
        }
        let fresh_snap = sample_snap();
        let fresh_mm = ZramMmStat::load(zram).unwrap_or_default();
        if mode == RecompMode::Huge && fresh_mm.huge_pages.unwrap_or(0) < 256 {
            break;
        }
        let fresh_screen_on = match force_mode {
            ForceMode::ScreenOff => false,
            ForceMode::ScreenOn => true,
            ForceMode::None => fresh_snap.screen_on,
        };
        if !expected_screen_on && fresh_screen_on {
            out.aborted_reason = Some("screen_turned_on");
            t.chunks_aborted += 1;
            t.record_abort("screen_turned_on", &fresh_snap);
            break;
        }
        if let Err(reason) = decide_gate(cfg, &fresh_snap, &fresh_mm, fresh_screen_on) {
            out.aborted_reason = Some(reason);
            t.chunks_aborted += 1;
            t.record_abort(reason, &fresh_snap);
            break;
        }
    }
    out
}

fn format_chunk_action(label: &str, total: u64, out: &ChunkOutcome) -> String {
    if out.partial_oom {
        format!("{label}({}/{total}:oom)", out.pages_requested)
    } else if let Some(reason) = out.aborted_reason {
        format!("{label}({}/{total}:abort={reason})", out.pages_requested)
    } else {
        format!("{label}({})", out.pages_requested)
    }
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

    let now = TimeApiImpl::get_boot_time();
    if *force_mode == ForceMode::None {
        if !screen_on {
            let since = *t.screen_off_since.get_or_insert(now);
            if now.saturating_duration_since(since) < Duration::from_secs(cfg.screen_off_settle_sec)
            {
                t.cycles_skipped += 1;
                t.last_action = "skip".into();
                t.last_reason = "screen_off_settling".into();
                write_status(cfg, &snap, Some(&mm_before), t, psi_active);
                return;
            }
        } else {
            t.screen_off_since = None;
        }
    }

    let mode_label = match decide_gate(cfg, &snap, &mm_before, screen_on) {
        Ok(lbl) => lbl,
        Err(reason) => {
            if reason == "cpu_hot" {
                if let Some(cpu) = snap.cpu_max_mc {
                    t.record_cpu_hot(cpu);
                }
            } else if reason == "sensor_unknown" {
                t.sensor_err += 1;
            }
            t.cycles_skipped += 1;
            t.last_action = "skip".into();
            t.last_reason = reason.into();
            write_status(cfg, &snap, Some(&mm_before), t, psi_active);
            return;
        }
    };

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
    let mut aborted = false;
    let pass_t0 = Instant::now();

    if !screen_on {
        if mm_before.huge_pages.unwrap_or(0) >= 256 && cfg.screen_off_huge_batch > 0 {
            let out = run_chunked_recomp(
                cfg,
                zram,
                RecompMode::Huge,
                cfg.screen_off_huge_batch,
                0,
                None,
                prio,
                suspend_history,
                now,
                false,
                force_mode,
                t,
                || take_snapshot(thermal),
                || STOP.load(Ordering::SeqCst),
            );
            if out.partial_oom {
                partial_oom = true;
            }
            if out.aborted_reason.is_some() {
                aborted = true;
            }
            if let Some(e) = out.err {
                had_err = Some(e);
            } else {
                actions.push(format_chunk_action("huge", cfg.screen_off_huge_batch, &out));
            }
        }
        if had_err.is_none() && !partial_oom && !aborted && cfg.screen_off_idle_batch > 0 {
            let mid_snap = take_snapshot(thermal);
            let mid_mm = ZramMmStat::load(zram).unwrap_or(mm_before);
            let mid_screen_on = match force_mode {
                ForceMode::ScreenOff => false,
                ForceMode::ScreenOn => true,
                ForceMode::None => mid_snap.screen_on,
            };
            if mid_screen_on {
                aborted = true;
                t.record_abort("screen_turned_on", &mid_snap);
                actions.push("idle(skip=screen_turned_on)".into());
            } else if let Err(reason) = decide_gate(cfg, &mid_snap, &mid_mm, false) {
                aborted = true;
                t.record_abort(reason, &mid_snap);
                actions.push(format!("idle(skip={reason})"));
            } else {
                let out = run_chunked_recomp(
                    cfg,
                    zram,
                    RecompMode::Idle,
                    cfg.screen_off_idle_batch,
                    cfg.recomp_threshold_bytes,
                    Some(idle_age),
                    prio,
                    suspend_history,
                    now,
                    false,
                    force_mode,
                    t,
                    || take_snapshot(thermal),
                    || STOP.load(Ordering::SeqCst),
                );
                if out.partial_oom {
                    partial_oom = true;
                }
                if out.aborted_reason.is_some() {
                    aborted = true;
                }
                if let Some(e) = out.err {
                    had_err = Some(e);
                } else {
                    let lbl = format!("idle({}s)", idle_age.as_secs());
                    actions.push(format_chunk_action(&lbl, cfg.screen_off_idle_batch, &out));
                }
            }
        }
    } else {
        if mm_before.huge_pages.unwrap_or(0) >= cfg.screen_on_min_huge_pages
            && cfg.screen_on_huge_batch > 0
        {
            let out = run_chunked_recomp(
                cfg,
                zram,
                RecompMode::Huge,
                cfg.screen_on_huge_batch,
                0,
                None,
                prio,
                suspend_history,
                now,
                true,
                force_mode,
                t,
                || take_snapshot(thermal),
                || STOP.load(Ordering::SeqCst),
            );
            if out.partial_oom {
                partial_oom = true;
            }
            if out.aborted_reason.is_some() {
                aborted = true;
            }
            if let Some(e) = out.err {
                had_err = Some(format!("on_{e}"));
            } else {
                actions.push(format_chunk_action("huge", cfg.screen_on_huge_batch, &out));
            }
        }
        if had_err.is_none()
            && !partial_oom
            && !aborted
            && mm_before.mem_used_total >= cfg.screen_on_high_mem_mb * 1024 * 1024
            && cfg.screen_on_high_mem_idle_batch > 0
        {
            let mid_snap = take_snapshot(thermal);
            let mid_mm = ZramMmStat::load(zram).unwrap_or(mm_before);
            if let Err(reason) = decide_gate(cfg, &mid_snap, &mid_mm, true) {
                aborted = true;
                t.record_abort(reason, &mid_snap);
                actions.push(format!("idle(skip={reason})"));
            } else {
                let stage_idle_age = Duration::from_secs(cfg.idle_min_age_sec);
                let out = run_chunked_recomp(
                    cfg,
                    zram,
                    RecompMode::Idle,
                    cfg.screen_on_high_mem_idle_batch,
                    cfg.recomp_threshold_bytes,
                    Some(stage_idle_age),
                    prio,
                    suspend_history,
                    now,
                    true,
                    force_mode,
                    t,
                    || take_snapshot(thermal),
                    || STOP.load(Ordering::SeqCst),
                );
                if out.partial_oom {
                    partial_oom = true;
                }
                if out.aborted_reason.is_some() {
                    aborted = true;
                }
                if let Some(e) = out.err {
                    had_err = Some(format!("on_{e}"));
                } else {
                    let lbl = format!("idle({}s)", stage_idle_age.as_secs());
                    actions.push(format_chunk_action(
                        &lbl,
                        cfg.screen_on_high_mem_idle_batch,
                        &out,
                    ));
                }
            }
        }
    }

    let mut mm_after = ZramMmStat::load(zram).unwrap_or(mm_before);
    let (do_compact, norm_saved) = should_compact(cfg, &mm_before, &mm_after, partial_oom);
    let now_after = TimeApiImpl::get_boot_time();
    let mut compact_failed = false;
    if had_err.is_none()
        && !aborted
        && do_compact
        && should_run_compact_now(cfg, norm_saved, now_after, t.last_compact_at)
    {
        let pre_c_snap = take_snapshot(thermal);
        let pre_c_mm = ZramMmStat::load(zram).unwrap_or(mm_after);
        match check_pre_compact_gate(
            cfg,
            &pre_c_snap,
            &pre_c_mm,
            screen_on,
            force_mode,
            STOP.load(Ordering::SeqCst),
        ) {
            Ok(()) => {
                let c0 = Instant::now();
                match zram.compact() {
                    Ok(()) => {
                        let cms = c0.elapsed().as_millis() as u64;
                        t.compact_ms_last = cms;
                        if cms > t.compact_ms_max {
                            t.compact_ms_max = cms;
                        }
                        t.last_compact_at = Some(now_after);
                        t.compacts += 1;
                        actions.push("compact".into());
                        mm_after = ZramMmStat::load(zram).unwrap_or(mm_after);
                    }
                    Err(_) => {
                        compact_failed = true;
                        t.compact_err += 1;
                        actions.push("compact(err)".into());
                    }
                }
            }
            Err(reason) => {
                aborted = true;
                t.record_abort(reason, &pre_c_snap);
                actions.push(format!("compact(skip={reason})"));
            }
        }
    }

    let pass_ms = pass_t0.elapsed().as_millis() as u64;
    t.pass_ms_last = pass_ms;
    if pass_ms > t.pass_ms_max {
        t.pass_ms_max = pass_ms;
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
        if partial_oom || aborted || compact_failed {
            t.cycles_partial += 1;
        } else {
            t.cycles_ok += 1;
        }
        t.last_action = actions.join("+");
        let mut tags = String::new();
        if partial_oom {
            tags.push_str(":partial_oom");
        }
        if aborted {
            tags.push_str(":aborted");
        }
        if compact_failed {
            tags.push_str(":compact_err");
        }
        t.last_reason = format!(
            "{mode_label}{tags}:norm_saved_kb={}",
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
         psi_reopen={}\n\
         cycles_ok={}\n\
         cycles_partial={}\n\
         cycles_skipped={}\n\
         cycles_err={}\n\
         compacts={}\n\
         compact_err={}\n\
         total_compr_saved_bytes={}\n\
         total_mem_saved_bytes={}\n\
         last_batch_ms={}\n\
         max_batch_ms={}\n\
         pass_ms_last={}\n\
         pass_ms_max={}\n\
         chunks_aborted={}\n\
         abort_screen={}\n\
         abort_thermal={}\n\
         abort_psi={}\n\
         sensor_err={}\n\
         compact_ms_last={}\n\
         compact_ms_max={}\n\
         cpu_hot_last_mc={}\n\
         cpu_hot_b42_46={}\n\
         cpu_hot_b46_50={}\n\
         cpu_hot_b50_55={}\n\
         cpu_hot_gt55={}\n\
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
        t.psi_reopen,
        t.cycles_ok,
        t.cycles_partial,
        t.cycles_skipped,
        t.cycles_err,
        t.compacts,
        t.compact_err,
        t.total_compr_saved_bytes,
        t.total_mem_saved_bytes,
        t.last_batch_ms,
        t.max_batch_ms,
        t.pass_ms_last,
        t.pass_ms_max,
        t.chunks_aborted,
        t.abort_screen,
        t.abort_thermal,
        t.abort_psi,
        t.sensor_err,
        t.compact_ms_last,
        t.compact_ms_max,
        t.cpu_hot_last_mc,
        t.cpu_hot_b42_46,
        t.cpu_hot_b46_50,
        t.cpu_hot_b50_55,
        t.cpu_hot_gt55,
        t.last_action,
        t.last_reason,
        if snap.screen_on { 1 } else { 0 },
        if snap.charging { 1 } else { 0 },
        snap.battery_pct.unwrap_or(-1),
        snap.cpu_max_mc.unwrap_or(-1),
        snap.skin_max_mc.unwrap_or(-1),
        snap.psi.as_ref().map_or(-1.0, |p| p.some_avg10),
        snap.psi.as_ref().map_or(-1.0, |p| p.full_avg10),
    );
    let tmp = format!("{}.tmp", cfg.status_path);
    if fs::write(&tmp, text).is_ok() {
        let _ = fs::rename(&tmp, &cfg.status_path);
    }
}

fn sleep_interruptible(wake_rd: Option<RawFd>, total: Duration) {
    if let Some(fd) = wake_rd {
        let _ = poll_sleep(fd, total);
        return;
    }
    let mut remaining = total;
    let step_max = Duration::from_secs(1);
    while !remaining.is_zero() && !STOP.load(Ordering::SeqCst) {
        let step = remaining.min(step_max);
        std::thread::sleep(step);
        remaining = remaining.saturating_sub(step);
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

    let wake_pipe = WakePipe::new();
    let wake_rd = wake_pipe.as_ref().map(|p| p.read_fd());
    install_signal_handlers();
    let cfg = Config::from_file(&cfg_path);
    let _instance_lock = match InstanceLock::acquire(&cfg.lock_path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("berlna-mmd: {e}, exiting");
            std::process::exit(2);
        }
    };
    let zram = RealSysfsZram::new(&cfg.zram_device);
    let thermal = ThermalCache::discover();
    let mut suspend_monitor = SuspendMonitor::<TimeApiImpl>::new();
    let mut suspend_history = SuspendHistory::new();
    let mut telemetry = Telemetry::default();

    let mut psi = if cfg.enable_recompress {
        PsiWatcher::open(cfg.psi_trigger_stall_us, cfg.psi_trigger_window_us)
    } else {
        PsiWatcher::disabled()
    };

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
    if !cfg.enable_recompress {
        telemetry.last_action = "disabled".into();
        telemetry.last_reason = "config".into();
        write_status(&cfg, &snap, mm.as_ref(), &telemetry, false);
        while !STOP.load(Ordering::SeqCst) {
            sleep_interruptible(wake_rd, Duration::from_secs(3600));
        }
    } else {
        telemetry.last_action = "started".into();
        telemetry.last_reason = "init".into();
        if snap.screen_known && !snap.screen_on {
            telemetry.screen_off_since = Some(TimeApiImpl::get_boot_time());
        }
        write_status(&cfg, &snap, mm.as_ref(), &telemetry, psi.is_active());

        let mut last_pass_at = TimeApiImpl::get_boot_time();
        let mut last_psi_retry_at = TimeApiImpl::get_boot_time();
        while !STOP.load(Ordering::SeqCst) {
            let now_loop = TimeApiImpl::get_boot_time();
            // Self-heal PSI watcher with 300s backoff if previously failed to open.
            if !psi.is_active()
                && now_loop.saturating_duration_since(last_psi_retry_at)
                    >= Duration::from_secs(300)
            {
                psi = PsiWatcher::open(cfg.psi_trigger_stall_us, cfg.psi_trigger_window_us);
                last_psi_retry_at = now_loop;
                if psi.is_active() {
                    telemetry.psi_reopen += 1;
                }
            }
            let screen_opt = sysfs::read_screen_on();
            let is_on = screen_opt.unwrap_or(true);
            if screen_opt == Some(false) {
                telemetry.screen_off_since.get_or_insert(now_loop);
            } else if screen_opt == Some(true) {
                telemetry.screen_off_since = None;
            }
            let interval_sec = if is_on {
                cfg.screen_on_interval_sec
            } else {
                cfg.screen_off_interval_sec
            };
            let wait_res = psi.wait(Duration::from_secs(interval_sec), wake_rd);
            if STOP.load(Ordering::SeqCst) || wait_res == PsiWaitResult::Woken {
                if STOP.load(Ordering::SeqCst) {
                    break;
                }
                continue;
            }
            match wait_res {
                PsiWaitResult::Error => {
                    psi = PsiWatcher::disabled();
                    sleep_interruptible(wake_rd, Duration::from_secs(30));
                    if STOP.load(Ordering::SeqCst) {
                        break;
                    }
                    psi = PsiWatcher::open(cfg.psi_trigger_stall_us, cfg.psi_trigger_window_us);
                    last_psi_retry_at = TimeApiImpl::get_boot_time();
                    if psi.is_active() {
                        telemetry.psi_reopen += 1;
                    }
                    continue;
                }
                PsiWaitResult::Fired => {
                    telemetry.psi_wakeups += 1;
                    let now_boot = TimeApiImpl::get_boot_time();
                    let min_cooldown = Duration::from_secs(if is_on { 20 } else { 60 });
                    let elapsed = now_boot.saturating_duration_since(last_pass_at);
                    if elapsed < min_cooldown {
                        sleep_interruptible(wake_rd, min_cooldown - elapsed);
                        continue;
                    }
                }
                PsiWaitResult::Timeout | PsiWaitResult::Woken => {}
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

    fn make_snap(
        screen_on: bool,
        charging: bool,
        battery_pct: i32,
        cpu_max_mc: i32,
        skin_max_mc: i32,
        some_avg10: f64,
        full_avg10: f64,
    ) -> DeviceSnapshot {
        DeviceSnapshot {
            screen_on,
            screen_known: true,
            charging,
            battery_pct: Some(battery_pct),
            cpu_max_mc: Some(cpu_max_mc),
            skin_max_mc: Some(skin_max_mc),
            psi: Some(sysfs::PsiStats {
                some_avg10,
                full_avg10,
            }),
        }
    }

    #[test]
    fn gate_blocks_hot_screen_on() {
        let cfg = Config::default();
        let snap = make_snap(true, true, 80, 50000, 32000, 0.5, 0.1);
        let mm = ZramMmStat {
            orig_data_size: 2 * 1024 * 1024 * 1024,
            mem_used_total: 800 * 1024 * 1024,
            huge_pages: Some(5000),
            ..Default::default()
        };
        assert_eq!(decide_gate(&cfg, &snap, &mm, true), Err("cpu_hot"));
    }

    #[test]
    fn gate_never_loosens_screen_on_when_high_mem() {
        let cfg = Config::default();
        let mm = ZramMmStat {
            orig_data_size: 6 * 1024 * 1024 * 1024,
            mem_used_total: 2400 * 1024 * 1024,
            huge_pages: Some(50000),
            ..Default::default()
        };
        // Previously allowed up to 2.0% full PSI and bypassed some PSI + 48C CPU.
        let psi_full_snap = make_snap(true, true, 85, 39000, 30000, 2.0, 1.51);
        assert_eq!(decide_gate(&cfg, &psi_full_snap, &mm, true), Err("psi_full_high"));
        let psi_some_snap = make_snap(true, true, 85, 39000, 30000, 4.0, 0.2);
        assert_eq!(decide_gate(&cfg, &psi_some_snap, &mm, true), Err("psi_some_high"));
        let hot_snap = make_snap(true, true, 85, 47000, 30000, 1.0, 0.2);
        assert_eq!(decide_gate(&cfg, &hot_snap, &mm, true), Err("cpu_hot"));
    }

    #[test]
    fn gate_screen_off_charging_and_psi_limit() {
        let cfg = Config::default();
        let mm = ZramMmStat {
            orig_data_size: 4 * 1024 * 1024 * 1024,
            ..Default::default()
        };
        let batt_46 = make_snap(false, false, 60, 46000, 30000, 0.2, 0.1);
        assert_eq!(decide_gate(&cfg, &batt_46, &mm, false), Err("cpu_hot"));
        let chg_46 = make_snap(false, true, 60, 46000, 30000, 0.2, 0.1);
        assert_eq!(decide_gate(&cfg, &chg_46, &mm, false), Ok("screen_off_maint"));
        let chg_psi = make_snap(false, true, 60, 40000, 30000, 5.0, 2.5);
        assert_eq!(decide_gate(&cfg, &chg_psi, &mm, false), Err("psi_full_high"));
    }

    #[test]
    fn gate_blocks_unknown_sensors() {
        let cfg = Config::default();
        let mm = ZramMmStat {
            orig_data_size: 2 * 1024 * 1024 * 1024,
            huge_pages: Some(5000),
            ..Default::default()
        };
        let mut s = make_snap(true, true, 80, 35000, 30000, 0.5, 0.1);
        s.cpu_max_mc = None;
        assert_eq!(decide_gate(&cfg, &s, &mm, true), Err("sensor_unknown"));
        let mut s2 = make_snap(true, true, 80, 35000, 30000, 0.5, 0.1);
        s2.skin_max_mc = None;
        assert_eq!(decide_gate(&cfg, &s2, &mm, true), Err("sensor_unknown"));
        let mut s3 = make_snap(true, true, 80, 35000, 30000, 0.5, 0.1);
        s3.psi = None;
        assert_eq!(decide_gate(&cfg, &s3, &mm, true), Err("sensor_unknown"));
        let mut s4 = make_snap(true, false, 80, 35000, 30000, 0.5, 0.1);
        s4.battery_pct = None;
        assert_eq!(decide_gate(&cfg, &s4, &mm, true), Err("sensor_unknown"));
        let mut s5 = make_snap(true, true, 80, 35000, 30000, 0.5, 0.1);
        s5.screen_known = false;
        assert_eq!(decide_gate(&cfg, &s5, &mm, true), Err("sensor_unknown"));
    }

    #[test]
    fn gate_allows_cool_screen_on_huge() {
        let cfg = Config::default();
        let snap = make_snap(true, false, 60, 37000, 30000, 1.0, 0.2);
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
        let snap = make_snap(false, false, 10, 30000, 28000, 0.0, 0.0);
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
            huge_pages: Some(2000),
            ..Default::default()
        };
        let after = ZramMmStat {
            orig_data_size: 6000, // +2000 swapped out concurrently
            compr_data_size: 2800, // raw delta is -800, but expected at 2.0x is 3000 -> +200 saved!
            huge_pages: Some(900),
            ..Default::default()
        };
        assert_eq!(normalized_compr_saved_bytes(&before, &after), 200);
        let cfg = Config::default();
        let (compact, _) = should_compact(&cfg, &before, &after, false);
        assert!(compact); // huge_pages dropped by 1100 >= 1024
    }

    #[test]
    fn compact_cooldown_and_override() {
        let cfg = Config::default();
        let t0 = BootTime::from_duration(Duration::from_secs(1000));
        assert!(should_run_compact_now(&cfg, 1024, t0, None));
        let t1 = BootTime::from_duration(Duration::from_secs(1100));
        assert!(!should_run_compact_now(&cfg, 9 * 1024 * 1024, t1, Some(t0)));
        assert!(should_run_compact_now(&cfg, 16 * 1024 * 1024, t1, Some(t0)));
        let t2 = BootTime::from_duration(Duration::from_secs(1300));
        assert!(should_run_compact_now(&cfg, 9 * 1024 * 1024, t2, Some(t0)));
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

    struct MockZramChunk {
        recomp_calls: std::cell::RefCell<Vec<String>>,
        idle_calls: std::cell::RefCell<Vec<String>>,
        mm_stat_str: String,
    }

    impl SysfsZramApi for MockZramChunk {
        fn read_disksize(&self) -> std::io::Result<String> {
            Ok("8053063680\n".into())
        }
        fn read_mm_stat(&self) -> std::io::Result<String> {
            Ok(self.mm_stat_str.clone())
        }
        fn read_bd_stat(&self) -> std::io::Result<String> {
            Ok("0 0 0\n".into())
        }
        fn read_recomp_algorithm(&self) -> std::io::Result<String> {
            Ok("#1: [zstd]\n".into())
        }
        fn set_idle(&self, contents: &str) -> std::io::Result<()> {
            self.idle_calls.borrow_mut().push(contents.to_string());
            Ok(())
        }
        fn recompress(&self, contents: &str) -> std::io::Result<()> {
            self.recomp_calls.borrow_mut().push(contents.to_string());
            Ok(())
        }
        fn compact(&self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn flock_prevents_concurrent_instance() {
        let path = format!("/tmp/berlna_mmd_test_{}.lock", std::process::id());
        let _ = fs::remove_file(&path);
        let l1 = InstanceLock::acquire(&path).expect("first lock should succeed");
        let l2 = InstanceLock::acquire(&path);
        assert!(l2.is_err());
        assert!(l2.err().unwrap().contains("lock held"));
        drop(l1);
        let l3 = InstanceLock::acquire(&path).expect("re-acquire after drop should succeed");
        drop(l3);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn cpu_hot_buckets_classify_correctly() {
        let mut t = Telemetry::default();
        t.record_cpu_hot(43_000);
        t.record_cpu_hot(47_000);
        t.record_cpu_hot(52_000);
        t.record_cpu_hot(58_000);
        assert_eq!(t.cpu_hot_b42_46, 1);
        assert_eq!(t.cpu_hot_b46_50, 1);
        assert_eq!(t.cpu_hot_b50_55, 1);
        assert_eq!(t.cpu_hot_gt55, 1);
        assert_eq!(t.cpu_hot_last_mc, 58_000);
    }

    #[test]
    fn chunked_recomp_aborts_when_screen_turns_on() {
        let cfg = Config {
            recomp_chunk_pages: 4096,
            ..Config::default()
        };
        let zram = MockZramChunk {
            recomp_calls: std::cell::RefCell::new(Vec::new()),
            idle_calls: std::cell::RefCell::new(Vec::new()),
            mm_stat_str: "2147483648 1073741824 1200000000 0 0 0 0 4096\n".into(),
        };
        let sh = SuspendHistory::new();
        let mut t = Telemetry::default();
        let mut sample_n = 0;
        let out = run_chunked_recomp(
            &cfg,
            &zram,
            RecompMode::Huge,
            16384,
            0,
            None,
            Some(1),
            &sh,
            BootTime::from_duration(Duration::from_secs(100)),
            false,
            &ForceMode::None,
            &mut t,
            || {
                sample_n += 1;
                make_snap(sample_n >= 1, true, 90, 35_000, 30_000, 0.0, 0.0)
            },
            || false,
        );
        assert_eq!(zram.recomp_calls.borrow().len(), 1);
        assert_eq!(out.pages_requested, 4096);
        assert_eq!(t.chunks_aborted, 1);
        assert_eq!(t.abort_screen, 1);
        assert_eq!(out.aborted_reason, Some("screen_turned_on"));
    }

    #[test]
    fn chunked_recomp_aborts_on_cpu_hot_and_records_bucket() {
        let cfg = Config {
            recomp_chunk_pages: 4096,
            ..Config::default()
        };
        let zram = MockZramChunk {
            recomp_calls: std::cell::RefCell::new(Vec::new()),
            idle_calls: std::cell::RefCell::new(Vec::new()),
            mm_stat_str: "2147483648 1073741824 1200000000 0 0 0 0 4096\n".into(),
        };
        let sh = SuspendHistory::new();
        let mut t = Telemetry::default();
        let mut sample_n = 0;
        let out = run_chunked_recomp(
            &cfg,
            &zram,
            RecompMode::Idle,
            16384,
            0,
            Some(Duration::from_secs(180)),
            Some(1),
            &sh,
            BootTime::from_duration(Duration::from_secs(100)),
            false,
            &ForceMode::None,
            &mut t,
            || {
                sample_n += 1;
                // Pass post-idle-mark pre-chunk-0 check (sample 1), then overheat after chunk 0 (sample 2).
                let cpu = if sample_n == 1 { 38_000 } else { 48_000 };
                make_snap(false, false, 90, cpu, 32_000, 0.0, 0.0)
            },
            || false,
        );
        assert_eq!(zram.idle_calls.borrow().len(), 1);
        assert_eq!(zram.recomp_calls.borrow().len(), 1);
        assert_eq!(out.pages_requested, 4096);
        assert_eq!(t.chunks_aborted, 1);
        assert_eq!(t.abort_thermal, 1);
        assert_eq!(out.aborted_reason, Some("cpu_hot"));
        assert_eq!(t.cpu_hot_b46_50, 1);
        assert_eq!(t.cpu_hot_last_mc, 48_000);
    }

    #[test]
    fn chunked_idle_aborts_before_chunk_0_if_screen_wakes_during_idle_mark() {
        let cfg = Config {
            recomp_chunk_pages: 4096,
            ..Config::default()
        };
        let zram = MockZramChunk {
            recomp_calls: std::cell::RefCell::new(Vec::new()),
            idle_calls: std::cell::RefCell::new(Vec::new()),
            mm_stat_str: "2147483648 1073741824 1200000000 0 0 0 0 4096\n".into(),
        };
        let sh = SuspendHistory::new();
        let mut t = Telemetry::default();
        t.screen_off_since = Some(BootTime::from_duration(Duration::from_secs(10)));
        let out = run_chunked_recomp(
            &cfg,
            &zram,
            RecompMode::Idle,
            16384,
            0,
            Some(Duration::from_secs(180)),
            Some(1),
            &sh,
            BootTime::from_duration(Duration::from_secs(100)),
            false,
            &ForceMode::None,
            &mut t,
            || make_snap(true, true, 90, 35_000, 30_000, 0.0, 0.0),
            || false,
        );
        assert_eq!(zram.idle_calls.borrow().len(), 1);
        assert_eq!(zram.recomp_calls.borrow().len(), 0);
        assert_eq!(out.pages_requested, 0);
        assert_eq!(out.aborted_reason, Some("screen_turned_on"));
        assert_eq!(t.abort_screen, 1);
        assert!(t.screen_off_since.is_none());
    }

    #[test]
    fn screen_turned_on_clears_screen_off_since() {
        let mut t = Telemetry::default();
        t.screen_off_since = Some(BootTime::from_duration(Duration::from_secs(50)));
        let snap = make_snap(true, true, 90, 35_000, 30_000, 0.0, 0.0);
        t.record_abort("screen_turned_on", &snap);
        assert_eq!(t.abort_screen, 1);
        assert!(t.screen_off_since.is_none());
    }

    #[test]
    fn pre_compact_gate_blocks_screen_turn_on_and_stop() {
        let cfg = Config::default();
        let mm = ZramMmStat {
            orig_data_size: 4 * 1024 * 1024 * 1024,
            huge_pages: Some(4096),
            ..Default::default()
        };
        let cool_off = make_snap(false, true, 80, 40_000, 30_000, 0.1, 0.0);
        assert_eq!(
            check_pre_compact_gate(&cfg, &cool_off, &mm, false, &ForceMode::None, false),
            Ok(())
        );
        assert_eq!(
            check_pre_compact_gate(&cfg, &cool_off, &mm, false, &ForceMode::None, true),
            Err("signal")
        );
        let screen_woke = make_snap(true, true, 80, 40_000, 30_000, 0.1, 0.0);
        assert_eq!(
            check_pre_compact_gate(&cfg, &screen_woke, &mm, false, &ForceMode::None, false),
            Err("screen_turned_on")
        );
    }

    #[test]
    fn wake_pipe_interrupts_poll_sleep_immediately() {
        let wp = WakePipe::new().expect("pipe2 should succeed");
        let rd = wp.read_fd();
        let wr = wp.wr;
        let t0 = Instant::now();
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            let b = 1u8;
            unsafe {
                let _ = libc::write(wr, &b as *const u8 as *const libc::c_void, 1);
            }
        });
        let woken = poll_sleep(rd, Duration::from_secs(10));
        h.join().unwrap();
        assert!(woken);
        assert!(t0.elapsed() < Duration::from_millis(500));
    }
}
