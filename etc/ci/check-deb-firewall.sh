#!/usr/bin/env bash
# Check the ufw rules the Debian package adds and deletes.
#
# Builds the package around stand-in binaries, then installs, upgrades and
# removes it with the real dpkg and ufw. All of it happens in a throwaway
# container, so the machine's own packages and firewall are never touched.
#
# spec: DEB#host-firewall
# spec: DEB#removal

set -Eeuo pipefail

if [ "${1:-}" != --in-container ]; then
  cd "$(dirname "$0")/../.."
  exec podman run --rm --volume "$PWD:/repo:ro" --workdir /tmp docker.io/library/ubuntu:26.04 \
    bash /repo/etc/ci/check-deb-firewall.sh --in-container
fi

# A step that fails outside a check ends the run, so say which.
trap 'echo "FAILED: line $LINENO: $BASH_COMMAND" >&2' ERR

export DEBIAN_FRONTEND=noninteractive LC_ALL=C
{ apt-get update -qq && apt-get install -y -qq --no-install-recommends ufw; } > apt.log 2>&1 || { cat apt.log >&2; exit 1; }

mkdir bin
for name in seedling seedling-ctl seedling-web; do
  printf '#!/bin/sh\n' > "bin/$name"
  # The package build runs the daemon for the copyright file's contents.
  chmod 755 "bin/$name"
done
/repo/etc/ci/build-deb.sh x86_64-unknown-linux-gnu 1.0.0 bin > /dev/null
/repo/etc/ci/build-deb.sh x86_64-unknown-linux-gnu 1.0.1 bin > /dev/null
mv seedling-x86_64-unknown-linux-gnu-1.0.0.deb old.deb
mv seedling-x86_64-unknown-linux-gnu-1.0.1.deb new.deb

real_ufw="$(command -v ufw)"
failed=0

# The dependencies are not installed: no maintainer script needs them.
install_deb() { dpkg --force-depends --force-architecture -i "$1" > dpkg.log 2>&1 || { cat dpkg.log >&2; return 1; }; }
remove_deb() { dpkg --force-depends -r seedling > dpkg.log 2>&1 || { cat dpkg.log >&2; return 1; }; }
rules() { "$real_ufw" show added 2> /dev/null | sed -n 's/^ufw //p' | sort; }

# Start a case with no package and no rules.
reset() {
  dpkg --force-depends -P seedling > /dev/null 2>&1 || true
  # A reset backs the rules up under a name that holds the time in seconds, and
  # refuses where that is taken.
  rm -f /etc/ufw/*.rules.[0-9]*
  "$real_ufw" --force reset > /dev/null 2>&1
}

# Compare the rules ufw holds with those given on standard input.
expect() {
  local want got
  want="$(sort)"
  got="$(rules)"
  if [ "$want" != "$got" ]; then
    printf 'FAILED: %s\n--- expected\n%s\n--- found\n%s\n' "$1" "$want" "$got" >&2
    failed=1
  fi
}

expect_warning() {
  if ! grep -q "WARNING: $2" dpkg.log; then
    printf 'FAILED: %s: no warning beginning "%s" in\n' "$1" "$2" >&2
    cat dpkg.log >&2
    failed=1
  fi
}

proxy="allow in on sdl-proxy to any port 7892 proto tcp comment 'Seedling: certificates for the proxy'"
resolver="allow in on sdl-resolver to any port 53 comment 'Seedling: DNS for the resolver'"
metadata="allow in on sdp-+ to any port 7895 proto tcp comment 'Seedling: metadata endpoint for pods'"
forwarded="route allow out on sdl-proxy comment 'Seedling: requests to the proxy'
route allow in on sdl-proxy comment 'Seedling: the proxy to apps and beyond the host'
route allow in on sdp-+ out on sdl-resolver comment 'Seedling: pods to the resolver'
route allow in on sdp-+ out on sdp-+ comment 'Seedling: pods to services of other pods'
route allow in on sdp-+ comment 'Seedling: pods to beyond the host'
route allow in on sdl-resolver comment 'Seedling: the resolver to beyond the host'
route allow in on sdl-nat64 comment 'Seedling: pods to IPv4 beyond the host'"

reset
install_deb old.deb
expect "a first install adds the rules" <<< "$proxy
$resolver
$metadata
$forwarded"
if ! grep -qx 'ENABLED=no' /etc/ufw/ufw.conf; then
  echo "FAILED: installing the package enabled ufw" >&2
  failed=1
fi
# ufw goes by the first rule that matches, so this reads them in its order.
added="$("$real_ufw" show added 2> /dev/null | sed -n "s/ comment '.*'\$//; s/^ufw //p")"
position() { grep -nxF -- "$1" <<< "$added" | cut -d: -f1 || true; }
broad="$(position "route allow in on sdp-+")"
for traffic in "in on sdp-+ out on sdl-resolver" "in on sdp-+ out on sdp-+"; do
  narrow="$(position "route allow $traffic")"
  if [ -z "$narrow" ] || [ -z "$broad" ] || [ "$narrow" -ge "$broad" ]; then
    printf 'FAILED: a first install adds the rule for "%s" before the one for "in on sdp-+"\n--- found\n%s\n' "$traffic" "$added" >&2
    failed=1
  fi
done
"$real_ufw" delete allow in on sdp-+ to any port 7895 proto tcp > /dev/null 2>&1
"$real_ufw" route delete allow in on sdl-proxy > /dev/null 2>&1
install_deb new.deb
expect "an upgrade adds a missing rule and repeats none" <<< "$proxy
$resolver
$metadata
$forwarded"
"$real_ufw" allow 443/tcp > /dev/null 2>&1
remove_deb
expect "a removal deletes the package's rules alone" <<< "allow 443/tcp"

reset
"$real_ufw" deny in on sdl-proxy to any port 7892 proto tcp comment 'no certificates' > /dev/null 2>&1
"$real_ufw" allow in on sdl-resolver to any port 53 > /dev/null 2>&1
"$real_ufw" deny in on sdp-+ log to any port 7895 proto tcp > /dev/null 2>&1
"$real_ufw" route reject out on sdl-proxy > /dev/null 2>&1
"$real_ufw" route deny in on sdl-proxy > /dev/null 2>&1
"$real_ufw" route allow in on sdp-+ out on sdl-resolver > /dev/null 2>&1
"$real_ufw" route limit in on sdp-+ out on sdp-+ > /dev/null 2>&1
"$real_ufw" route deny in on sdp-+ log comment 'no internet' > /dev/null 2>&1
"$real_ufw" route deny in on sdl-resolver > /dev/null 2>&1
"$real_ufw" route deny in on sdl-nat64 > /dev/null 2>&1
operators="$(rules)"
if [ "$(wc -l <<< "$operators")" -ne 10 ]; then
  printf 'FAILED: ufw did not take the operator'"'"'s rules:\n%s\n' "$operators" >&2
  failed=1
fi
install_deb old.deb
expect "an install leaves the operator's rules for the same traffic" <<< "$operators"
install_deb new.deb
expect "an upgrade leaves the operator's rules for the same traffic" <<< "$operators"
remove_deb
expect "a removal leaves the operator's rules for the same traffic" <<< "$operators"

reset
# Denies of the operator's that name Seedling in their comments, so only a rule
# being an allow tells ours from theirs.
"$real_ufw" deny in on sdp-+ to any port 7895 proto tcp comment 'Seedling: blocked on purpose' > /dev/null 2>&1
"$real_ufw" route deny in on sdp-+ comment 'Seedling: no internet' > /dev/null 2>&1
theirs="$(rules)"
install_deb old.deb
# The resolver rule as an earlier release worded its comment.
"$real_ufw" delete allow in on sdl-resolver to any port 53 > /dev/null 2>&1
"$real_ufw" allow in on sdl-resolver to any port 53 comment 'Seedling: DNS for containers' > /dev/null 2>&1
remove_deb
expect "a removal deletes a rule an earlier release worded differently and keeps the operator's deny" <<< "$theirs"

reset
superseded="allow in on sdp-+ to any port 80 proto tcp"
install_deb old.deb
# The metadata endpoint's rule as earlier releases added it, at the port they
# served it at.
# shellcheck disable=SC2086
"$real_ufw" $superseded comment 'Seedling: metadata endpoint for pods' > /dev/null 2>&1
if ! grep -qF "$superseded" <<< "$(rules)"; then
  echo "FAILED: ufw did not take the earlier release's rule" >&2
  failed=1
fi
install_deb new.deb
expect "an upgrade deletes a rule only an earlier release needed" <<< "$proxy
$resolver
$metadata
$forwarded"
# shellcheck disable=SC2086
"$real_ufw" $superseded comment 'Seedling: metadata endpoint for pods' > /dev/null 2>&1
remove_deb
expect "a removal deletes a rule only an earlier release needed" < /dev/null
# shellcheck disable=SC2086
"$real_ufw" $superseded > /dev/null 2>&1
theirs="$(rules)"
install_deb old.deb
install_deb new.deb
remove_deb
expect "the operator's rule for the same traffic as a superseded one is kept" <<< "$theirs"

# A ufw that fails at the command named in /tmp/ufw-fails, and works otherwise.
cat > /usr/local/sbin/ufw << STUB
#!/bin/sh
if [ -e /tmp/ufw-fails ]; then
  case " \$* " in
    *" \$(cat /tmp/ufw-fails) "*)
      echo "ERROR: refused" >&2
      exit 1
      ;;
  esac
fi
exec $real_ufw "\$@"
STUB
chmod 755 /usr/local/sbin/ufw

reset
echo allow > /tmp/ufw-fails
install_deb old.deb
expect "rules that cannot be added do not fail the install" < /dev/null
expect_warning "rules that cannot be added" "could not add the firewall rule 'ufw allow in on sdl-proxy"
expect_warning "a forwarding rule that cannot be added" "could not add the firewall rule 'ufw route allow in on sdl-proxy'"
echo show > /tmp/ufw-fails
install_deb new.deb
expect "rules that cannot be listed are not added to" < /dev/null
expect_warning "rules that cannot be listed" "could not list ufw's rules"
rm /tmp/ufw-fails
install_deb new.deb
echo delete > /tmp/ufw-fails
remove_deb
expect "rules that cannot be deleted do not fail the removal" <<< "$proxy
$resolver
$metadata
$forwarded"
expect_warning "rules that cannot be deleted" "could not delete the firewall rule 'ufw allow in on sdl-proxy"
expect_warning "a forwarding rule that cannot be deleted" "could not delete the firewall rule 'ufw route allow in on sdl-proxy'"
rm /tmp/ufw-fails /usr/local/sbin/ufw

reset
apt-get purge -y -qq ufw > /dev/null 2>&1
install_deb old.deb
remove_deb

[ "$failed" -eq 0 ] && echo "the package's firewall rules are added, kept and deleted as specified"
exit "$failed"
