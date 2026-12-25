# X10: Seedling's containers and the host firewall

## Decisions

- The Debian package adds ufw rules. linux-images stays as it is, and the daemon does not edit ufw.
- Three rules: proxy, resolver and metadata endpoint. The metadata endpoint passes today only because the BES image opens port 80 to everyone.
- The daemon checks each path from the container's side and files a fault. It never holds workloads back for it.
- A site service on the host itself stays the operator's to open.

## Notes on ufw

Checked with ufw 0.36.2 in an Ubuntu 26.04 container.

- `ufw allow` replaces an operator's `deny` for the same traffic ("Rule updated"), and rewrites the comment on an operator's own identical `allow`. Look at the existing rules before adding.
- Adding while ufw is inactive stores the rule and does not enable ufw.
- `sdp-+` is accepted as an interface and matches by prefix.
- Deleting a rule that does not exist exits 0.
- `ufw reset` drops the rules. `dpkg-reconfigure seedling` should run the postinst again and restore them, as it should where ufw is installed after Seedling. Neither was tested.

## Steps

- [ ] Add the rules in the postinst in `etc/ci/build-deb.sh`, before the units start, and delete them in the prerm on removal only.
- [ ] Add drops for the certificate endpoint and DNS relay to the isolation table's `to_host` chain, for traffic from any other interface. Loopback has to pass. `docs/networking.md` and `docs/threat-model.md` describe the rules.
- [ ] Check the endpoints from inside the containers' networks, and file and clear `runtime_endpoint_unreachable`. A UDP check has to tell a dropped query from an upstream that does not answer.
- [ ] `docs/deploying.md`: the rules, what to do with another firewall or with ufw installed or reset later, and site services on the host. `docs/networking.md`: the endpoints and the fault.
- [ ] Remove the two rules from `.workhorse/rigs/shared/vm/guest-seed`, and their mentions in both VM rigs' `RIG.md` and in `docs/dev-vm.md`.
- [ ] Lease the VM rig and confirm that HTTPS, outside DNS and the metadata endpoint work with only the package's rules, and that the fault files and clears as a rule is removed and restored.

## Overlap

- Y10 (the certificate endpoint is bound once at startup) shows up as this fault, with the text saying that the daemon is not listening. Y10 keeps the bind fix, and its workaround in `guest-seed` stays until then.
- D11 and E11 also touch the maintainer scripts.
