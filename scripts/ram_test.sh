#!/bin/zsh
# Phase 0 RAM/adblock test on a booted emulator/device.
#   AD=<agent-device path> scripts/ram_test.sh ferrow <maxLive> [adblock=true] [dwellMs=6000]
#   AD=<agent-device path> scripts/ram_test.sh chrome [dwellMs=6000]
# Prints total PSS (MB) of the browser + its renderer processes after all 30 URLs are open.
set -euo pipefail
ROOT=${0:a:h:h}
export ADB_MDNS=0
ADB=${ADB:-$HOME/Library/Android/sdk/platform-tools/adb}
URLS=(${(f)"$(<$ROOT/scripts/urls30.txt)"})
MODE=$1

pss() {  # sums PSS (KB) of processes whose name matches $1
  $ADB shell dumpsys meminfo | sed -n '/Total PSS by process/,/Total PSS by OOM/p' \
    | grep -E "$1" | sed -E 's/^ *([0-9,]+)K: ([^ ]+).*/\1 \2/' | tr -d ',' \
    | awk '{s+=$1; print "  " $1/1024 " MB " $2} END {print "TOTAL_MB " s/1024}'
}

$ADB shell am force-stop com.erdevirlabs.ferrow
[[ $MODE == chrome ]] || $ADB shell am force-stop com.android.chrome
sleep 2
if [[ $MODE == ferrow ]]; then
  LIVE=${2:-3}; ADBLOCK=${3:-true}; DWELL=${4:-6000}
  $ADB logcat -c
  $AD open com.erdevirlabs.ferrow --relaunch \
    --launch-args --es --launch-args urls --launch-args "${(j:,:)URLS}" \
    --launch-args --ei --launch-args maxLive --launch-args $LIVE \
    --launch-args --ez --launch-args adblock --launch-args $ADBLOCK \
    --launch-args --el --launch-args dwellMs --launch-args $DWELL \
    --launch-args --ei --launch-args recycle --launch-args ${RECYCLE:-0} >/dev/null
  PAT='com\.erdevirlabs\.ferrow|com\.google\.android\.webview:sandboxed'
  SAMPLES=()
  until $ADB logcat -d -s Ferrow | grep -q FERROW_DONE; do
    SAMPLES+=($(pss "$PAT" | awk '/TOTAL_MB/ {printf "%d", $2}'))
    sleep 5
  done
  print -l $SAMPLES | awk '{s+=$1; if ($1>m) m=$1} END {print "DURING_RUN samples=" NR " mean_MB=" int(s/NR) " peak_MB=" m}' 
  $ADB logcat -d -s Ferrow | grep -E "blocker|FERROW_DONE"
  pss 'com\.erdevirlabs\.ferrow|com\.google\.android\.webview:sandboxed'
else
  DWELL=${2:-6000}
  for i in {1..${#URLS}}; do
    $AD open com.android.chrome "--launch-args=-a" "--launch-args=android.intent.action.VIEW" \
      "--launch-args=-d" "--launch-args=${URLS[$i]}" \
      "--launch-args=-e" "--launch-args=com.android.browser.application_id" "--launch-args=ferrowtest$i" >/dev/null
    sleep $(( DWELL / 1000 ))
  done
  sleep $(( DWELL / 1000 ))
  pss 'com\.android\.chrome'
fi
