#!/bin/sh
# PaPaPad launcher used by niri spawn-at-startup.
cd /home/tomdan/PaPaPad || exit 1
exec ./target/release/papapad > /tmp/papapad-run.log 2>&1
