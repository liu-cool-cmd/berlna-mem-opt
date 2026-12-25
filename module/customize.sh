#!/system/bin/sh
ui_print "*********************************************"
ui_print " Berlna Memory Optimizer v1.0.3 (MMD + G3)   "
ui_print " ZRAM lz4->zstd | Chunked mmd | flock        "
ui_print " BBR+FQ | SSG | RA/uclamp toggles | AM Lock  "
ui_print " Zero SELinux rules | Zero UFS writeback     "
ui_print "*********************************************"

set_perm_recursive "$MODPATH" 0 0 0755 0644
set_perm "$MODPATH/bin/berlna-mmd" 0 0 0755
set_perm "$MODPATH/service.sh" 0 0 0755
set_perm "$MODPATH/action.sh" 0 0 0755
set_perm "$MODPATH/uninstall.sh" 0 0 0755

if [ ! -e /sys/block/zram0/recomp_algorithm ]; then
  ui_print "! WARNING: kernel does not expose recomp_algorithm"
fi
