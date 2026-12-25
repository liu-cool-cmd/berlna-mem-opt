# berlna-mem-opt

**English** | [简体中文](README_zh.md)

Pure-memory ZRAM Recompression optimizer module + standalone Rust maintenance daemon (`berlna-mmd`) for Motorola Edge 2021 (`berlna`, SM7325).

Designed as a companion to [android_kernel_motorola_berlna](https://github.com/liu-cool-cmd/android_kernel_motorola_berlna) (branch `sukisu-nova-susfs-perf-mglru-zramcomp`, Linux 5.4.254 with backported `CONFIG_ZRAM_MULTI_COMP` and `CONFIG_ZRAM_TRACK_ENTRY_ACTIME`).

## Highlights
- **Hybrid `lz4 -> zstd` pure-memory recompression**: Keeps foreground swap I/O on ARM64 NEON `lz4` while recompressing `huge` and cold `idle` pages to `zstd` (level 3 default).
- **Zero SELinux rules (`0 sepolicy.rule`) & Zero UFS writeback**: Preserves SELinux Enforcing and avoids flash wear.
- **Standalone Rust `berlna-mmd` daemon**: Reuses core algorithms from Google AOSP `platform/system/memory/mmd` (`time`, `suspend_history`, `zram/{idle,stats,recompression}`), stripped of Binder/AIDL/Framework dependencies. Only depends on `libc`.
  - Static ARM64 (`aarch64-unknown-linux-musl`) binary: **~410 KB**
  - Runtime footprint: **`VmRSS ~212–424 kB`**, 1 thread, zero-busywait PSI `poll(POLLPRI)`
  - Screen-on micro-batch & screen-off main maintenance gates using battery, CPU/skin thermal zones, and PSI `some`/`full` thresholds.
  - Handles non-blocking kernel `-ENOMEM` as soft partial completion and still triggers `compact()` using ratio-normalized savings.
- **Verified G3 memory tuning (one-shot)**: `7.5 GiB` ZRAM, `page-cluster=0`, `watermark_scale_factor=10`, `dirty_ratio=20`, `swappiness=100`, MGLRU `0x0003` (`min_ttl_ms=1000`), refined LMKD & ActivityManager `CacheOomRanker` (`max_cached_processes=96`, `lru=0.5 / uses=0.5 / rss=0.0`).
- **Network, I/O & GMS-safe persistence (new in v1.0.2, enabled by default)**:
  - Enables TCP **`bbr` + `fq`** (`ENABLE_BBR=1`).
  - Enables **Samsung `ssg`** I/O scheduler across `/sys/block/sd*` (`ENABLE_SSG=1`).
  - Persists `max_cached_processes=96` via `activity_manager_constants` and sets `device_config set_sync_disabled_for_tests until_reboot` (`LOCK_AM_DEVICE_CONFIG=1`) so GMS Phenotype sync cannot wipe `ActivityManager` tuning (automatically cleared on uninstall/reboot).
- **Action status panel**: Tap **Action** in SukiSU Nova / KernelSU / Magisk Manager to view live ZRAM, TCP/Qdisc, UFS scheduler, AM sync lock, and `berlna-mmd` telemetry.

## Configuration
Edit `/data/adb/modules/berlna_mem_opt/config.conf` and reboot to adjust ZRAM size (`ZRAM_SIZE_MB=7680`), algorithms, `ZSTD_COMPRESSION_LEVEL`, `ENABLE_BBR`, `ENABLE_SSG`, `LOCK_AM_DEVICE_CONFIG`, thermal/PSI gates, or batch sizes.

## Building `berlna-mmd`
```bash
rustup target add aarch64-unknown-linux-musl
cd berlna-mmd
cargo test
cargo build --release --target aarch64-unknown-linux-musl
```
Copy `target/aarch64-unknown-linux-musl/release/berlna-mmd` into `module/bin/berlna-mmd` (chmod `0755`) and zip the contents of `module/`.

## License & Attribution
Licensed under Apache-2.0. The core `SuspendHistory`, `BootTime`/`MonotonicTime`, `ZramMmStat`, adaptive idle formula, and recompression policy helpers under `berlna-mmd/src/mmd/` are ported and adapted from AOSP [`platform/system/memory/mmd`](https://android.googlesource.com/platform/system/memory/mmd/).
