#!/system/bin/sh
MODDIR=${0%/*}
CFG="$MODDIR/config.conf"
BIN="$MODDIR/bin/berlna-mmd"

echo "=== Berlna Memory Optimizer (v1.0.1) ==="
echo "ZRAM disksize: $(cat /sys/block/zram0/disksize 2>/dev/null) bytes"
echo "Primary algo : $(cat /sys/block/zram0/comp_algorithm 2>/dev/null)"
echo "Recomp algo  : $(cat /sys/block/zram0/recomp_algorithm 2>/dev/null)"
echo "Zstd level   : $(cat /sys/module/zstd/parameters/compression_level 2>/dev/null)"
echo "Backing dev  : $(cat /sys/block/zram0/backing_dev 2>/dev/null)"
echo "mm_stat      : $(cat /sys/block/zram0/mm_stat 2>/dev/null)"
echo "MGLRU        : enabled=$(cat /sys/kernel/mm/lru_gen/enabled 2>/dev/null) min_ttl_ms=$(cat /sys/kernel/mm/lru_gen/min_ttl_ms 2>/dev/null)"
echo "VM           : swappiness=$(cat /proc/sys/vm/swappiness) page-cluster=$(cat /proc/sys/vm/page-cluster) wsf=$(cat /proc/sys/vm/watermark_scale_factor) dirty=$(cat /proc/sys/vm/dirty_ratio)"
echo "LMKD         : swap_free_low=$(getprop persist.device_config.lmkd_native.swap_free_low_percentage) pgscan=$(getprop persist.device_config.lmkd_native.pgscan_limit) file_low=$(getprop persist.device_config.lmkd_native.file_low_percentage) kill_heavy=$(getprop persist.device_config.lmkd_native.kill_heaviest_task)"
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
