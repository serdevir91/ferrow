#!/bin/zsh
# Mac smoke test of a built Ferrow.app (scripts/build_mac.sh). Uses a fresh data dir each run.
#  1. Local test page (scripts/smoke/): the ad script (EasyList "/ads?zone=") must not run, the
#     tracker (EasyPrivacy ||googletagmanager.com^) must fail, the control script must run.
#  2. Same page with --no-adblock: the ad script and the tracker must load (proves step 1).
#  3. A real site: page loads, something is blocked, cosmetic page_script ran.
# Exit codes of `ferrow --smoke` (AGENTS.md): 3 nothing blocked, 4 no load, 9 incognito failed,
# 10 menu popup or settings window did not open.
set -uo pipefail
ROOT=${0:a:h:h}
APP=${APP:-$ROOT/dist/mac/Ferrow.app}
BIN=$APP/Contents/MacOS/ferrow
REAL=${REAL:-https://www.theverge.com/}
PORT=${PORT:-8765}
TMP=$(mktemp -d)
python3 $ROOT/scripts/smoke/server.py $PORT 2>$TMP/server.log &
SERVER=$!
trap 'kill $SERVER 2>/dev/null; rm -rf $TMP' EXIT
sleep 1
fail=0
run() { # name, extra args...
  local name=$1; shift
  FERROW_DATA=$TMP/$name $BIN "$@" >$TMP/$name.out 2>$TMP/$name.err
  local code=$?
  echo "[$name] exit=$code $(cat $TMP/$name/smoke.txt 2>/dev/null)"
  return $code
}
check() { # name, pattern
  if grep -qF -- "$2" $TMP/$1/smoke.txt; then echo "  ok: $2"; else echo "  FAIL: $2"; fail=1; fi
}
run blocked --smoke http://127.0.0.1:$PORT/ || fail=1
check blocked '\"ok\":1'; check blocked '\"ad\":0'; check blocked '\"gtm\":\"error\"'
check blocked 'popup=1'; check blocked 'settings=1'
run open --smoke http://127.0.0.1:$PORT/ --no-adblock; c=$?
[[ $c == 3 ]] || { echo "  FAIL: expected exit 3 (nothing blocked) without ad blocking, got $c"; fail=1; }
check open '\"ok\":1'; check open '\"ad\":1'; check open '\"gtm\":\"load\"'
run real --smoke $REAL || fail=1
check real '\"cos\":true'
echo "rules: $(grep -oE 'WebKit: [^;]*dropped, compiled in [0-9]+ s' $TMP/blocked/smoke.txt | head -1)"
pkill -f "$BIN" 2>/dev/null
exit $fail
