#!/system/bin/sh
MODDIR=${0%/*}
CFG="$MODDIR/config.conf"
BIN="$MODDIR/bin/berlna-mmd"

# Wait for Android boot completion
while [ "$(getprop sys.boot_completed)" != "1" ]; do
  sleep 2
done
sleep 5

# Defaults
ZRAM_DEVICE=zram0
ZRAM_SIZE_MB=7680
ZRAM_PRIMARY_ALGO=lz4
ZRAM_SECONDARY_ALGO=zstd
ZSTD_COMPRESSION_LEVEL=3
ENABLE_WRITEBACK=0
ENABLE_BBR=1
TCP_CONG=bbr
DEFAULT_QDISC=fq
ENABLE_SSG=1
IO_SCHEDULER=ssg
ENABLE_READAHEAD=1
READ_AHEAD_KB=128
ENABLE_LATENCY_SENSITIVE=1
LOCK_AM_DEVICE_CONFIG=1
ORIG_SNAPSHOT=/dev/berlna_mem_opt.orig
[ -f "$CFG" ] && . "$CFG"

ZDEV="/dev/block/$ZRAM_DEVICE"
ZSYS="/sys/block/$ZRAM_DEVICE"
TARGET_BYTES=$((ZRAM_SIZE_MB * 1024 * 1024))

# Stop stock Android ZramWriteback scheduled job if present (non-fatal)
cmd jobscheduler cancel android 812 >/dev/null 2>&1 || true

# Apply zstd compression level before initializing secondary stream
if [ -w /sys/module/zstd/parameters/compression_level ]; then
  echo "$ZSTD_COMPRESSION_LEVEL" > /sys/module/zstd/parameters/compression_level 2>/dev/null || true
fi

# Reconfigure zram0 cleanly if size/algorithm/recomp_algorithm does not match
if [ -d "$ZSYS" ]; then
  CUR_SIZE=$(cat "$ZSYS/disksize" 2>/dev/null || echo 0)
  CUR_ALG=$(cat "$ZSYS/comp_algorithm" 2>/dev/null || echo "")
  CUR_RECOMP=$(cat "$ZSYS/recomp_algorithm" 2>/dev/null || echo "")
  NEED_RESET=0
  [ "$CUR_SIZE" != "$TARGET_BYTES" ] && NEED_RESET=1
  case "$CUR_ALG" in *"[${ZRAM_PRIMARY_ALGO}]"*) ;; *) NEED_RESET=1 ;; esac
  if [ -e "$ZSYS/recomp_algorithm" ] && [ -n "$ZRAM_SECONDARY_ALGO" ]; then
    case "$CUR_RECOMP" in *"[${ZRAM_SECONDARY_ALGO}]"*) ;; *) NEED_RESET=1 ;; esac
  fi

  if [ "$NEED_RESET" = "1" ]; then
    SWAP_TOTAL=$(awk '/^SwapTotal:/ {print $2}' /proc/meminfo)
    SWAP_FREE=$(awk '/^SwapFree:/ {print $2}' /proc/meminfo)
    MEM_AVAIL=$(awk '/^MemAvailable:/ {print $2}' /proc/meminfo)
    SWAP_USED=$((SWAP_TOTAL - SWAP_FREE))
    # Safety gate: never swapoff if MemAvailable cannot absorb swap + 512 MiB headroom
    if [ $((SWAP_USED + 524288)) -lt "${MEM_AVAIL:-0}" ] || [ "${SWAP_USED:-0}" -eq 0 ]; then
      if grep -q "$ZDEV" /proc/swaps 2>/dev/null; then
        swapoff "$ZDEV" 2>/dev/null || true
      fi
      if ! grep -q "$ZDEV" /proc/swaps 2>/dev/null; then
        echo 1 > "$ZSYS/reset"
        echo "$ZRAM_PRIMARY_ALGO" > "$ZSYS/comp_algorithm"
        if [ -w "$ZSYS/recomp_algorithm" ] && [ -n "$ZRAM_SECONDARY_ALGO" ]; then
          echo "algo=$ZRAM_SECONDARY_ALGO priority=1" > "$ZSYS/recomp_algorithm" 2>/dev/null || true
        fi
        echo "$TARGET_BYTES" > "$ZSYS/disksize"
        mkswap "$ZDEV" >/dev/null 2>&1
        swapon "$ZDEV"
      fi
    fi
  fi
fi

# Verified G3 refined VM / MGLRU / LMKD / ActivityManager tuning (one-shot)
echo 0 > /proc/sys/vm/page-cluster
echo 10 > /proc/sys/vm/watermark_scale_factor
echo 20 > /proc/sys/vm/dirty_ratio
echo 10 > /proc/sys/vm/dirty_background_ratio
echo 100 > /proc/sys/vm/swappiness

if [ -w /sys/kernel/mm/lru_gen/enabled ]; then
  echo 0x0003 > /sys/kernel/mm/lru_gen/enabled 2>/dev/null || true
  echo 1000 > /sys/kernel/mm/lru_gen/min_ttl_ms 2>/dev/null || true
fi

setprop persist.device_config.lmkd_native.swap_free_low_percentage 5
setprop persist.device_config.lmkd_native.pgscan_limit 10000
setprop persist.device_config.lmkd_native.file_low_percentage 12
setprop persist.device_config.lmkd_native.thrashing_limit 100
setprop persist.device_config.lmkd_native.thrashing_limit_critical 300
setprop persist.device_config.lmkd_native.psi_partial_stall_ms 100
setprop persist.device_config.lmkd_native.psi_complete_stall_ms 600
setprop persist.device_config.lmkd_native.swap_util_max 95
setprop persist.device_config.lmkd_native.kill_heaviest_task true
setprop lmkd.reinit 1

device_config put activity_manager max_cached_processes 96 >/dev/null 2>&1 || true
device_config put activity_manager use_oom_re_ranking true >/dev/null 2>&1 || true
device_config put activity_manager oom_re_ranking_number_to_re_rank 12 >/dev/null 2>&1 || true
device_config put activity_manager oom_re_ranking_lru_weight 0.5 >/dev/null 2>&1 || true
device_config put activity_manager oom_re_ranking_uses_weight 0.5 >/dev/null 2>&1 || true
device_config put activity_manager oom_re_ranking_rss_weight 0.0 >/dev/null 2>&1 || true
settings put global activity_manager_constants max_cached_processes=96 >/dev/null 2>&1 || true
if [ "$LOCK_AM_DEVICE_CONFIG" = "1" ]; then
  device_config set_sync_disabled_for_tests until_reboot >/dev/null 2>&1 || true
fi

# TCP BBR + FQ (runtime opt-in; kernel keeps stock cubic default)
if [ "$ENABLE_BBR" = "1" ]; then
  if [ -w /proc/sys/net/core/default_qdisc ]; then
    echo "$DEFAULT_QDISC" > /proc/sys/net/core/default_qdisc 2>/dev/null || true
  fi
  if [ -w /proc/sys/net/ipv4/tcp_congestion_control ] && \
     grep -qw "$TCP_CONG" /proc/sys/net/ipv4/tcp_available_congestion_control 2>/dev/null; then
    echo "$TCP_CONG" > /proc/sys/net/ipv4/tcp_congestion_control 2>/dev/null || true
  fi
fi

# Samsung SSG UFS I/O scheduler (runtime opt-in; kernel keeps stock bfq default)
if [ "$ENABLE_SSG" = "1" ]; then
  for d in /sys/block/sd*; do
    if [ -w "$d/queue/scheduler" ] && grep -qw "$IO_SCHEDULER" "$d/queue/scheduler" 2>/dev/null; then
      echo "$IO_SCHEDULER" > "$d/queue/scheduler" 2>/dev/null || true
    fi
  done
fi

# Idempotent snapshot of stock read_ahead_kb (sd* + dm-*, skip zram*/loop*) and top-app latency_sensitive
LAT_SENS_NODE=/dev/cpuctl/top-app/cpu.uclamp.latency_sensitive
if [ ! -f "$ORIG_SNAPSHOT" ]; then
  TMP_SNAP="${ORIG_SNAPSHOT}.tmp"
  : > "$TMP_SNAP"
  for d in /sys/block/sd* /sys/block/dm-*; do
    [ -r "$d/queue/read_ahead_kb" ] || continue
    dev=${d##*/}
    val=$(cat "$d/queue/read_ahead_kb" 2>/dev/null || true)
    [ -n "$val" ] && echo "RA:${dev}=${val}" >> "$TMP_SNAP"
  done
  if [ -r "$LAT_SENS_NODE" ]; then
    lsval=$(cat "$LAT_SENS_NODE" 2>/dev/null || true)
    [ -n "$lsval" ] && echo "LAT_SENS=${lsval}" >> "$TMP_SNAP"
  fi
  mv -f "$TMP_SNAP" "$ORIG_SNAPSHOT" 2>/dev/null || rm -f "$TMP_SNAP"
fi

# Apply or restore read_ahead_kb on sd* and dm-* block devices
if [ "$ENABLE_READAHEAD" = "1" ]; then
  for d in /sys/block/sd* /sys/block/dm-*; do
    if [ -w "$d/queue/read_ahead_kb" ]; then
      echo "$READ_AHEAD_KB" > "$d/queue/read_ahead_kb" 2>/dev/null || true
    fi
  done
elif [ -f "$ORIG_SNAPSHOT" ]; then
  while IFS= read -r line; do
    case "$line" in
      RA:*=*)
        rest=${line#RA:}
        dev=${rest%%=*}
        val=${rest#*=}
        if [ -w "/sys/block/$dev/queue/read_ahead_kb" ]; then
          echo "$val" > "/sys/block/$dev/queue/read_ahead_kb" 2>/dev/null || true
        fi
        ;;
    esac
  done < "$ORIG_SNAPSHOT"
fi

# Apply or restore top-app cpu.uclamp.latency_sensitive
if [ "$ENABLE_LATENCY_SENSITIVE" = "1" ]; then
  if [ -w "$LAT_SENS_NODE" ]; then
    echo 1 > "$LAT_SENS_NODE" 2>/dev/null || true
  fi
elif [ -f "$ORIG_SNAPSHOT" ]; then
  lsval=$(sed -n 's/^LAT_SENS=//p' "$ORIG_SNAPSHOT" | head -n 1)
  if [ -n "$lsval" ] && [ -w "$LAT_SENS_NODE" ]; then
    echo "$lsval" > "$LAT_SENS_NODE" 2>/dev/null || true
  fi
fi

# Start standalone Rust berlna-mmd daemon (pkill -x handles modules/ vs modules_update/ + flock in Rust)
pkill -x berlna-mmd >/dev/null 2>&1 || true
for _ in 1 2 3 4; do
  pidof berlna-mmd >/dev/null 2>&1 || break
  sleep 0.5
done
if [ -x "$BIN" ]; then
  nohup "$BIN" --config "$CFG" </dev/null >/dev/null 2>&1 &
fi
