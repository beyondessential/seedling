#!/usr/bin/env bash
# Assemble the Debian package from binaries that are already built.
#
#   build-deb.sh <target-triple> <version> <binaries-dir>
#
# Writes seedling-<target-triple>-<version>.deb to the current directory. The
# release workflow and the VM rigs both call this, so a package tested in a rig
# is assembled the way a released one is.
#
# spec: DEB

set -euo pipefail

usage="usage: build-deb.sh <target-triple> <version> <binaries-dir>"
target="${1:?$usage}"
version="${2:?$usage}"
d="$(cd "${3:?$usage}" && pwd)"
out="$PWD"

case "$target" in
  x86_64-unknown-linux-gnu)  arch=amd64 ;;
  aarch64-unknown-linux-gnu) arch=arm64 ;;
  *) echo "unexpected deb target $target" >&2; exit 1 ;;
esac

# dpkg-deb refuses a control directory that is not world-readable, which is
# what a hardened host's umask makes.
umask 022

cd "$(dirname "${BASH_SOURCE[0]}")/../.."

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
deb_dir="$work/root"
mkdir -p "$deb_dir/DEBIAN"

install -Dm755 "$d/seedling"     "$deb_dir/usr/bin/seedling"
install -Dm755 "$d/seedling-ctl" "$deb_dir/usr/bin/seedling-ctl"
install -Dm755 "$d/seedling-web" "$deb_dir/usr/bin/seedling-web"
install -Dm755 "$d/seedling-mesh" "$deb_dir/usr/bin/seedling-mesh"

install -Dm644 services/seedling.service     "$deb_dir/usr/lib/systemd/system/seedling.service"
install -Dm644 services/seedling-web.service "$deb_dir/usr/lib/systemd/system/seedling-web.service"
install -Dm644 services/seedling-web-tailscale-serve.service "$deb_dir/usr/lib/systemd/system/seedling-web-tailscale-serve.service"
# spec: DEB#bestools-daemon
install -Dm644 services/bestool-alertd-seedling.conf "$deb_dir/usr/lib/systemd/system/bestool-alertd.service.d/seedling.conf"
install -Dm644 etc/logrotate.d/seedling      "$deb_dir/etc/logrotate.d/seedling"
install -Dm644 etc/seedling/web.toml          "$deb_dir/etc/seedling/web.toml"
# spec: DEB#container-confinement
install -Dm644 etc/apparmor.d/seedling-container "$deb_dir/etc/apparmor.d/seedling-container"
# spec: DEB#upgrade
# needrestart runs after apt, and otherwise restarts any unit whose binary has
# been replaced.
install -Dm644 etc/needrestart/seedling.conf  "$deb_dir/etc/needrestart/conf.d/seedling.conf"
install -Dm644 README.md                      "$deb_dir/usr/share/doc/seedling/README.md"

# spec: DEB#contents
# From the daemon being packaged, so that it lists what went into it.
{
  cat << 'EOF'
On Debian systems, the full text of the GNU General Public License version 3,
under which Seedling is distributed, is in /usr/share/common-licenses/GPL-3.

EOF
  "$d/seedling" --licences
} > "$work/copyright"
install -Dm644 "$work/copyright" "$deb_dir/usr/share/doc/seedling/copyright"

# State directories, created empty and owned by root.
install -dm750 "$deb_dir/var/lib/seedling"
install -dm750 "$deb_dir/var/log/seedling"

# Files under /etc are conffiles: operator edits survive upgrades.
cat > "$deb_dir/DEBIAN/conffiles" << 'EOF'
/etc/seedling/web.toml
/etc/logrotate.d/seedling
/etc/apparmor.d/seedling-container
/etc/needrestart/conf.d/seedling.conf
EOF

# spec: DEB#host-firewall
# The rules the maintainer scripts keep in ufw, written into both of them, so
# that a removal looks for exactly what an install adds.
cat > "$work/firewall-rules" << 'EOF'
# Runs "$1" with each rule: what it is for, then the traffic as ufw lists it,
# which begins with "route" where the host forwards it.
each_firewall_rule() {
  "$1" "certificates for the proxy" "in on sdl-proxy to any port 7892 proto tcp"
  "$1" "DNS for the resolver" "in on sdl-resolver to any port 53"
  "$1" "metadata endpoint for pods" "in on sdp-+ to any port 80 proto tcp"
  "$1" "services of other servers of the mesh" "route in on sdp-+ to fd6d:6573:6800::/64"
  "$1" "services exposed to the mesh" "route in on sdl-mesh out on sdp-+"
  "$1" "other servers of the mesh" "6374/udp"
}

# Runs ufw on the allow rule for the traffic "$2", with the command "$1" where
# there is one, and any further arguments after the rule.
ufw_allow() {
  command="$1" traffic="$2"
  shift 2
  route=
  case "$traffic" in "route "*) route=route traffic="${traffic#route }" ;; esac
  # Unquoted, as each word of the rule is an argument.
  # shellcheck disable=SC2086
  ufw $route $command allow $traffic "$@" >/dev/null
}

# The command that "ufw_allow" runs for the traffic "$1", to tell an operator.
allow_rule() {
  case "$1" in
    "route "*) echo "ufw route allow ${1#route }" ;;
    *) echo "ufw allow $1" ;;
  esac
}
EOF

cat > "$deb_dir/DEBIAN/postinst" << 'EOF'
#!/bin/sh
set -e

DATA_DIR=/var/lib/seedling
LOG_DIR=/var/log/seedling
BESTOOL_KEY=/etc/bestool/seedling.key
ENABLEMENT="$DATA_DIR/enabled-units"

mkdir -p "$DATA_DIR" "$LOG_DIR"
chmod 750 "$DATA_DIR" "$LOG_DIR"

# Add a fingerprint to the daemon's bootstrap authorized keys file,
# which it imports on start. Never writes an entry twice.
authorize() {
  touch "$DATA_DIR/authorized_keys"
  if ! grep -q "^$1 " "$DATA_DIR/authorized_keys" 2>/dev/null; then
    echo "$1 $2" >> "$DATA_DIR/authorized_keys"
  fi
  chmod 600 "$DATA_DIR/authorized_keys"
}

# Ensure there is a client key at $1 authorized under the label $2, so
# the client it belongs to needs no manual fingerprint exchange.
# seedling-ctl generates a missing key and prints the fingerprint of
# whichever key is then there, keeping the key's format and its
# owner-only mode in one place; authorize is idempotent. So this
# re-authorizes a surviving key whose entry went with a wiped or
# restored data directory, rather than leaving its client locked out.
# Idempotent throughout, and a failure here is never fatal to the
# install.
bootstrap_identity() {
  mkdir -p "$(dirname "$1")"
  fp="$(seedling-ctl --key-file "$1" client fingerprint 2>/dev/null)" || return 0
  if [ -n "$fp" ]; then
    authorize "$fp" "$2"
  fi
}

@FIREWALL_RULES@

# Add the rule $2 to ufw, commented with what it is for ($1), unless ufw has a
# rule for the same traffic. That one may be ours from an earlier install, or
# the operator's: ufw takes an allow and a deny of the same traffic for one
# rule, so adding ours would turn their deny into an allow. rule_traffic is
# what each rule ufw has applies to.
add_firewall_rule() {
  # shellcheck disable=SC2154 # set by the caller
  if printf '%s\n' "$rule_traffic" | grep -qxF -e "$2"; then
    return 0
  fi
  ufw_allow "" "$2" comment "Seedling: $1" \
    || echo "WARNING: could not add the firewall rule '$(allow_rule "$2")'; without it, a firewall that denies this traffic blocks $1" >&2
}

if [ "$1" = configure ]; then
  # The web interface, so enabling its unit later needs no exchange.
  bootstrap_identity "$DATA_DIR/web.key" seedling-web

  # bestool, which drives Tamanu on a Seedling host through the
  # daemon rather than through the host service manager. The key is
  # root-only, so it grants no authority root does not already have
  # over this data directory, and `sudo bestool tamanu ...` works on
  # a freshly provisioned host with no operator step. bestool is only
  # recommended, so the key is made whether or not it is installed,
  # ready for when it is.
  # spec: DEB#bestool-identity
  bootstrap_identity "$BESTOOL_KEY" bestool

  # spec: DEB#host-firewall
  # Before any unit is started or restarted below. ufw keeps rules while it is
  # disabled, so they are there if the operator enables it later. A listing
  # that fails is not one without rules: adding to it could replace an
  # operator's deny, so nothing is added.
  if command -v ufw >/dev/null 2>&1; then
    if rules="$(ufw show added)"; then
      rule_traffic="$(printf '%s\n' "$rules" | sed -nE "s/ comment '.*'\$//; s/ log(-all)?( |\$)/\\2/; s/^ufw (route )?(allow|deny|reject|limit) /\\1/p")"
      each_firewall_rule add_firewall_rule
    else
      echo "WARNING: could not list ufw's rules, so none were added for Seedling; see 'Host firewall' in Seedling's deployment guide" >&2
    fi
  fi
fi

# spec: DEB#container-confinement
# Before the daemon is started or restarted below, so that it finds the
# profile there. From the next boot the host loads it with its others. The
# daemon also reports a profile it does not find, so this only warns.
#
# Whether AppArmor is on is read from the kernel, as the daemon reads it,
# rather than asked of aa-enabled: the apparmor package is only recommended,
# so a tool that is not installed would answer for the kernel, and the install
# would neither load the profile nor say that it had not. apparmor_parser
# missing is then one more way the load fails, and warns like any other.
if [ "$1" = configure ] \
  && [ "$(cat /sys/module/apparmor/parameters/enabled 2>/dev/null)" = Y ]; then
  apparmor_parser -r -T -W /etc/apparmor.d/seedling-container \
    || echo "WARNING: the AppArmor profile seedling-container could not be loaded; without it, containers run under Podman's default profile" >&2
fi

if [ -d /run/systemd/system ]; then
  systemctl daemon-reload || true
  # spec: DEB#bestools-daemon
  # The drop-in now refuses new starts of bestool's daemon, but one
  # already running would carry on until it next stopped. Its
  # enablement is the operator's, so it is left as it is.
  # A stop that fails (a wedged unit timing out, say) leaves the two
  # daemons running together, which is the whole thing the drop-in
  # prevents, so say so rather than install silently over it. It is
  # still not fatal: the package is installed either way, and the
  # operator deals with the unit the message names.
  if [ "$1" = configure ] && systemctl is-active --quiet bestool-alertd.service; then
    systemctl stop bestool-alertd.service \
      || echo "WARNING: bestool-alertd.service is running and could not be stopped; stop it before using Seedling" >&2
  fi
  # spec: DEB#install-after-removal
  # dpkg hands this script the version it last configured whether the
  # package was upgraded or removed and installed again, so the
  # record a removal leaves is what tells the two apart. Without it a
  # reinstall takes the upgrade branch below, whose try-restart does
  # nothing to the units the removal disabled, and the host's apps
  # stay stopped. An empty record is still a record: the operator had
  # every unit disabled, and that is what is restored.
  if [ "$1" = configure ] && [ -f "$ENABLEMENT" ]; then
    recorded="$(cat "$ENABLEMENT")"
    for unit in $recorded; do
      systemctl enable --now "$unit" || true
    done
    rm -f "$ENABLEMENT"
  elif [ "$1" = configure ] && [ -z "$2" ]; then
    # First install: start the daemon and the web interface. The web
    # interface authenticates via Tailscale headers and binds loopback,
    # so it is inert until the operator enables the tailscale-serve unit
    # (or configures a password + reverse proxy).
    systemctl enable --now seedling.service || true
    systemctl enable --now seedling-web.service || true
  else
    # Upgrade: pick up the new binaries. Workloads keep running, so a
    # restart is non-disruptive.
    # spec: DEB#upgrade
    # The mesh process is left as it is, since restarting it would drop the
    # connections of the mesh. The daemon says when it is out of date.
    systemctl try-restart seedling.service || true
    systemctl try-restart seedling-web.service || true
  fi
fi

exit 0
EOF
chmod 755 "$deb_dir/DEBIAN/postinst"

cat > "$deb_dir/DEBIAN/prerm" << 'EOF'
#!/bin/sh
set -e

ENABLEMENT=/var/lib/seedling/enabled-units

if [ "$1" = remove ] || [ "$1" = deconfigure ]; then
  if [ -d /run/systemd/system ]; then
    # spec: DEB#install-after-removal
    # Which units the operator had enabled, before the disabling
    # below loses that, so an install that follows restores their
    # choice rather than this script's. The whole list is written at
    # once, so a read never sees half of it, and it goes with the
    # data directory on purge. A record that cannot be written is
    # not fatal to the removal.
    if [ -d /var/lib/seedling ]; then
      enabled=
      for unit in seedling.service seedling-web.service seedling-web-tailscale-serve.service; do
        if systemctl is-enabled --quiet "$unit" 2>/dev/null; then
          enabled="$enabled $unit"
        fi
      done
      echo "$enabled" > "$ENABLEMENT" || true
    fi
    systemctl --no-reload disable --now seedling-web-tailscale-serve.service || true
    systemctl --no-reload disable --now seedling-web.service || true
    systemctl --no-reload disable --now seedling.service || true
    # spec: DEB#removal
    # After the daemon, which would start it again.
    if [ -e /etc/systemd/system/seedling-mesh.service ]; then
      systemctl --no-reload disable --now seedling-mesh.service || true
    fi
  fi
fi
exit 0
EOF
chmod 755 "$deb_dir/DEBIAN/prerm"

cat > "$deb_dir/DEBIAN/postrm" << 'EOF'
#!/bin/sh
set -e

# spec: DEB#removal
# The daemon wrote it, so no package holds it.
if [ "$1" = remove ]; then
  rm -f /etc/systemd/system/seedling-mesh.service \
    /etc/systemd/system/multi-user.target.wants/seedling-mesh.service
fi

if [ -d /run/systemd/system ]; then
  systemctl daemon-reload || true
fi

@FIREWALL_RULES@

# Delete the rule $2 from ufw if an allow of that traffic is one of ours. ours
# is the traffic of each allow rule ufw has that we commented, whatever we
# worded the rest of the comment as: an earlier release may have put something
# else where "$1" now is. A rule without that comment, and any deny, is the
# operator's.
delete_firewall_rule() {
  # shellcheck disable=SC2154 # set by the caller
  if ! printf '%s\n' "$ours" | grep -qxF -e "$2"; then
    return 0
  fi
  ufw_allow delete "$2" \
    || echo "WARNING: could not delete the firewall rule '$(allow_rule "$2")'" >&2
}

# spec: DEB#host-firewall
# spec: DEB#removal
# Here rather than in prerm, so that a removal dpkg abandons keeps the rules.
if [ "$1" = remove ] && command -v ufw >/dev/null 2>&1; then
  if rules="$(ufw show added)"; then
    ours="$(printf '%s\n' "$rules" | sed -nE "s/^ufw (route )?allow (.*) comment 'Seedling: .*'\$/\\1\\2/p")"
    each_firewall_rule delete_firewall_rule
  else
    echo "WARNING: could not list ufw's rules; any commented 'Seedling:' are left in place" >&2
  fi
fi

if [ "$1" = purge ]; then
  rm -rf /var/lib/seedling /var/log/seedling
  rmdir /etc/seedling 2>/dev/null || true
  # The identity we generated for bestool; /etc/bestool itself
  # belongs to the bestool package, so it stays.
  rm -f /etc/bestool/seedling.key
fi
exit 0
EOF
chmod 755 "$deb_dir/DEBIAN/postrm"

sed -i -e "/^@FIREWALL_RULES@\$/{r $work/firewall-rules" -e 'd}' "$deb_dir/DEBIAN/postinst" "$deb_dir/DEBIAN/postrm"

cat > "$deb_dir/DEBIAN/control" << EOF
Package: seedling
Version: $version
Section: admin
Priority: optional
Architecture: $arch
Depends: libc6 (>= 2.39), libgcc-s1, libsystemd0, libtss2-esys-3.0.2-0t64, libtss2-mu-4.0.1-0t64, libtss2-sys1t64, libtss2-tctildr0t64, libtss2-tcti-device0t64, podman (>= 5.0), podman (<< 6), nftables, iproute2, libnss-systemd, systemd-userdbd
Recommends: apparmor, btrfs-progs, bestool, kopia
Conflicts: bestool-alertd
Suggests: tailscale
Maintainer: BES Developers <support@bes.au>
Description: Lightweight high-level container app management
 Seedling manages container apps on a single host using podman, systemd,
 and nftables. This package ships the daemon (seedling), the web
 interface (seedling-web), the operator CLI (seedling-ctl), and the
 process that connects hosts to each other (seedling-mesh).
Homepage: https://github.com/beyondessential/seedling
EOF

dpkg-deb --build --root-owner-group "$deb_dir" "$out/seedling-${target}-${version}.deb"
