#!/usr/bin/env bash
set -euo pipefail
REPO="/home/tomdan/PaPaPad"
BIN="$REPO/target/debug/papapad"
if [ -x "$REPO/target/release/papapad" ]; then
  BIN="$REPO/target/release/papapad"
fi
exec "$BIN" --lock > /tmp/papapad-lock.log 2>&1
