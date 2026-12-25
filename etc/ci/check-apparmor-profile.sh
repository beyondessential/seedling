#!/usr/bin/env bash
# Check etc/apparmor.d/seedling-container against the Podman default profile it
# is derived from.
#
#   check-apparmor-profile.sh [--write] [<podman tag> | latest]
#
# The profile is Podman's own template with one change: the rules that admit
# signals and tracing between processes under the profile match any stack that
# includes it, not only the plain name. This derives it again from the template
# at a Podman release (the pinned one unless another is named) and fails on any
# difference. --write replaces the file instead, and is how to take a change of
# Podman's: move the pin, then run it.
#
# Exits 0 when they agree, 1 when they differ, and 2 when Podman's template
# could not be fetched or read, which says nothing about the profile.
#
# spec: LINUX#container-confinement

set -euo pipefail

pinned=v5.8.2
name=seedling-container

write=
if [[ "${1:-}" == --write ]]; then
    write=1
    shift
fi
tag="${1:-$pinned}"
profile="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/etc/apparmor.d/$name"

unknown() {
    echo "::error::$1" >&2
    exit 2
}

if [[ "$tag" == latest ]]; then
    tags="$(git ls-remote --tags --refs --sort=-v:refname https://github.com/containers/podman 'v*')" \
        || unknown "could not list Podman's releases"
    # Release candidates carry a suffix, which this pattern leaves out.
    tag="$(awk -F/ '$NF ~ /^v[0-9]+\.[0-9]+\.[0-9]+$/ && !found { print $NF; found = 1 }' <<< "$tags")"
    [[ -n "$tag" ]] || unknown "found no Podman release among its tags"
fi

url="https://raw.githubusercontent.com/containers/podman/$tag/vendor/go.podman.io/common/pkg/apparmor/apparmor_linux_template.go"
template="$(curl --proto '=https' -fsSL --retry 3 --max-time 20 "$url")" \
    || unknown "could not fetch Podman $tag's profile template from $url"

# shellcheck disable=SC2016 # the $value is the template's own
derived="$(
    awk '/^const defaultProfileTemplate = `/ { body = 1; next } /^`/ { body = 0 } body' <<< "$template" \
        | sed -E \
            -e '/^\{\{range \$value := \.Imports\}\}$/,/^\{\{end\}\}$/c\#include <tunables/global>' \
            -e '/^\{\{range \$value := \.InnerImports\}\}$/,/^\{\{end\}\}$/c\  #include <abstractions/base>' \
            -e '/^\{\{if ge \.Version [0-9]+\}\}$/d' \
            -e '/^\{\{end\}\}$/d' \
            -e '/With AppArmor 5\.0\+, child processes get a stacked profile/d' \
            -e '/peer=\{\{\.Name\}\}\/\/&\*,$/d' \
            -e "s|peer=\{\{\.Name\}\},|peer=\"{,**//\&}$name{,//\&**}\",|" \
            -e "s|\{\{\.Name\}\}|$name|g" \
        | cat -s
)"

# A template that changed shape must not pass as a profile.
[[ "$derived" == *"profile $name "* && "$derived" != *"{{"* ]] \
    || unknown "Podman $tag's template is not in the form this script reads; update the script"
[[ "$(grep -cF "peer=\"{,**//&}$name{,//&**}\"," <<< "$derived")" == 2 ]] \
    || unknown "Podman $tag's template no longer has one signal and one ptrace rule for the profile itself; update the script"

header="# The AppArmor profile Seedling runs containers under.
#
# This is the default profile Podman gives a container, except that the rules
# for a peer under this same profile match any stack of profiles that includes
# it. With no-new-privileges, crun leaves a container under two profiles at
# once, and Podman's own rules then deny its processes signals from each other.
#
# Derived by etc/ci/check-apparmor-profile.sh in Seedling's repository."

wanted="$header
$derived"

if [[ -n "$write" ]]; then
    printf '%s\n' "$wanted" > "$profile"
    echo "wrote $profile from Podman $tag"
elif ! diff -u --label "etc/apparmor.d/$name" --label "derived from Podman $tag" "$profile" <(printf '%s\n' "$wanted"); then
    echo "::error::etc/apparmor.d/$name is not what Podman $tag's default profile derives to." >&2
    exit 1
else
    echo "etc/apparmor.d/$name matches Podman $tag"
fi
