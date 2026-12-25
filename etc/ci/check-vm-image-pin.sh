#!/usr/bin/env bash
# Check that everything booting the BES Linux image names the same release.
#
# The release is pinned in the two VM rig recipes, one per architecture because
# a recipe can name only one image, and in the Lima template for the dev VM. A
# bump that misses one would leave people testing on different systems without
# anything saying so. The two recipes must also be the same but for the
# architecture and its checksums.

set -euo pipefail
cd "$(dirname "$0")/../.."

x86_64=.workhorse/rigs/vm-x86_64/RIG.md
aarch64=.workhorse/rigs/vm-aarch64/RIG.md
lima=docs/dev-vm.yaml
failed=0

# Prints "<image url> <sha256>" for each image a file pins.
pins() {
  awk '
    match($0, /https:[^ ]*\/linux-images\/[^ ]*\.qcow2/) { url = substr($0, RSTART, RLENGTH); next }
    url != "" && match($0, /[0-9a-f]{64}/) { print url, substr($0, RSTART, RLENGTH); url = "" }
  ' "$@"
}

recipes="$(pins "$x86_64" "$aarch64" | sort)"
template="$(pins "$lima" | sort)"

# Without this, a change of format that hid every pin would read as agreement.
if [ "$(wc -l <<<"$recipes")" -ne 2 ] || [ "$(wc -l <<<"$template")" -ne 2 ]; then
  echo "::error::expected one image pinned in each of $x86_64 and $aarch64, and two in $lima."
  exit 1
fi

if ! diff -u --label "the VM rig recipes" --label "$lima" <(echo "$recipes") <(echo "$template"); then
  echo "::error::the VM rig recipes and $lima pin different images. Bump all three files together."
  failed=1
fi

# The two images of one release have the same address but for the architecture.
if [ "$(cut -d' ' -f1 <<<"$recipes" | sed 's/arm64/amd64/' | sort -u | wc -l)" -ne 1 ]; then
  echo "::error::the two VM rig recipes pin different releases:"
  echo "$recipes"
  failed=1
fi

neutral() { sed -E 's/aarch64/x86_64/g; s/arm64/amd64/g; s/[0-9a-f]{64}/SHA256/g' "$1"; }
if ! diff -u --label "$x86_64" --label "$aarch64" <(neutral "$x86_64") <(neutral "$aarch64"); then
  echo "::error::the two VM rig recipes differ in more than the architecture."
  failed=1
fi

exit "$failed"
