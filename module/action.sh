#!/system/bin/sh
MODDIR=${0%/*}
CFG="$MODDIR/config.conf"
BIN="$MODDIR/bin/berlna-mmd"

echo "=== Berlna Memory Optimizer (v1.0.3) ==="
echo "ZRAM disksize: $(cat /sys/block/zram0/disksize 2>/dev/null) bytes"
echo "Primary algo : $(cat /sys/block/zram0/comp_algorithm 2>/dev/null)"
echo "Recomp algo  : $(cat /sys/block/zram0/recomp_algorithm 2>/dev/null)"
echo "Zstd level   : $(cat /sys/module/zstd/parameters/compression_level 2>/dev/null)"
echo "Backing dev  : $(cat /sys/block/zram0/backing_dev 2>/dev/null)"
echo "mm_stat      : $(cat /sys/block/zram0/mm_stat 2>/dev/null)"
echo "MGLRU        : enabled=$(cat /sys/kernel/mm/lru_gen/enabled 2>/dev/null) min_ttl_ms=$(cat /sys/kernel/mm/lru_gen/min_ttl_ms 2>/dev/null)"
echo "VM           : swappiness=$(cat /proc/sys/vm/swappiness) page-cluster=$(cat /proc/sys/vm/page-cluster) wsf=$(cat /proc/sys/vm/watermark_scale_factor) dirty=$(cat /proc/sys/vm/dirty_ratio)"
echo "TCP / Qdisc  : $(cat /proc/sys/net/ipv4/tcp_congestion_control 2>/dev/null) / $(cat /proc/sys/net/core/default_qdisc 2>/dev/null)"
echo "UFS sda I/O  : $(cat /sys/block/sda/queue/scheduler 2>/dev/null)"
DATA_BLK=$(awk '$2 == "/data" {print $1; exit}' /proc/mounts 2>/dev/null)
DATA_DEV=${DATA_BLK##*/}
DATA_RA="n/a"
if [ -n "$DATA_DEV" ] && [ -r "/sys/block/$DATA_DEV/queue/read_ahead_kb" ]; then
  DATA_RA=$(cat "/sys/block/$DATA_DEV/queue/read_ahead_kb" 2>/dev/null)
fi
echo "Read-ahead   : sda=$(cat /sys/block/sda/queue/read_ahead_kb 2>/dev/null)KB ${DATA_DEV:-data}=${DATA_RA}KB"
echo "top-app lat  : $(cat /dev/cpuctl/top-app/cpu.uclamp.latency_sensitive 2>/dev/null)"
echo "LMKD         : swap_free_low=$(getprop persist.device_config.lmkd_native.swap_free_low_percentage) pgscan=$(getprop persist.device_config.lmkd_native.pgscan_limit) file_low=$(getprop persist.device_config.lmkd_native.file_low_percentage) kill_heavy=$(getprop persist.device_config.lmkd_native.kill_heaviest_task)"
echo "AM sync lock : $(device_config get_sync_disabled_for_tests 2>/dev/null)"
dumpsys activity settings 2>/dev/null | grep -E 'CUR_MAX_CACHED_PROCESSES|use_oom_re_ranking' | head -n 4 || true
echo ""
echo "=== berlna-mmd Daemon ==="
PID=$(pidof berlna-mmd 2>/dev/null || true)
if [ -n "$PID" ]; then
  echo "Status: RUNNING (PID=$PID)"
  grep -E '^(VmRSS|VmSize):' "/proc/$PID/status" 2>/dev/null || true
else
  echo "Status: NOT RUNNING"
fi
if [ -x "$BIN" ]; then
  echo ""
  "$BIN" --config "$CFG" --status 2>&1 || true
fi
