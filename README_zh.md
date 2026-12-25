# berlna-mem-opt

[English](README.md) | **简体中文**

面向 Motorola Edge 2021（`berlna` / SM7325）的纯内存 ZRAM Recompression 优化模块与独立 Rust 守护进程（`berlna-mmd`）。

配套内核仓库：[android_kernel_motorola_berlna](https://github.com/liu-cool-cmd/android_kernel_motorola_berlna)（`sukisu-nova-susfs-perf-mglru-zramcomp` 分支，Linux 5.4.254，已回移植 `CONFIG_ZRAM_MULTI_COMP` 与 `CONFIG_ZRAM_TRACK_ENTRY_ACTIME`）。

## 核心特性
- **混合 `lz4 → zstd` 纯内存二次压缩**：前台热路径保持 ARM64 NEON `lz4` 高速换入换出，后台分批把 `huge` 页与冷 `idle` 页重压到 `zstd`（默认 Level 3）。
- **零 SELinux 规则（`0 sepolicy.rule`）+ 零 UFS 回写**：保持 SELinux `Enforcing`，避免闪存写入磨损。
- **轻量独立 Rust 守护进程 `berlna-mmd`**：复用 Google AOSP `platform/system/memory/mmd` 核心逻辑（`time`、`suspend_history`、`zram/{idle,stats,recompression}`），已剥离 Binder/AIDL/Framework，仅依赖 `libc`。
  - 静态 ARM64（`aarch64-unknown-linux-musl`）体积：**~410 KB**
  - 常驻占用：**`VmRSS ~212–424 kB`**，单线程，PSI `poll(POLLPRI)` 零忙等
  - 支持亮屏微批与灭屏主力维护双层策略，依据电量、CPU/机身温控及 PSI `some`/`full` 自动退让
  - 遇到内核非阻塞 `-ENOMEM` 时视为软性部分完成，仍按归一化压缩收益触发 `compact()`
- **G3 内存调优（一次性写入）**：`7.5 GiB` ZRAM、`page-cluster=0`、`watermark_scale_factor=10`、`dirty_ratio=20`、`swappiness=100`、MGLRU `0x0003`（`min_ttl_ms=1000`）、精调 LMKD 与 `CacheOomRanker`（`max_cached_processes=96`、`lru=0.5 / uses=0.5 / rss=0.0`）。
- **网络 / I/O 与防 GMS 重置（v1.0.2 默认开启）**：
  - 默认启用 TCP **`bbr` + `fq`**（`ENABLE_BBR=1`）。
  - 默认对 `/sys/block/sd*` 启用 **Samsung `ssg`** I/O 调度器（`ENABLE_SSG=1`）。
  - 通过 `activity_manager_constants` 写入 `max_cached_processes=96`，并设置 `device_config set_sync_disabled_for_tests until_reboot`（`LOCK_AM_DEVICE_CONFIG=1`），防止 GMS Phenotype 云同步清空 `ActivityManager` 调优（卸载或重启后自动恢复）。
- **状态面板**：在 SukiSU Nova / KernelSU / Magisk 管理器点击 **Action** 即可查看实时 ZRAM、TCP/Qdisc、UFS 调度器、AM 锁及 `berlna-mmd` 统计。

## 配置说明
编辑 `/data/adb/modules/berlna_mem_opt/config.conf` 并重启即可调整 `ZRAM_SIZE_MB=7680`、压缩算法、`ZSTD_COMPRESSION_LEVEL`、`ENABLE_BBR`、`ENABLE_SSG`、`LOCK_AM_DEVICE_CONFIG`、温控/PSI 门限及批大小。

## 编译 `berlna-mmd`
```bash
rustup target add aarch64-unknown-linux-musl
cd berlna-mmd
cargo test
cargo build --release --target aarch64-unknown-linux-musl
```
将编译产物 `target/aarch64-unknown-linux-musl/release/berlna-mmd` 复制到 `module/bin/berlna-mmd`（权限 `0755`），打包 `module/` 目录内容即可。

## 许可证与致谢
Apache-2.0 许可证。`berlna-mmd/src/mmd/` 下的 `SuspendHistory`、`BootTime`/`MonotonicTime`、`ZramMmStat`、自适应 idle 公式及重压缩策略助手移植改编自 AOSP [`platform/system/memory/mmd`](https://android.googlesource.com/platform/system/memory/mmd/)。
