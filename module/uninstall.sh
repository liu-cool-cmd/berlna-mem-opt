#!/system/bin/sh
ORIG_SNAPSHOT="${BERLNA_ORIG_SNAPSHOT:-/dev/berlna_mem_opt.orig}"
PERSIST_SNAPSHOT="${BERLNA_PERSIST_SNAPSHOT:-/data/adb/berlna_mem_opt.orig.persist}"
SYS_BLOCK_ROOT="${BERLNA_SYS_BLOCK_ROOT:-/sys/block}"
LAT_SENS_NODE="${BERLNA_LAT_SENS_NODE:-/dev/cpuctl/top-app/cpu.uclamp.latency_sensitive}"
SVC_LOCK="${BERLNA_SVC_LOCK:-/dev/berlna_mem_opt.svc.lock}"
SVC_GC="${SVC_LOCK}.gc"
LOCK_FILE="${BERLNA_LOCK_FILE:-/dev/berlna_mmd.lock}"
STATUS_FILE="${BERLNA_STATUS_FILE:-/dev/berlna_mmd.status}"

# Acquire shared lifecycle lock (race-free stale GC) so uninstall cannot race with service.sh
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

# 1. Stop berlna-mmd and confirm full exit BEFORE touching lock/status files
pkill -x berlna-mmd >/dev/null 2>&1 || true
for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25; do
  pidof berlna-mmd >/dev/null 2>&1 || break
  sleep 0.2
done
if pidof berlna-mmd >/dev/null 2>&1; then
  pkill -9 -x berlna-mmd >/dev/null 2>&1 || true
  for _ in 1 2 3 4 5; do
    pidof berlna-mmd >/dev/null 2>&1 || break
    sleep 0.2
  done
fi
DAEMON_STOPPED=1
if pidof berlna-mmd >/dev/null 2>&1; then
  DAEMON_STOPPED=0
fi

# 2. Restore volatile per-boot sysfs values (read_ahead_kb & latency_sensitive)
if [ -f "$ORIG_SNAPSHOT" ]; then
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
      LAT_SENS=*)
        val=${line#LAT_SENS=}
        if [ -n "$val" ] && [ -w "$LAT_SENS_NODE" ]; then
          echo "$val" > "$LAT_SENS_NODE" 2>/dev/null || true
        fi
        ;;
    esac
  done < "$ORIG_SNAPSHOT"
fi

if [ "$DAEMON_STOPPED" = "1" ]; then
  rm -f "$STATUS_FILE" "${STATUS_FILE}.tmp" "$LOCK_FILE" "$ORIG_SNAPSHOT" "${ORIG_SNAPSHOT}".tmp.*
else
  rm -f "$ORIG_SNAPSHOT" "${ORIG_SNAPSHOT}".tmp.*
fi

# Helpers for strict CSV key manipulation (preserves all third-party keys added before/after install)
strip_csv_key() {
  _cur="$1"
  _key="$2"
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
  printf '%s' "$_out"
}

merge_csv_kv() {
  _base=$(strip_csv_key "$1" "$2")
  if [ -n "$_base" ]; then
    printf '%s,%s=%s' "$_base" "$2" "$3"
  else
    printf '%s=%s' "$2" "$3"
  fi
}

# 3. Restore persistent LMKD / ActivityManager settings preserving third-party keys
device_config set_sync_disabled_for_tests none >/dev/null 2>&1 || true

RESTORE_OK=1
if [ -f "$PERSIST_SNAPSHOT" ] && [ -r "$PERSIST_SNAPSHOT" ]; then
  while IFS= read -r line; do
    case "$line" in
      AM_MAX_CACHED=*)
        val=${line#AM_MAX_CACHED=}
        if [ "$val" = "__UNKNOWN__" ]; then
          continue
        fi
        if AM_CUR=$(settings get global activity_manager_constants 2>/dev/null); then
          [ "$AM_CUR" = "null" ] && AM_CUR=""
          if [ "$val" = "__UNSET__" ] || [ -z "$val" ]; then
            AM_REST=$(strip_csv_key "$AM_CUR" "max_cached_processes")
            if [ -n "$AM_REST" ]; then
              settings put global activity_manager_constants "$AM_REST" >/dev/null 2>&1 || RESTORE_OK=0
            else
              settings delete global activity_manager_constants >/dev/null 2>&1 || RESTORE_OK=0
            fi
          else
            AM_REST=$(merge_csv_kv "$AM_CUR" "max_cached_processes" "$val")
            settings put global activity_manager_constants "$AM_REST" >/dev/null 2>&1 || RESTORE_OK=0
          fi
        else
          RESTORE_OK=0
        fi
        ;;
      LMKD:*=*)
        rest=${line#LMKD:}
        k=${rest%%=*}
        val=${rest#*=}
        if [ "$val" = "__UNKNOWN__" ]; then
          continue
        elif [ "$val" = "__UNSET__" ] || [ -z "$val" ]; then
          resetprop --delete "persist.device_config.lmkd_native.$k" 2>/dev/null || RESTORE_OK=0
        else
          setprop "persist.device_config.lmkd_native.$k" "$val" 2>/dev/null || RESTORE_OK=0
        fi
        ;;
      AMDC:*=*)
        rest=${line#AMDC:}
        k=${rest%%=*}
        val=${rest#*=}
        if [ "$val" = "__UNKNOWN__" ]; then
          continue
        elif [ "$val" = "__UNSET__" ] || [ -z "$val" ]; then
          device_config delete activity_manager "$k" >/dev/null 2>&1 || RESTORE_OK=0
        else
          device_config put activity_manager "$k" "$val" >/dev/null 2>&1 || RESTORE_OK=0
        fi
        ;;
    esac
  done < "$PERSIST_SNAPSHOT"
  if [ "$RESTORE_OK" = "1" ]; then
    rm -f "$PERSIST_SNAPSHOT" "${PERSIST_SNAPSHOT}".tmp.*
  fi
else
  # Missing persist snapshot: ONLY strip our max_cached_processes key (never delete unknown LMKD/AMDC user values)
  if AM_CUR=$(settings get global activity_manager_constants 2>/dev/null); then
    if [ -n "$AM_CUR" ] && [ "$AM_CUR" != "null" ]; then
      AM_REST=$(strip_csv_key "$AM_CUR" "max_cached_processes")
      if [ -n "$AM_REST" ]; then
        settings put global activity_manager_constants "$AM_REST" >/dev/null 2>&1 || RESTORE_OK=0
      else
        settings delete global activity_manager_constants >/dev/null 2>&1 || RESTORE_OK=0
      fi
    fi
  else
    RESTORE_OK=0
  fi
fi

setprop lmkd.reinit 1 2>/dev/null || true

if [ "$DAEMON_STOPPED" != "1" ] || [ "$RESTORE_OK" != "1" ]; then
  exit 1
fi
