# Package Seedling as a deb: test cases

Scenarios that verify the `seedling` deb keeps bestool's daemon off the host and only recommends bestool.

## Package build

- [x] The built deb depends on no `bestool`, recommends `bestool` and conflicts with `bestool-alertd` (verifies spec: DEB#package-relations). Checked on a deb built from the release workflow's packaging step.
- [x] The deb installs `/usr/lib/systemd/system/bestool-alertd.service.d/seedling.conf` (verifies spec: DEB#bestools-daemon).
- [x] The postinst passes shellcheck as a POSIX shell script.

## Install and purge

- [x] Install without bestool creates `/etc/bestool/seedling.key`, owner-only, and authorises it as `bestool` beside `seedling-web` (verifies spec: DEB#bestool-identity). Checked in a Debian container without systemd.
- [x] Purge removes the drop-in, `/var/lib/seedling` and `/etc/bestool/seedling.key` (verifies spec: DEB#removal).
- [ ] `apt-get install seedling` on a host with the standalone `bestool-alertd` package removes it (verifies spec: DEB#package-relations).
- [ ] `apt-get install seedling` on a host with `bestool` installed keeps `bestool` installed.

## bestool's daemon on a systemd host

- [x] With the drop-in in one unit directory and the unit file in another, `systemctl start` of the unit fails, the journal names the failed assert, and `Restart=always` does not retry it (verifies spec: DEB#bestools-daemon). Checked with a user unit standing in for `bestool-alertd.service`.
- [ ] Installing Seedling on a host where `bestool-alertd.service` is running stops it and leaves it enabled (verifies spec: DEB#bestools-daemon).
- [ ] A host with both units enabled boots with `seedling.service` running and `bestool-alertd.service` inactive, with an assert failure logged (verifies spec: DEB#bestools-daemon).
- [ ] Removing Seedling lets an enabled `bestool-alertd.service` start again (verifies spec: DEB#bestools-daemon).
- [ ] With an Ansible-templated `/etc/systemd/system/bestool-alertd.service`, the drop-in still blocks its start.
