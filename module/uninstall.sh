#!/system/bin/sh
pkill -x berlna-mmd >/dev/null 2>&1 || true

ORIG_SNAPSHOT=/dev/berlna_mem_opt.orig
LAT_SENS_NODE=/dev/cpuctl/top-app/cpu.uclamp.latency_sensitive
if [ -f "$ORIG_SNAPSHOT" ]; then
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
      LAT_SENS=*)
        val=${line#LAT_SENS=}
        if [ -n "$val" ] && [ -w "$LAT_SENS_NODE" ]; then
          echo "$val" > "$LAT_SENS_NODE" 2>/dev/null || true
        fi
        ;;
    esac
  done < "$ORIG_SNAPSHOT"
fi

rm -f /dev/berlna_mmd.status /dev/berlna_mmd.status.tmp /dev/berlna_mmd.lock "$ORIG_SNAPSHOT" "${ORIG_SNAPSHOT}.tmp"

for k in \
  swap_free_low_percentage \
  pgscan_limit \
  file_low_percentage \
  thrashing_limit \
  thrashing_limit_critical \
  psi_partial_stall_ms \
  psi_complete_stall_ms \
  swap_util_max \
  kill_heaviest_task; do
  resetprop --delete "persist.device_config.lmkd_native.$k" 2>/dev/null || true
done
setprop lmkd.reinit 1 2>/dev/null || true

device_config set_sync_disabled_for_tests none >/dev/null 2>&1 || true
settings delete global activity_manager_constants >/dev/null 2>&1 || true

for k in \
  max_cached_processes \
  use_oom_re_ranking \
  oom_re_ranking_number_to_re_rank \
  oom_re_ranking_lru_weight \
  oom_re_ranking_uses_weight \
  oom_re_ranking_rss_weight; do
  device_config delete activity_manager "$k" >/dev/null 2>&1 || true
done
