[English](README.md) | **简体中文**

# berlna-mem-opt

面向 Motorola Edge 2021（`berlna`）的轻量内存、I/O 与网络优化模块，内置独立的 Rust ZRAM 后台维护守护进程（`berlna-mmd`）。

[![Latest Release](https://img.shields.io/github/v/release/liu-cool-cmd/berlna-mem-opt?label=Release&logo=github)](https://github.com/liu-cool-cmd/berlna-mem-opt/releases/latest)
[![SELinux](https://img.shields.io/badge/SELinux-Enforcing%20(0%20rules)-brightgreen)](#核心亮点)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache%202.0-blue)](#许可证与致谢)

## 核心亮点

- **混合双层 ZRAM（`lz4 → zstd`）**：前台换入换出走高速 `lz4` 保证流畅，后台自动将难压缩页与冷页二次压缩至 `zstd` 释放内存。
- **纯内存、零闪存磨损**：不写 UFS、**0 条 SELinux 规则**，保持 SELinux Enforcing 且不消耗闪存寿命。
- **超轻量 Rust 守护进程**：静态二进制约 427 KB，常驻内存约 230 KB，带 `flock` 独占锁，基于 PSI 事件唤醒零忙等，带电量、温控与亮/灭屏安全门控。
- **一站式系统调优**：自动配置 `7.5 GiB` ZRAM、MGLRU、LMKD、`ActivityManager`（防 GMS 云同步重置）、TCP `bbr + fq` 与三星 `ssg` 调度器。
- **一键查看状态**：在 SukiSU Nova / KernelSU / Magisk 管理器点击模块的 **Action** 按钮即可查看实时压缩率与守护进程运行统计。

## 使用前提

- 内核需支持 `CONFIG_ZRAM_MULTI_COMP` 与 `CONFIG_ZRAM_TRACK_ENTRY_ACTIME`，配套内核见 **[android_kernel_motorola_berlna](https://github.com/liu-cool-cmd/android_kernel_motorola_berlna/blob/sukisu-nova-susfs-perf-mglru-zramcomp/README_zh.md)**。
- 已安装 SukiSU Nova、KernelSU 或 Magisk。
- 建议关闭系统自带的 2 GB 内存扩展，并卸载其他 LMK/ZRAM 类模块以避免冲突。

## 安装方式

1. 前往 [Releases](https://github.com/liu-cool-cmd/berlna-mem-opt/releases) 下载 `berlna-mem-opt-v1.0.3.zip`。
2. 在 SukiSU Nova / KernelSU / Magisk 管理器中刷入模块。
3. 重启手机后，点击模块卡片的 **Action** 即可确认运行状态。

## 常用配置

编辑 `/data/adb/modules/berlna_mem_opt/config.conf` 并重启即可修改：

| 配置项 | 默认值 | 说明 |
|---|---|---|
| `ZRAM_SIZE_MB` | `7680` | ZRAM 容量（`7.5 GiB`） |
| `ZSTD_COMPRESSION_LEVEL` | `3` | 二次压缩 `zstd` 等级（`1..22`） |
| `ENABLE_RECOMPRESS` | `1` | 是否启用 `berlna-mmd` 后台重压缩 |
| `ENABLE_BBR` | `1` | 是否启用 TCP `bbr` + `fq` |
| `ENABLE_SSG` | `1` | 是否将 UFS（`/sys/block/sd*`）切为 `ssg` 调度器 |
| `RECOMP_CHUNK_PAGES` | `4096` | 单次重压缩分片页数（片间复检亮灭屏、温度、PSI 与退出信号） |
| `ENABLE_READAHEAD` | `1` | 设置 `sd*` / `dm-*` 预读（关闭或卸载自动恢复原值） |
| `READ_AHEAD_KB` | `128` | 块设备预读大小 KB（经 ABBA 实测对比原厂 `512` KB） |
| `ENABLE_LATENCY_SENSITIVE` | `1` | 启用 `top-app/cpu.uclamp.latency_sensitive=1`（关闭或卸载自动恢复原值） |
| `LOCK_AM_DEVICE_CONFIG` | `1` | 防止 GMS 云同步重置 `ActivityManager` 保活参数 |

<details>
<summary><strong>技术实现细节（berlna-mmd 与调优参数）</strong></summary>

- **复用 AOSP `libmmd` 核心**：移植 AOSP `platform/system/memory/mmd` 中的 `SuspendHistory`（剔除休眠时长）、`BootTime`/`MonotonicTime`、`ZramMmStat`、自适应 idle 衰减与重压缩策略，剥离全部 Binder/AIDL/Framework 依赖，仅依赖 `libc`。
- **双层分片调度门控（`berlna-mmd v1.0.2`）**：
  - **生命周期 `flock`**：持有 `/dev/berlna_mmd.lock`（`LOCK_EX | LOCK_NB`），防止热更新或并发启动出现多实例。
  - **灭屏主力窗口**：CPU ≤ 45°C、机身 ≤ 38°C、电量 ≥ 15%（或充电中）时，按 `16384` `huge` / `24576` `idle` 页（每片 `4096` 页）处理；`idle` 仅在首片前标记一次，片间复检亮灭屏、温度、PSI 与 `SIGTERM`。
  - **亮屏温和微批**：仅在 CPU ≤ 46°C、PSI `some` ≤ 3.0 / `full` ≤ 0.5 时按 `1024` 页微批处理，负载升高立即退让。
  - **遥测统计**：记录 `last_batch_ms`、`max_batch_ms`、`chunks_aborted` 与 `cpu_hot` 温度分桶（`42–46`、`46–50`、`50–55`、`55+ °C`）。
- **ABBA 预读实测（`512 → 128 KB`）**：同窗口实机测试（每窗口 2 轮 × 8 款重负载应用、全程未重置 ZRAM），`128 KB` 相比原厂 `512 KB` 降低 `/data`（`dm-39`）读取量 `-29.6%`、`workingset_refault` `-26.7%`、`kswapd` CPU `-18.8%`、启动 Wall P50 `-31.4%`。
- **优雅 OOM 与碎片整理**：内核非阻塞 `-ENOMEM` 视为软性部分完成，仍按归一化压缩收益自动触发 `compact()` 归还物理页。
- **系统调优明细**：`page-cluster=0`、`watermark_scale_factor=10`、`dirty_ratio=20`、`swappiness=100`、MGLRU `0x0003`（`min_ttl_ms=1000`）、精调 LMKD 阈值、`max_cached_processes=96`、`CacheOomRanker`（`lru=0.5 / uses=0.5 / rss=0.0`）；不改动原生 `cached_apps_freezer` 状态。

</details>

<details>
<summary><strong>从源码编译</strong></summary>

```bash
rustup target add aarch64-unknown-linux-musl
cd berlna-mmd
cargo test
cargo build --release --target aarch64-unknown-linux-musl
```

将 `target/aarch64-unknown-linux-musl/release/berlna-mmd` 复制到 `module/bin/berlna-mmd`（权限 `0755`），打包 `module/` 目录即可。

</details>

## 许可证与致谢

基于 **Apache-2.0** 协议开源。`berlna-mmd/src/mmd/` 下的 ZRAM 策略与休眠计时模块改编自 AOSP [`platform/system/memory/mmd`](https://android.googlesource.com/platform/system/memory/mmd/)。
