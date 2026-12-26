**English** | [简体中文](README_zh.md)

# berlna-mem-opt

A lightweight memory, I/O, and network optimizer module for Motorola Edge 2021 (`berlna`), powered by a standalone Rust ZRAM maintenance daemon (`berlna-mmd`).

[![Latest Release](https://img.shields.io/github/v/release/liu-cool-cmd/berlna-mem-opt?label=Release&logo=github)](https://github.com/liu-cool-cmd/berlna-mem-opt/releases/latest)
[![SELinux](https://img.shields.io/badge/SELinux-Enforcing%20(0%20rules)-brightgreen)](#highlights)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache%202.0-blue)](#license--credits)

## Highlights

- **Hybrid ZRAM (`lz4 -> zstd`)**: Fast `lz4` for active foreground swap, automatic `zstd` recompression (`threshold=0`) for cold and huge pages in the background.
- **Pure Memory, Zero Flash Wear**: No UFS writeback and **0 SELinux rules** — keeps SELinux Enforcing and protects storage lifespan.
- **Ultra-Light Rust Daemon (`berlna-mmd v1.0.3`)**: Static ~434 KB musl binary (~440 KB RSS), `flock`-guarded, `WakePipe` + PSI `poll()` (~1.3 ms `SIGTERM` shutdown, zero busy-wait), fail-safe thermal/PSI checks, and strict screen-on gating.
- **All-in-One Safe Tuning**: Sets up `7.5 GiB` ZRAM, MGLRU, LMKD, ActivityManager (protected against GMS sync resets), TCP `bbr + fq`, Samsung `ssg` I/O scheduler, and two-tier atomic snapshots for clean disable/uninstall rollback.
- **One-Tap Status**: Tap **Action** in SukiSU Nova / KernelSU / Magisk Manager to inspect live compression ratio, abort/sensor telemetry, and daemon stats.

## Requirements

- A kernel supporting `CONFIG_ZRAM_MULTI_COMP` and `CONFIG_ZRAM_TRACK_ENTRY_ACTIME`, such as **[android_kernel_motorola_berlna](https://github.com/liu-cool-cmd/android_kernel_motorola_berlna)**.
- SukiSU Nova, KernelSU, or Magisk.
- Recommended: disable Motorola's built-in 2 GB RAM Boost and remove other LMK/ZRAM modules to avoid conflicts.

## Installation

1. Download `berlna-mem-opt-v1.0.4.zip` from [Releases](https://github.com/liu-cool-cmd/berlna-mem-opt/releases).
2. Flash it in SukiSU Nova / KernelSU / Magisk Manager.
3. Reboot and tap **Action** on the module card to verify live status.

## Configuration

Edit `/data/adb/modules/berlna_mem_opt/config.conf` and reboot to customize:

| Key | Default | Description |
|---|---|---|
| `ZRAM_SIZE_MB` | `7680` | ZRAM disk size (`7.5 GiB`) |
| `ZSTD_COMPRESSION_LEVEL` | `3` | Secondary `zstd` compression level (`1..22`) |
| `ENABLE_RECOMPRESS` | `1` | Enable `berlna-mmd` background recompression |
| `RECOMP_THRESHOLD_BYTES` | `0` | Kernel `threshold=` filter (`0` disables premature huge-page rejection) |
| `RECOMP_CHUNK_PAGES` | `4096` | Max pages per recompression chunk (re-checks state between chunks) |
| `ENABLE_BBR` | `1` | Switch TCP congestion control to `bbr` + `fq` |
| `ENABLE_SSG` | `1` | Switch UFS `/sys/block/sd*` scheduler to `ssg` |
| `ENABLE_READAHEAD` | `1` | Apply `READ_AHEAD_KB` to `sd*` / `dm-*` (auto-restored on disable/uninstall) |
| `READ_AHEAD_KB` | `128` | Block read-ahead in KB (ABBA-verified vs `512` KB stock default) |
| `ENABLE_LATENCY_SENSITIVE` | `1` | Set `top-app/cpu.uclamp.latency_sensitive=1` (auto-restored on disable/uninstall) |
| `LOCK_AM_DEVICE_CONFIG` | `1` | Prevent GMS Phenotype from resetting `ActivityManager` tuning |

<details>
<summary><strong>How berlna-mmd Works (Technical Details)</strong></summary>

- **AOSP `libmmd` Core**: Reuses `SuspendHistory`, `BootTime`/`MonotonicTime`, `ZramMmStat`, adaptive idle age decay, and recompression helpers from AOSP `platform/system/memory/mmd`, stripped of Binder/AIDL/Framework dependencies (depends only on `libc`).
- **Hardened Scheduling & Lifecycle (`berlna-mmd v1.0.3`)**:
  - **Lifecycle `flock` + `WakePipe`**: Holds `/dev/berlna_mmd.lock` (`LOCK_EX | LOCK_NB`); `SIGTERM`/`SIGINT` writes to a non-blocking pipe monitored by `poll()` for ~1.3 ms clean exit.
  - **Fail-Safe Sensors**: Missing/unreadable thermal zones or invalid PSI readings fail closed (incrementing `sensor_err`) instead of assuming zero load; broken PSI watchers self-retry every 300 s.
  - **Threshold Fix (`RECOMP_THRESHOLD_BYTES=0`)**: Avoids kernel `zram_recompress()` rejecting valid `zstd` savings and skipping `ZRAM_INCOMPRESSIBLE` marking under a `1024`-byte cutoff.
  - **Strict Screen-On Gating**: Screen-on runs only lightweight `idle` micro-batches (`1024` pages) under strict thermal/PSI gates (`CPU ≤ 46°C`, `PSI some ≤ 3.0 / full ≤ 0.5`); `huge` recompression runs screen-off only, with inter-chunk and pre-compact re-checks.
  - **Telemetry**: Tracks `pass_ms_last`/`pass_ms_max`, `compact_ms_last`/`compact_ms_max`, `chunks_aborted` (`abort_screen`/`abort_thermal`/`abort_psi`), `sensor_err`, `compact_err`, and `cpu_hot` temperature buckets.
- **Two-Tier Atomic Rollback (`v1.0.4`)**: Captures volatile kernel defaults (`/dev/berlna_mem_opt.orig`) and cross-reboot Android settings (`/data/adb/berlna_mem_opt.orig.persist`) before writing, preserving third-party `activity_manager_constants` keys on merge and uninstall.
- **ABBA `read_ahead_kb` Benchmark (`512 -> 128 KB`)**: In matched-window live testing (2×8 heavy apps/window, ZRAM preserved), `128 KB` reduced `/data` (`dm-39`) read volume by `-29.6%`, `workingset_refault` by `-26.7%`, `kswapd` CPU by `-18.8%`, and launch Wall P50 by `-31.4%`.
- **Tuning Applied**: `page-cluster=0`, `watermark_scale_factor=10`, `dirty_ratio=20`, `swappiness=100`, MGLRU `0x0003` (`min_ttl_ms=1000`), refined LMKD thresholds, `max_cached_processes=96`, and `CacheOomRanker` (`lru=0.5 / uses=0.5 / rss=0.0`). Keeps Android's `cached_apps_freezer` untouched.

</details>

<details>
<summary><strong>Build from Source</strong></summary>

```bash
rustup target add aarch64-unknown-linux-musl
cd berlna-mmd
cargo test
cargo build --release --target aarch64-unknown-linux-musl
```

Copy `target/aarch64-unknown-linux-musl/release/berlna-mmd` into `module/bin/berlna-mmd` (`0755`) and zip the contents of `module/`.

</details>

## License & Credits

Licensed under **Apache-2.0**. ZRAM policy and suspend-aware timing modules under `berlna-mmd/src/mmd/` are adapted from AOSP [`platform/system/memory/mmd`](https://android.googlesource.com/platform/system/memory/mmd/).
