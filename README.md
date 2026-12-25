**English** | [简体中文](README_zh.md)

# berlna-mem-opt

A lightweight memory, I/O, and network optimizer module for Motorola Edge 2021 (`berlna`), powered by a standalone Rust ZRAM maintenance daemon (`berlna-mmd`).

[![Latest Release](https://img.shields.io/github/v/release/liu-cool-cmd/berlna-mem-opt?label=Release&logo=github)](https://github.com/liu-cool-cmd/berlna-mem-opt/releases/latest)
[![SELinux](https://img.shields.io/badge/SELinux-Enforcing%20(0%20rules)-brightgreen)](#highlights)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache%202.0-blue)](#license--credits)

## Highlights

- **Hybrid ZRAM (`lz4 -> zstd`)**: Fast `lz4` for active foreground swap, automatic `zstd` recompression for cold and huge pages in the background.
- **Pure Memory, Zero Flash Wear**: No UFS writeback and **0 SELinux rules** — keeps SELinux Enforcing and protects storage lifespan.
- **Ultra-Light Rust Daemon**: Static 410 KB binary using ~300 KB RAM and zero-busywait PSI wakeups, with battery, thermal, and screen-state safety gates.
- **All-in-One Tuning**: Sets up `7.5 GiB` ZRAM, MGLRU, LMKD, ActivityManager (protected against GMS sync resets), TCP `bbr + fq`, and Samsung `ssg` I/O scheduler.
- **One-Tap Status**: Tap **Action** in SukiSU Nova / KernelSU / Magisk Manager to inspect live compression ratio and daemon stats.

## Requirements

- A kernel supporting `CONFIG_ZRAM_MULTI_COMP` and `CONFIG_ZRAM_TRACK_ENTRY_ACTIME`, such as **[android_kernel_motorola_berlna](https://github.com/liu-cool-cmd/android_kernel_motorola_berlna)**.
- SukiSU Nova, KernelSU, or Magisk.
- Recommended: disable Motorola's built-in 2 GB RAM Boost and remove other LMK/ZRAM modules to avoid conflicts.

## Installation

1. Download `berlna-mem-opt-v1.0.2.zip` from [Releases](https://github.com/liu-cool-cmd/berlna-mem-opt/releases).
2. Flash it in SukiSU Nova / KernelSU / Magisk Manager.
3. Reboot and tap **Action** on the module card to verify live status.

## Configuration

Edit `/data/adb/modules/berlna_mem_opt/config.conf` and reboot to customize:

| Key | Default | Description |
|---|---|---|
| `ZRAM_SIZE_MB` | `7680` | ZRAM disk size (`7.5 GiB`) |
| `ZSTD_COMPRESSION_LEVEL` | `3` | Secondary `zstd` compression level (`1..22`) |
| `ENABLE_RECOMPRESS` | `1` | Enable `berlna-mmd` background recompression |
| `ENABLE_BBR` | `1` | Switch TCP congestion control to `bbr` + `fq` |
| `ENABLE_SSG` | `1` | Switch UFS `/sys/block/sd*` scheduler to `ssg` |
| `LOCK_AM_DEVICE_CONFIG` | `1` | Prevent GMS Phenotype from resetting `ActivityManager` tuning |

<details>
<summary><strong>How berlna-mmd Works (Technical Details)</strong></summary>

- **AOSP `libmmd` Core**: Reuses `SuspendHistory`, `BootTime`/`MonotonicTime`, `ZramMmStat`, adaptive idle age decay, and recompression helpers from AOSP `platform/system/memory/mmd`, stripped of Binder/AIDL/Framework dependencies (depends only on `libc`).
- **Two-Tier Scheduling**:
  - **Screen-off**: Main maintenance batches (`8192` pages/pass) for `huge` and cold `idle` pages when CPU ≤ 45°C, skin ≤ 38°C, battery ≥ 15% (or charging).
  - **Screen-on**: Gentle micro-batches (`1024` pages) only when PSI `some` ≤ 5.0 / `full` ≤ 1.0 and device is cool; backs off immediately under load.
- **Graceful OOM & Compaction**: Treats non-blocking kernel `-ENOMEM` as soft partial completion and still triggers `compact()` based on ratio-normalized savings.
- **Tuning Applied**: `page-cluster=0`, `watermark_scale_factor=10`, `dirty_ratio=20`, `swappiness=100`, MGLRU `0x0003` (`min_ttl_ms=1000`), refined LMKD thresholds, `max_cached_processes=96`, and `CacheOomRanker` (`lru=0.5 / uses=0.5 / rss=0.0`). Keeps Android's `cached_apps_freezer` untouched.

</details>

<details>
<summary><strong>Building from Source</strong></summary>

```bash
rustup target add aarch64-unknown-linux-musl
cd berlna-mmd
cargo test
cargo build --release --target aarch64-unknown-linux-musl
```

Copy `target/aarch64-unknown-linux-musl/release/berlna-mmd` to `module/bin/berlna-mmd` (`chmod 0755`), then zip the contents of `module/`.

</details>

## License & Credits

Licensed under **Apache-2.0**. Core ZRAM policy and suspend-time accounting modules under `berlna-mmd/src/mmd/` are adapted from AOSP [`platform/system/memory/mmd`](https://android.googlesource.com/platform/system/memory/mmd/).
