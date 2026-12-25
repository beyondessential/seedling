#!/bin/sh
# Register and install demo apps so there is something to look at.
# Usage: fixtures.sh <ctl> <demos-dir> <demo>...
# params-tour is always registered too, and left uninstalled.
set -eu
ctl="$1"
demos="$2"
shift 2
for demo in "$@"; do
    "$ctl" apps create "$demo" "$demos/$demo/"
    "$ctl" apps install "$demo"
done
"$ctl" apps create params-tour "$demos/params-tour/"
