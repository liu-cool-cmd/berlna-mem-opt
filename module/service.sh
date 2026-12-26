#!/system/bin/sh
MODDIR=${0%/*}
CFG="$MODDIR/config.conf"
BIN="$MODDIR/bin/berlna-mmd"

# Serialize concurrent service.sh / uninstall.sh lifecycle invocations (race-free stale GC)
SVC_LOCK="${BERLNA_SVC_LOCK:-/dev/berlna_mem_opt.svc.lock}"
SVC_GC="${SVC_LOCK}.gc"
SVC_OWNED=0
_missing_pid_polls=0
for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
  if mkdir "$SVC_LOCK" 2>/dev/null; then
    echo "$$" > "$SVC_LOCK/pid" 2>/dev/null || { rmdir "$SVC_LOCK" 2>/dev/null || true; exit 1; }
    SVC_OWNED=1
    break
  fi
  _old_svc=$(cat "$SVC_LOCK/pid" 2>/dev/null || true)
  if [ -n "$_old_svc" ]; then
    _missing_pid_polls=0
    if ! kill -0 "$_old_svc" 2>/dev/null; then
      if mkdir "$SVC_GC" 2>/dev/null; then
        _recheck=$(cat "$SVC_LOCK/pid" 2>/dev/null || true)
        if [ -n "$_recheck" ] && ! kill -0 "$_recheck" 2>/dev/null; then
          rm -rf "$SVC_LOCK" 2>/dev/null || true
        fi
        rmdir "$SVC_GC" 2>/dev/null || true
        continue
      fi
    fi
  else
    _missing_pid_polls=$((_missing_pid_polls + 1))
    if [ "$_missing_pid_polls" -ge 4 ]; then
      if mkdir "$SVC_GC" 2>/dev/null; then
        if [ ! -s "$SVC_LOCK/pid" ]; then
          rm -rf "$SVC_LOCK" 2>/dev/null || true
        fi
        rmdir "$SVC_GC" 2>/dev/null || true
      fi
      _missing_pid_polls=0
      continue
    fi
  fi
  sleep 0.5
done
if [ "$SVC_OWNED" != "1" ]; then
  exit 1
fi
cleanup_lock() {
  if [ "$SVC_OWNED" = "1" ]; then
    _cur_pid=$(cat "$SVC_LOCK/pid" 2>/dev/null || true)
    [ "$_cur_pid" = "$$" ] && rm -rf "$SVC_LOCK" 2>/dev/null || true
  fi
}
trap 'cleanup_lock' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Wait for Android boot completion (skip delay in offline test harness)
if [ "${BERLNA_SKIP_BOOT_WAIT:-0}" != "1" ]; then
  while [ "$(getprop sys.boot_completed)" != "1" ]; do
    sleep 2
  done
  sleep 5
fi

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
STATUS_PATH=/dev/berlna_mmd.status
ORIG_SNAPSHOT="${BERLNA_ORIG_SNAPSHOT:-/dev/berlna_mem_opt.orig}"
PERSIST_SNAPSHOT="${BERLNA_PERSIST_SNAPSHOT:-/data/adb/berlna_mem_opt.orig.persist}"
SYS_BLOCK_ROOT="${BERLNA_SYS_BLOCK_ROOT:-/sys/block}"
LAT_SENS_NODE="${BERLNA_LAT_SENS_NODE:-/dev/cpuctl/top-app/cpu.uclamp.latency_sensitive}"
PROC_SWAPS="${BERLNA_PROC_SWAPS:-/proc/swaps}"
PROC_MEMINFO="${BERLNA_PROC_MEMINFO:-/proc/meminfo}"
PROC_VM_ROOT="${BERLNA_PROC_VM_ROOT:-/proc/sys/vm}"
[ -f "$CFG" ] && . "$CFG"

ZDEV="/dev/block/$ZRAM_DEVICE"
ZSYS="$SYS_BLOCK_ROOT/$ZRAM_DEVICE"
TARGET_BYTES=$((ZRAM_SIZE_MB * 1024 * 1024))

# Helper: stop running berlna-mmd cleanly and enforce confirmed exit
stop_mmd_daemon() {
  pkill -x berlna-mmd >/dev/null 2>&1 || true
  for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25; do
    pidof berlna-mmd >/dev/null 2>&1 || return 0
    sleep 0.2
  done
  pkill -9 -x berlna-mmd >/dev/null 2>&1 || true
  for _ in 1 2 3 4 5; do
    pidof berlna-mmd >/dev/null 2>&1 || return 0
    sleep 0.2
  done
  return 1
}

# Helper: extract exact key value from comma-separated Android settings string
extract_csv_key() {
  _cur="$1"
  _key="$2"
  if [ "$_cur" = "null" ] || [ -z "$_cur" ]; then
    return 1
  fi
  _old_ifs="$IFS"
  IFS=','
  for _tok in $_cur; do
    case "$_tok" in
      "${_key}="*)
        IFS="$_old_ifs"
        printf '%s' "${_tok#${_key}=}"
        return 0
        ;;
    esac
  done
  IFS="$_old_ifs"
  return 1
}

# Helper: merge key=value into comma-separated Android settings string with strict key boundaries
merge_csv_kv() {
  _cur="$1"
  _key="$2"
  _val="$3"
  if [ "$_cur" = "null" ] || [ -z "$_cur" ]; then
    printf '%s=%s' "$_key" "$_val"
    return 0
  fi
  _out=""
  _old_ifs="$IFS"
  IFS=','
  for _tok in $_cur; do
    case "$_tok" in
      ""|"${_key}="*) ;;
      *)
        if [ -n "$_out" ]; then
          _out="${_out},${_tok}"
        else
          _out="$_tok"
        fi
        ;;
    esac
  done
  IFS="$_old_ifs"
  if [ -n "$_out" ]; then
    printf '%s,%s=%s' "$_out" "$_key" "$_val"
  else
    printf '%s=%s' "$_key" "$_val"
  fi
}

# Helper: verify actual ZRAM sysfs + /proc/swaps state matches requested target
# Sets SWAP_ACTIVE, ZRAM_INTERFACE_OK, ZRAM_CONFIG_VERIFIED
verify_zram_state() {
  SWAP_ACTIVE=0
  ZRAM_INTERFACE_OK=1
  ZRAM_CONFIG_VERIFIED=0

  if [ ! -r "$ZSYS/disksize" ] || [ ! -r "$ZSYS/comp_algorithm" ]; then
    ZRAM_INTERFACE_OK=0
  fi
  if [ -n "$ZRAM_SECONDARY_ALGO" ] && [ ! -r "$ZSYS/recomp_algorithm" ]; then
    ZRAM_INTERFACE_OK=0
  fi
  if [ "$ENABLE_WRITEBACK" = "0" ] && [ ! -r "$ZSYS/backing_dev" ]; then
    ZRAM_INTERFACE_OK=0
  fi

  grep -q "$ZDEV" "$PROC_SWAPS" 2>/dev/null || return 1
  SWAP_ACTIVE=1
  [ "$ZRAM_INTERFACE_OK" = "1" ] || return 1

  if ! _sz=$(cat "$ZSYS/disksize" 2>/dev/null) || ! _alg=$(cat "$ZSYS/comp_algorithm" 2>/dev/null); then
    ZRAM_INTERFACE_OK=0
    return 1
  fi
  [ "$_sz" = "$TARGET_BYTES" ] || return 1
  case "$_alg" in *"[${ZRAM_PRIMARY_ALGO}]"*) ;; *) return 1 ;; esac

  if [ -n "$ZRAM_SECONDARY_ALGO" ]; then
    if ! _ralg=$(cat "$ZSYS/recomp_algorithm" 2>/dev/null); then
      ZRAM_INTERFACE_OK=0
      return 1
    fi
    _ralg_p1=$(printf '%s\n' "$_ralg" | sed -n '/^#1:/{p;q;}')
    case "$_ralg_p1" in *"[${ZRAM_SECONDARY_ALGO}]"*) ;; *) return 1 ;; esac
  fi
  if [ "$ENABLE_WRITEBACK" = "0" ]; then
    if ! _bd=$(cat "$ZSYS/backing_dev" 2>/dev/null); then
      ZRAM_INTERFACE_OK=0
      return 1
    fi
    [ "$_bd" = "none" ] || [ -z "$_bd" ] || return 1
  fi

  ZRAM_CONFIG_VERIFIED=1
  return 0
}

# 1. Stop any running berlna-mmd BEFORE touching ZRAM or restarting; fail fast if still alive
if ! stop_mmd_daemon; then
  exit 1
fi

# 2. Stop stock Android ZramWriteback scheduled job if present (non-fatal)
cmd jobscheduler cancel android 812 >/dev/null 2>&1 || true

# 3. Capture per-boot sysfs snapshot ATOMICALLY BEFORE modifying any read_ahead_kb / uclamp node
ORIG_OK=0
TMP_SNAP="${ORIG_SNAPSHOT}.tmp.$$"
_snap_prep=1
if [ -f "$ORIG_SNAPSHOT" ]; then
  cp "$ORIG_SNAPSHOT" "$TMP_SNAP" 2>/dev/null || _snap_prep=0
else
  ( : > "$TMP_SNAP" ) 2>/dev/null || _snap_prep=0
fi
if [ "$_snap_prep" = "1" ]; then
  for d in "$SYS_BLOCK_ROOT"/sd* "$SYS_BLOCK_ROOT"/dm-*; do
    [ -r "$d/queue/read_ahead_kb" ] || continue
    dev=${d##*/}
    if ! grep -q "^RA:${dev}=" "$TMP_SNAP" 2>/dev/null; then
      val=$(cat "$d/queue/read_ahead_kb" 2>/dev/null || true)
      [ -n "$val" ] && echo "RA:${dev}=${val}" >> "$TMP_SNAP" 2>/dev/null || _snap_prep=0
    fi
  done
  if [ -r "$LAT_SENS_NODE" ] && ! grep -q '^LAT_SENS=' "$TMP_SNAP" 2>/dev/null; then
    lsval=$(cat "$LAT_SENS_NODE" 2>/dev/null || true)
    [ -n "$lsval" ] && echo "LAT_SENS=${lsval}" >> "$TMP_SNAP" 2>/dev/null || _snap_prep=0
  fi
  if [ "$_snap_prep" = "1" ] && mv -f "$TMP_SNAP" "$ORIG_SNAPSHOT" 2>/dev/null; then
    ORIG_OK=1
  else
    rm -f "$TMP_SNAP" 2>/dev/null || true
  fi
else
  rm -f "$TMP_SNAP" 2>/dev/null || true
fi

# 4. Capture persistent Android settings/props ONCE BEFORE modifying any persistent value
LMKD_KEYS="swap_free_low_percentage pgscan_limit file_low_percentage thrashing_limit thrashing_limit_critical psi_partial_stall_ms psi_complete_stall_ms swap_util_max kill_heaviest_task"
AMDC_KEYS="max_cached_processes use_oom_re_ranking oom_re_ranking_number_to_re_rank oom_re_ranking_lru_weight oom_re_ranking_uses_weight oom_re_ranking_rss_weight"
PERSIST_OK=0
if [ -f "$PERSIST_SNAPSHOT" ] && [ -r "$PERSIST_SNAPSHOT" ]; then
  PERSIST_OK=1
else
  TMP_PSNAP="${PERSIST_SNAPSHOT}.tmp.$$"
  if ( : > "$TMP_PSNAP" ) 2>/dev/null; then
    _psnap_ok=1
    if _am_raw=$(settings get global activity_manager_constants 2>/dev/null); then
      if _am_val=$(extract_csv_key "$_am_raw" "max_cached_processes"); then
        echo "AM_MAX_CACHED=${_am_val}" >> "$TMP_PSNAP" 2>/dev/null || _psnap_ok=0
      else
        echo "AM_MAX_CACHED=__UNSET__" >> "$TMP_PSNAP" 2>/dev/null || _psnap_ok=0
      fi
    else
      echo "AM_MAX_CACHED=__UNKNOWN__" >> "$TMP_PSNAP" 2>/dev/null || _psnap_ok=0
    fi
    for k in $LMKD_KEYS; do
      if _v=$(getprop "persist.device_config.lmkd_native.$k" 2>/dev/null); then
        if [ -z "$_v" ]; then
          echo "LMKD:${k}=__UNSET__" >> "$TMP_PSNAP" 2>/dev/null || _psnap_ok=0
        else
          echo "LMKD:${k}=${_v}" >> "$TMP_PSNAP" 2>/dev/null || _psnap_ok=0
        fi
      else
        echo "LMKD:${k}=__UNKNOWN__" >> "$TMP_PSNAP" 2>/dev/null || _psnap_ok=0
      fi
    done
    for k in $AMDC_KEYS; do
      if _v=$(device_config get activity_manager "$k" 2>/dev/null); then
        if [ -z "$_v" ] || [ "$_v" = "null" ]; then
          echo "AMDC:${k}=__UNSET__" >> "$TMP_PSNAP" 2>/dev/null || _psnap_ok=0
        else
          echo "AMDC:${k}=${_v}" >> "$TMP_PSNAP" 2>/dev/null || _psnap_ok=0
        fi
      else
        echo "AMDC:${k}=__UNKNOWN__" >> "$TMP_PSNAP" 2>/dev/null || _psnap_ok=0
      fi
    done
    if [ "$_psnap_ok" = "1" ] && mv -f "$TMP_PSNAP" "$PERSIST_SNAPSHOT" 2>/dev/null; then
      PERSIST_OK=1
    else
      rm -f "$TMP_PSNAP" 2>/dev/null || true
    fi
  fi
fi

# 5. Apply zstd compression level before initializing secondary stream
if [ -w /sys/module/zstd/parameters/compression_level ]; then
  echo "$ZSTD_COMPRESSION_LEVEL" > /sys/module/zstd/parameters/compression_level 2>/dev/null || true
fi

# 6. Reconfigure zram0 cleanly with strict readback verification and emergency fallback
SWAP_ACTIVE=0
ZRAM_INTERFACE_OK=0
ZRAM_CONFIG_VERIFIED=0
ZRAM_RESET_ATTEMPTED=0
if [ -d "$ZSYS" ]; then
  if verify_zram_state; then
    NEED_RESET=0
  elif [ "$ZRAM_INTERFACE_OK" != "1" ] && [ "$SWAP_ACTIVE" = "1" ]; then
    # Required interface unreadable while swap is active: do NOT force unnecessary reset
    NEED_RESET=0
  else
    NEED_RESET=1
  fi

  if [ "$NEED_RESET" = "1" ]; then
    SWAP_TOTAL=$(awk '/^SwapTotal:/ {print $2}' "$PROC_MEMINFO" 2>/dev/null || echo 0)
    SWAP_FREE=$(awk '/^SwapFree:/ {print $2}' "$PROC_MEMINFO" 2>/dev/null || echo 0)
    MEM_AVAIL=$(awk '/^MemAvailable:/ {print $2}' "$PROC_MEMINFO" 2>/dev/null || echo 0)
    SWAP_USED=$((SWAP_TOTAL - SWAP_FREE))
    # Safety gate: never swapoff if MemAvailable cannot absorb swap + 512 MiB headroom
    if [ $((SWAP_USED + 524288)) -lt "${MEM_AVAIL:-0}" ] || [ "${SWAP_USED:-0}" -eq 0 ]; then
      ZRAM_RESET_ATTEMPTED=1
      if grep -q "$ZDEV" "$PROC_SWAPS" 2>/dev/null; then
        swapoff "$ZDEV" 2>/dev/null || true
      fi
      if ! grep -q "$ZDEV" "$PROC_SWAPS" 2>/dev/null; then
        _ok=1
        echo 1 > "$ZSYS/reset" 2>/dev/null || _ok=0
        if [ "$_ok" = "1" ]; then
          echo "$ZRAM_PRIMARY_ALGO" > "$ZSYS/comp_algorithm" 2>/dev/null || _ok=0
        fi
        if [ "$_ok" = "1" ] && [ -n "$ZRAM_SECONDARY_ALGO" ]; then
          if [ -w "$ZSYS/recomp_algorithm" ]; then
            echo "algo=$ZRAM_SECONDARY_ALGO priority=1" > "$ZSYS/recomp_algorithm" 2>/dev/null || _ok=0
          else
            _ok=0
          fi
        fi
        if [ "$_ok" = "1" ]; then
          echo "$TARGET_BYTES" > "$ZSYS/disksize" 2>/dev/null || _ok=0
        fi
        if [ "$_ok" = "1" ]; then
          mkswap "$ZDEV" >/dev/null 2>&1 && swapon "$ZDEV" >/dev/null 2>&1 || _ok=0
        fi
        # Emergency fallback so device is never left without active swap
        if [ "$_ok" != "1" ] && ! grep -q "$ZDEV" "$PROC_SWAPS" 2>/dev/null; then
          _fb=1
          echo 1 > "$ZSYS/reset" 2>/dev/null || _fb=0
          [ "$_fb" = "1" ] && echo lz4 > "$ZSYS/comp_algorithm" 2>/dev/null || _fb=0
          [ "$_fb" = "1" ] && echo "$TARGET_BYTES" > "$ZSYS/disksize" 2>/dev/null || _fb=0
          [ "$_fb" = "1" ] && mkswap "$ZDEV" >/dev/null 2>&1 && swapon "$ZDEV" >/dev/null 2>&1 || _fb=0
        fi
      fi
    fi
  elif ! grep -q "$ZDEV" "$PROC_SWAPS" 2>/dev/null; then
    swapon "$ZDEV" >/dev/null 2>&1 || true
  fi

  verify_zram_state || true
  if [ "$ZRAM_RESET_ATTEMPTED" = "1" ] && [ "$SWAP_ACTIVE" != "1" ]; then
    exit 1
  fi
fi

# 7. Verified G3 VM / MGLRU / LMKD / ActivityManager tuning
echo 0 > "$PROC_VM_ROOT/page-cluster" 2>/dev/null || true
echo 10 > "$PROC_VM_ROOT/watermark_scale_factor" 2>/dev/null || true
echo 20 > "$PROC_VM_ROOT/dirty_ratio" 2>/dev/null || true
echo 10 > "$PROC_VM_ROOT/dirty_background_ratio" 2>/dev/null || true
echo 100 > "$PROC_VM_ROOT/swappiness" 2>/dev/null || true

if [ -w /sys/kernel/mm/lru_gen/enabled ]; then
  echo 0x0003 > /sys/kernel/mm/lru_gen/enabled 2>/dev/null || true
  echo 1000 > /sys/kernel/mm/lru_gen/min_ttl_ms 2>/dev/null || true
fi

# Helper: allow modifying a persistent key ONLY when its original state is known (not __UNKNOWN__)
persist_key_known() {
  grep -q "^${1}=" "$PERSIST_SNAPSHOT" 2>/dev/null && ! grep -q "^${1}=__UNKNOWN__$" "$PERSIST_SNAPSHOT" 2>/dev/null
}

# Apply persistent G3 LMKD/AM settings ONLY when persistent snapshot succeeded AND ZRAM matches target
if [ "$PERSIST_OK" = "1" ] && { [ "$ZRAM_CONFIG_VERIFIED" = "1" ] || [ "${BERLNA_TEST_ASSUME_SWAP:-0}" = "1" ]; }; then
  _lmkd_changed=0
  for pair in \
    "swap_free_low_percentage:5" \
    "pgscan_limit:10000" \
    "file_low_percentage:12" \
    "thrashing_limit:100" \
    "thrashing_limit_critical:300" \
    "psi_partial_stall_ms:100" \
    "psi_complete_stall_ms:600" \
    "swap_util_max:95" \
    "kill_heaviest_task:true"; do
    k=${pair%%:*}
    v=${pair#*:}
    if persist_key_known "LMKD:${k}"; then
      setprop "persist.device_config.lmkd_native.$k" "$v" 2>/dev/null && _lmkd_changed=1 || true
    fi
  done
  [ "$_lmkd_changed" = "1" ] && setprop lmkd.reinit 1 2>/dev/null || true

  for pair in \
    "max_cached_processes:96" \
    "use_oom_re_ranking:true" \
    "oom_re_ranking_number_to_re_rank:12" \
    "oom_re_ranking_lru_weight:0.5" \
    "oom_re_ranking_uses_weight:0.5" \
    "oom_re_ranking_rss_weight:0.0"; do
    k=${pair%%:*}
    v=${pair#*:}
    if persist_key_known "AMDC:${k}"; then
      device_config put activity_manager "$k" "$v" >/dev/null 2>&1 || true
    fi
  done

  if persist_key_known "AM_MAX_CACHED"; then
    if AM_CUR=$(settings get global activity_manager_constants 2>/dev/null); then
      AM_NEW=$(merge_csv_kv "$AM_CUR" "max_cached_processes" "96")
      settings put global activity_manager_constants "$AM_NEW" >/dev/null 2>&1 || true
    fi
  fi

  if [ "$LOCK_AM_DEVICE_CONFIG" = "1" ]; then
    device_config set_sync_disabled_for_tests until_reboot >/dev/null 2>&1 || true
  fi
fi

# 8. TCP BBR + FQ (runtime opt-in; kernel keeps stock cubic default)
if [ "$ENABLE_BBR" = "1" ]; then
  if [ -w /proc/sys/net/core/default_qdisc ]; then
    echo "$DEFAULT_QDISC" > /proc/sys/net/core/default_qdisc 2>/dev/null || true
  fi
  if [ -w /proc/sys/net/ipv4/tcp_congestion_control ] && \
     grep -qw "$TCP_CONG" /proc/sys/net/ipv4/tcp_available_congestion_control 2>/dev/null; then
    echo "$TCP_CONG" > /proc/sys/net/ipv4/tcp_congestion_control 2>/dev/null || true
  fi
fi

# 9. Samsung SSG UFS I/O scheduler (runtime opt-in; kernel keeps stock bfq default)
if [ "$ENABLE_SSG" = "1" ]; then
  for d in "$SYS_BLOCK_ROOT"/sd*; do
    if [ -w "$d/queue/scheduler" ] && grep -qw "$IO_SCHEDULER" "$d/queue/scheduler" 2>/dev/null; then
      echo "$IO_SCHEDULER" > "$d/queue/scheduler" 2>/dev/null || true
    fi
  done
fi

# 10. Apply or restore read_ahead_kb ONLY for devices recorded in verified sysfs snapshot
if [ "$ORIG_OK" = "1" ]; then
  if [ "$ENABLE_READAHEAD" = "1" ]; then
    for d in "$SYS_BLOCK_ROOT"/sd* "$SYS_BLOCK_ROOT"/dm-*; do
      dev=${d##*/}
      if [ -w "$d/queue/read_ahead_kb" ] && grep -q "^RA:${dev}=" "$ORIG_SNAPSHOT" 2>/dev/null; then
        echo "$READ_AHEAD_KB" > "$d/queue/read_ahead_kb" 2>/dev/null || true
      fi
    done
  else
    while IFS= read -r line; do
      case "$line" in
        RA:*=*)
          rest=${line#RA:}
          dev=${rest%%=*}
          val=${rest#*=}
          if [ -w "$SYS_BLOCK_ROOT/$dev/queue/read_ahead_kb" ]; then
            echo "$val" > "$SYS_BLOCK_ROOT/$dev/queue/read_ahead_kb" 2>/dev/null || true
          fi
          ;;
      esac
    done < "$ORIG_SNAPSHOT"
  fi
fi

# 11. Apply or restore top-app cpu.uclamp.latency_sensitive ONLY if backed up in snapshot
if [ "$ORIG_OK" = "1" ] && grep -q '^LAT_SENS=' "$ORIG_SNAPSHOT" 2>/dev/null; then
  if [ "$ENABLE_LATENCY_SENSITIVE" = "1" ]; then
    if [ -w "$LAT_SENS_NODE" ]; then
      echo 1 > "$LAT_SENS_NODE" 2>/dev/null || true
    fi
  else
    lsval=$(sed -n 's/^LAT_SENS=//p' "$ORIG_SNAPSHOT" | head -n 1)
    if [ -n "$lsval" ] && [ -w "$LAT_SENS_NODE" ]; then
      echo "$lsval" > "$LAT_SENS_NODE" 2>/dev/null || true
    fi
  fi
fi

# 12. Start standalone Rust berlna-mmd daemon & enforce startup verification
if [ "${BERLNA_SKIP_DAEMON:-0}" != "1" ]; then
  if [ ! -x "$BIN" ]; then
    exit 1
  fi
  nohup "$BIN" --config "$CFG" </dev/null >/dev/null 2>&1 &
  NEW_PID=$!
  DAEMON_STARTED=0
  for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15; do
    if grep -Fxq "pid=$NEW_PID" "$STATUS_PATH" 2>/dev/null && kill -0 "$NEW_PID" 2>/dev/null; then
      DAEMON_STARTED=1
      break
    fi
    kill -0 "$NEW_PID" 2>/dev/null || break
    sleep 0.2
  done
  if [ "$DAEMON_STARTED" != "1" ]; then
    exit 1
  fi
fi
