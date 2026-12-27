---
id: SEED
---

# Seedling

Seedling runs containerised apps on a single host, each app defined by a script and kept running by a daemon that operators control remotely.

## Requirements notation

The key words MUST, MUST NOT, REQUIRED, SHALL, SHALL NOT, SHOULD, SHOULD NOT, RECOMMENDED, NOT RECOMMENDED, MAY and OPTIONAL in Seedling's specifications are to be interpreted as described in BCP 14 ([RFC 2119](https://www.rfc-editor.org/rfc/rfc2119), [RFC 8174](https://www.rfc-editor.org/rfc/rfc8174)) when, and only when, they appear in all capitals, as here.

## External documents

| document | what it covers |
| --- | --- |
| [RFC 2119](https://www.rfc-editor.org/rfc/rfc2119) and [RFC 8174](https://www.rfc-editor.org/rfc/rfc8174) | the requirement keywords above |
| [Rhai](https://rhai.rs/book/) | the scripting language BSL is written in, under [BSL](language/overview.md) |
| [TOML 1.0.0](https://toml.io/en/v1.0.0) | the bundle metadata file and web interface configuration, under [BND](language/bundle.md), [WEB](web/serving.md), and TOML that std helpers write, under [FMT](language/structured-formats.md) |
| [TOML 1.1.0](https://toml.io/en/v1.1.0) | TOML that std helpers read, under [FMT](language/structured-formats.md) |
| [YAML 1.2.2](https://yaml.org/spec/1.2.2/) | YAML that std helpers write and read, under [FMT](language/structured-formats.md) |
| [Semantic Versioning 2.0.0](https://semver.org/spec/v2.0.0.html) | Seedling versions and `version-semver` parameters, under [BND](language/bundle.md), [STS](interface/status.md), [VER](language/version.md) |
| [Cargo version requirement syntax](https://doc.rust-lang.org/cargo/reference/specifying-dependencies.html#version-requirement-syntax) | version requirements, under [BND](language/bundle.md) |
| [Repology version comparison algorithm](https://github.com/repology/libversion/blob/master/doc/ALGORITHM.md) | the order of `version` parameters, under [VER](language/version.md) |
| [ECMA-427, 2nd edition](https://ecma-tc54.github.io/ECMA-427/) | Package URLs, under [PURL](language/purl.md) |
| [purl specification](https://github.com/package-url/purl-spec/tree/v1.1.1/docs/specification), v1.1.1 | the lenient Package URL grammar and how to parse a Package URL, under [PURL](language/purl.md) |
| [gitignore](https://git-scm.com/docs/gitignore) | patterns in `.seedignore` files, under [CLI](interface/client.md) |
| [GNU General Public License, version 3](https://www.gnu.org/licenses/gpl-3.0.html) | Seedling's licence, under [LIC](licensing.md) |
| [SPDX licence expressions](https://spdx.github.io/spdx-spec/v3.0.1/annexes/spdx-license-expressions/) and [SPDX licence list](https://spdx.org/licenses/) | the licences of third-party packages, under [LIC](licensing.md) |
| [POSIX `crontab`](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/crontab.html), Issue 8 | schedule expressions, under [ACN](language/action.md) |
| [POSIX Shell Command Language](https://pubs.opengroup.org/onlinepubs/9799919799/utilities/V3_chap02.html), Issue 8 | shell words, under [QUOT](language/quoting.md) |
| [IANA Time Zone Database](https://www.iana.org/time-zones) | time zone names, under [ACN](language/action.md), [CONST](language/constants.md) |
| [SipHash](https://www.aumasson.jp/siphash/siphash.pdf) | the hash of schedule `H` fields, under [ACN](language/action.md) |
| [Unicode Technical Standard #46](https://www.unicode.org/reports/tr46/) | internationalised domain names, under [URL](language/url.md) |
| [URL Standard](https://url.spec.whatwg.org/) | URLs, under [URL](language/url.md) |
| [RFC 5890](https://www.rfc-editor.org/rfc/rfc5890) | internationalised domain name labels, under [URL](language/url.md) |
| [Rust `regex` crate syntax](https://docs.rs/regex/1/regex/#syntax), major version 1 | regular expressions, under [REX](language/regex.md) |
| [zxcvbn](https://www.usenix.org/conference/usenixsecurity16/technical-sessions/presentation/wheeler) | password strength estimation, under [ACN](language/action.md) |
| [OCI Image Format Specification](https://github.com/opencontainers/image-spec) | container images and their configuration, under [CTR](language/container.md), [DEFN](interface/definitions.md), [IMGM](interface/images.md) |
| [OCI Distribution Specification](https://github.com/opencontainers/distribution-spec) | registries and fetching definitions, under [DEFN](interface/definitions.md), [IMGM](interface/images.md) |
| [capabilities(7)](https://man7.org/linux/man-pages/man7/capabilities.7.html) | container capabilities, under [CTR](language/container.md) |
| [signal(7)](https://man7.org/linux/man-pages/man7/signal.7.html) | stop signals, under [CTR](language/container.md) |
| [PostgreSQL 18](https://www.postgresql.org/docs/18/) | Postgres clusters, databases, roles, extensions and connection URIs, under [PGDB](language/postgres.md), [PGCL](runtime/postgres/clusters.md), [PGDA](runtime/postgres/databases.md) |
| [CloudNativePG image volume extensions](https://cloudnative-pg.io/docs/current/imagevolume_extensions) | the layout of extension images, under [PGCL](runtime/postgres/clusters.md) |
| [RFC 9000](https://www.rfc-editor.org/rfc/rfc9000) | QUIC, under [TRN](interface/transport.md), [WIRE](interface/wire.md), [SHL](interface/shells.md), [FWD](interface/port-forwards.md), [PRX](runtime/proxy.md), [MCON](mesh/connections.md), [MWIR](mesh/wire.md) |
| [RFC 9001](https://www.rfc-editor.org/rfc/rfc9001) | TLS over QUIC, under [TRN](interface/transport.md), [MCON](mesh/connections.md), [MWIR](mesh/wire.md) |
| [RFC 9221](https://www.rfc-editor.org/rfc/rfc9221) | QUIC datagrams, under [TRN](interface/transport.md), [WIRE](interface/wire.md), [FWD](interface/port-forwards.md), [MSVC](mesh/services.md), [MWIR](mesh/wire.md) |
| [RFC 9287](https://www.rfc-editor.org/rfc/rfc9287) | the QUIC bit, under [MWIR](mesh/wire.md) |
| [draft-seemann-quic-address-discovery](https://datatracker.ietf.org/doc/draft-seemann-quic-address-discovery/) | QUIC address discovery, under [MWIR](mesh/wire.md) |
| [draft-ietf-quic-multipath](https://datatracker.ietf.org/doc/draft-ietf-quic-multipath/) (Internet-Draft) | several paths in one QUIC connection, under [MWIR](mesh/wire.md) |
| [RFC 9846](https://www.rfc-editor.org/rfc/rfc9846) | TLS 1.3, under [TRN](interface/transport.md), [ING](language/ingress.md), [WEB](web/serving.md), [MCON](mesh/connections.md), [MWIR](mesh/wire.md) |
| [RFC 10024](https://www.rfc-editor.org/rfc/rfc10024) | the X25519MLKEM768 key exchange group, under [TRN](interface/transport.md), [WEB](web/serving.md), [MCON](mesh/connections.md) |
| [RFC 9147](https://www.rfc-editor.org/rfc/rfc9147) | DTLS 1.3, under [ING](language/ingress.md) |
| [RFC 7250](https://www.rfc-editor.org/rfc/rfc7250) | raw public keys in TLS, under [TRN](interface/transport.md) |
| [RFC 7301](https://www.rfc-editor.org/rfc/rfc7301) | ALPN, under [TRN](interface/transport.md), [MWIR](mesh/wire.md) |
| [RFC 6066](https://www.rfc-editor.org/rfc/rfc6066) | server name indication, under [TLS](runtime/tls/certificates.md) |
| [RFC 8032](https://www.rfc-editor.org/rfc/rfc8032) | Ed25519, under [CLI](interface/client.md), [TRN](interface/transport.md) |
| [RFC 8410](https://www.rfc-editor.org/rfc/rfc8410) | Ed25519 keys in PKIX, under [CLI](interface/client.md), [TRN](interface/transport.md) |
| [RFC 5480](https://www.rfc-editor.org/rfc/rfc5480) | elliptic-curve keys in PKIX, under [TRN](interface/transport.md), [MWIR](mesh/wire.md) |
| [RFC 5915](https://www.rfc-editor.org/rfc/rfc5915) | elliptic-curve private keys, under [CLI](interface/client.md) |
| [RFC 5958](https://www.rfc-editor.org/rfc/rfc5958) | private key encoding, under [CLI](interface/client.md), [TLSM](interface/tls.md), [CNPY](runtime/canopy.md) |
| [RFC 5280](https://www.rfc-editor.org/rfc/rfc5280) | X.509 certificates and SubjectPublicKeyInfo, under [TRN](interface/transport.md), [TLS](runtime/tls/certificates.md), [TLSM](interface/tls.md), [CNPY](runtime/canopy.md), [MWIR](mesh/wire.md) |
| [RFC 5612](https://www.rfc-editor.org/rfc/rfc5612) | the enterprise number for examples, under [MWIR](mesh/wire.md) |
| [RFC 2986](https://www.rfc-editor.org/rfc/rfc2986) | certificate signing requests, under [TLS](runtime/tls/certificates.md), [TLSM](interface/tls.md), [TCAN](runtime/tls/canopy.md) |
| [RFC 7468](https://www.rfc-editor.org/rfc/rfc7468) | PEM encoding, under [TLS](runtime/tls/certificates.md), [TLSM](interface/tls.md), [CNPY](runtime/canopy.md) |
| [RFC 9525](https://www.rfc-editor.org/rfc/rfc9525) | service identity and wildcard matching, under [TLS](runtime/tls/certificates.md) |
| [RFC 8555](https://www.rfc-editor.org/rfc/rfc8555) | ACME, under [TLS](runtime/tls/certificates.md), [TLSM](interface/tls.md) |
| [RFC 9773](https://www.rfc-editor.org/rfc/rfc9773) | ACME renewal information, under [TLS](runtime/tls/certificates.md), [TLSM](interface/tls.md) |
| [ACME Profiles Extension](https://datatracker.ietf.org/doc/draft-ietf-acme-profiles/) (Internet-Draft) | certificate profiles, under [TLS](runtime/tls/certificates.md) |
| [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457) | problem details in Canopy answers and metadata endpoint refusals, under [TCAN](runtime/tls/canopy.md), [CNPY](runtime/canopy.md), [CDNS](runtime/canopy-dns.md), [META](runtime/metadata-endpoint.md) |
| [age](https://age-encryption.org/v1) | the Canopy registration export, under [CNPY](runtime/canopy.md) |
| Canopy's [machines, applications, and identities](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/servers/overview.md) (FLT) and [device trust model](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/private-server/device-trust.md) (DTR) | machines and devices, under [CNPY](runtime/canopy.md) |
| Canopy's [identity tokens](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/public-server/identity-tokens.md) (IDT) | identity tokens, under [META](runtime/metadata-endpoint.md), [POD](language/pod.md) |
| [FIPS 180-4](https://csrc.nist.gov/pubs/fips/180-4/upd1/final) | SHA-256 and SHA-512, under [TRN](interface/transport.md), [DEFN](interface/definitions.md), [INFRA](runtime/infrastructure.md), [WEB](web/serving.md), [RND](language/random.md), [ENC](language/encoding.md), [MWIR](mesh/wire.md) |
| [RFC 2104](https://www.rfc-editor.org/rfc/rfc2104) | HMAC, under [RND](language/random.md), [ENC](language/encoding.md) |
| [NIST SP 800-38D](https://csrc.nist.gov/pubs/sp/800/38/d/final) | AES-GCM, under [MWIR](mesh/wire.md) |
| [RFC 5869](https://www.rfc-editor.org/rfc/rfc5869) | HKDF, under [MWIR](mesh/wire.md) |
| [RFC 8439](https://www.rfc-editor.org/rfc/rfc8439) | ChaCha20, under [RND](language/random.md) |
| [RFC 7693](https://www.rfc-editor.org/rfc/rfc7693) | BLAKE2b, under [ENC](language/encoding.md) |
| [BLAKE3 specification](https://github.com/BLAKE3-team/BLAKE3-specs/blob/master/blake3.pdf) | BLAKE3, under [ENC](language/encoding.md) |
| [A Future-Adaptable Password Scheme](https://www.usenix.org/legacy/events/usenix99/provos/provos.pdf) and [OpenBSD's crypt(3)](https://man.openbsd.org/crypt.3) | bcrypt password hashes, under [RND](language/random.md) |
| Canopy's [application DNS addresses](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/public-server/addresses.md) (ADR) | name registrations, under [CDNS](runtime/canopy-dns.md) |
| Canopy's [groups](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/servers/groups.md) (GRP) | environments, under [MJN](mesh/joining.md) |
| [FIPS 186-5](https://csrc.nist.gov/pubs/fips/186-5/final) | ECDSA P-256 and P-384, under [WEB](web/serving.md), [CNPY](runtime/canopy.md), [TRN](interface/transport.md), [MIDN](mesh/identity.md) |
| [FIPS 204](https://csrc.nist.gov/pubs/fips/204/final) | ML-DSA signatures, under [MIDN](mesh/identity.md), [MWIR](mesh/wire.md) |
| [RFC 9881](https://www.rfc-editor.org/rfc/rfc9881) | ML-DSA keys in PKIX, under [MWIR](mesh/wire.md) |
| [RFC 9106](https://www.rfc-editor.org/rfc/rfc9106) | Argon2 password hashes, under [WEB](web/serving.md), [RND](language/random.md) |
| [PHC string format](https://github.com/P-H-C/phc-string-format/blob/master/phc-sf-spec.md) | password hash encoding, under [WEB](web/serving.md), [RND](language/random.md) |
| [RFC 4648](https://www.rfc-editor.org/rfc/rfc4648) | base64 and hex encodings, under [DEFN](interface/definitions.md), [TCAN](runtime/tls/canopy.md), [RND](language/random.md), [ENC](language/encoding.md), [CNPY](runtime/canopy.md), [MWIR](mesh/wire.md) |
| [RFC 1952](https://www.rfc-editor.org/rfc/rfc1952) | gzip, under [DEFN](interface/definitions.md) |
| [RFC 8259](https://www.rfc-editor.org/rfc/rfc8259) | JSON, under [WIRE](interface/wire.md), [AUD](runtime/audit-log.md), [WEB](web/serving.md), [FMT](language/structured-formats.md) |
| [RFC 4180](https://www.rfc-editor.org/rfc/rfc4180) | CSV, under [MSHM](interface/mesh.md) |
| [IANA protocol numbers](https://www.iana.org/assignments/protocol-numbers/protocol-numbers.xhtml) | the protocols of mesh services, under [MWIR](mesh/wire.md) |
| [RFC 8949](https://www.rfc-editor.org/rfc/rfc8949) | CBOR, under [MWIR](mesh/wire.md) |
| [JSON Lines](https://jsonlines.org/) | the audit log format, under [AUD](runtime/audit-log.md) |
| [RFC 3339](https://www.rfc-editor.org/rfc/rfc3339) | timestamps, under [APPS](interface/apps.md), [CNPM](interface/canopy.md), [EVT](interface/events.md), [FLTS](interface/faults.md), [FWD](interface/port-forwards.md), [IMGM](interface/images.md), [INGM](interface/site-ingresses.md), [LOG](interface/logs.md), [SHL](interface/shells.md), [SVCM](interface/services.md), [TPL](interface/templates.md), [VOLM](interface/volumes.md), [WEB](web/serving.md) |
| [RFC 9562](https://www.rfc-editor.org/rfc/rfc9562) | UUIDs, under [IDN](runtime/identity.md), [RND](language/random.md), [ENC](language/encoding.md) |
| [RFC 9110](https://www.rfc-editor.org/rfc/rfc9110) | HTTP semantics, under [HTTP](language/http-service.md), [ING](language/ingress.md), [PRX](runtime/proxy.md), [SITE](runtime/site-resources.md), [WEB](web/serving.md), [CNPY](runtime/canopy.md), [META](runtime/metadata-endpoint.md) |
| [RFC 9111](https://www.rfc-editor.org/rfc/rfc9111) | HTTP caching, under [WEB](web/serving.md) |
| [RFC 9112](https://www.rfc-editor.org/rfc/rfc9112) | HTTP/1.1, under [ING](language/ingress.md), [PRX](runtime/proxy.md), [META](runtime/metadata-endpoint.md) |
| [RFC 7239](https://www.rfc-editor.org/rfc/rfc7239) | the `Forwarded` header, under [META](runtime/metadata-endpoint.md), [PRX](runtime/proxy.md) |
| [RFC 9113](https://www.rfc-editor.org/rfc/rfc9113) | HTTP/2, under [ING](language/ingress.md), [PRX](runtime/proxy.md) |
| [RFC 9114](https://www.rfc-editor.org/rfc/rfc9114) | HTTP/3, under [ING](language/ingress.md), [PRX](runtime/proxy.md) |
| [RFC 6585](https://www.rfc-editor.org/rfc/rfc6585) | status 429, under [PRX](runtime/proxy.md) |
| [RFC 8246](https://www.rfc-editor.org/rfc/rfc8246) | immutable responses, under [WEB](web/serving.md) |
| [RFC 3986](https://www.rfc-editor.org/rfc/rfc3986) | URIs and percent-encoding, under [PRX](runtime/proxy.md), [ENC](language/encoding.md) |
| [RFC 8878](https://www.rfc-editor.org/rfc/rfc8878) | Zstandard compression, under [HTTP](language/http-service.md), [MWIR](mesh/wire.md) |
| [RFC 2047](https://www.rfc-editor.org/rfc/rfc2047) | encoded header words, under [WEB](web/serving.md) |
| [RFC 7034](https://www.rfc-editor.org/rfc/rfc7034) | `X-Frame-Options`, under [WEB](web/serving.md) |
| [Content Security Policy Level 3](https://www.w3.org/TR/CSP3/) | the console's content security policy, under [WEB](web/serving.md) |
| [Permissions Policy](https://www.w3.org/TR/permissions-policy/) | the console's permissions policy, under [WEB](web/serving.md) |
| [Fetch](https://fetch.spec.whatwg.org/) and [HTML](https://html.spec.whatwg.org/) | cross-origin isolation headers, under [WEB](web/serving.md) |
| [Secure Contexts](https://www.w3.org/TR/secure-contexts/) | loopback origins, under [WEB](web/serving.md) |
| [WebTransport](https://www.w3.org/TR/webtransport/) and [WebTransport over HTTP/3](https://datatracker.ietf.org/doc/draft-ietf-webtrans-http3/) (Internet-Draft) | the web interface's session transport, under [WEB](web/serving.md) |
| [Tailscale Serve identity headers](https://tailscale.com/kb/1312/serve) | Tailscale authentication, under [WEB](web/serving.md) |
| [RFC 1035](https://www.rfc-editor.org/rfc/rfc1035) | DNS names and resource records, under [ING](language/ingress.md), [DNS](runtime/resolver.md), [SITE](runtime/site-resources.md) |
| [RFC 1123](https://www.rfc-editor.org/rfc/rfc1123) | host name labels, under [ING](language/ingress.md) |
| [RFC 3596](https://www.rfc-editor.org/rfc/rfc3596) | AAAA records, under [SITE](runtime/site-resources.md) |
| [RFC 8200](https://www.rfc-editor.org/rfc/rfc8200) | the IPv6 hop limit, under [META](runtime/metadata-endpoint.md) |
| [RFC 4291](https://www.rfc-editor.org/rfc/rfc4291) | IPv6 addressing, under [NAT64](runtime/nat64.md), [SVCM](interface/services.md), [IP](language/ip.md), [MWIR](mesh/wire.md) |
| [RFC 4632](https://www.rfc-editor.org/rfc/rfc4632) | CIDR prefix notation, under [IP](language/ip.md) |
| [RFC 5952](https://www.rfc-editor.org/rfc/rfc5952) | canonical IPv6 text, under [IP](language/ip.md) |
| [RFC 4193](https://www.rfc-editor.org/rfc/rfc4193) | unique local IPv6 addresses, under [INFRA](runtime/infrastructure.md) |
| [RFC 4443](https://www.rfc-editor.org/rfc/rfc4443) | ICMPv6, under [MSVC](mesh/services.md), [MWIR](mesh/wire.md) |
| [A Proposal for Proquints](https://arxiv.org/html/0901.4016) | pronounceable identifiers, under [MADR](mesh/addresses.md) |
| [RFC 6146](https://www.rfc-editor.org/rfc/rfc6146) | stateful NAT64, under [NAT64](runtime/nat64.md), [CONST](language/constants.md), [SITE](runtime/site-resources.md) |
| [RFC 6147](https://www.rfc-editor.org/rfc/rfc6147) | DNS64, under [NAT64](runtime/nat64.md), [CONST](language/constants.md) |
| [RFC 6052](https://www.rfc-editor.org/rfc/rfc6052) | IPv4-embedded IPv6 addresses, under [NAT64](runtime/nat64.md), [SITE](runtime/site-resources.md) |
| [RFC 6761](https://www.rfc-editor.org/rfc/rfc6761) | special-use domain names, under [SVCM](interface/services.md) |
| [RFC 7050](https://www.rfc-editor.org/rfc/rfc7050) | NAT64 prefix discovery, under [NAT64](runtime/nat64.md) |
| [RFC 1918](https://www.rfc-editor.org/rfc/rfc1918) | private IPv4 addresses, under [NAT64](runtime/nat64.md) |
| [RFC 7335](https://www.rfc-editor.org/rfc/rfc7335) | the IPv4 service continuity prefix, under [NAT64](runtime/nat64.md) |
| [RFC 6891](https://www.rfc-editor.org/rfc/rfc6891) | EDNS(0) payload sizes, under [FWD](interface/port-forwards.md) |
| [RFC 5424](https://www.rfc-editor.org/rfc/rfc5424) | syslog severity levels, under [LOG](interface/logs.md) |
| [systemd](https://systemd.io/), [systemd.unit(5)](https://www.freedesktop.org/software/systemd/man/latest/systemd.unit.html), [systemd.slice(5)](https://www.freedesktop.org/software/systemd/man/latest/systemd.slice.html), [systemd-journald.service(8)](https://www.freedesktop.org/software/systemd/man/latest/systemd-journald.service.html) and [systemd-resolved.service(8)](https://www.freedesktop.org/software/systemd/man/latest/systemd-resolved.service.html) | supervision, slices, the journal and the host resolver on Linux, under [LINUX](platform/linux.md) |
| [Journal export formats](https://systemd.io/JOURNAL_EXPORT_FORMATS/) | backed-up journal log files on Linux, under [LINUX](platform/linux.md) |
| [cgroup v2](https://docs.kernel.org/admin-guide/cgroup-v2.html) | control groups on Linux, under [LINUX](platform/linux.md) |
| [proc(5)](https://man7.org/linux/man-pages/man5/proc.5.html) | OOM score adjustment on Linux, under [LINUX](platform/linux.md) |
| [XDG Base Directory Specification](https://specifications.freedesktop.org/basedir-spec/latest/) | per-user state on Linux, under [LINUX](platform/linux.md) |
| [BTRFS](https://btrfs.readthedocs.io/) | the snapshotting volume store on Linux, under [LINUX](platform/linux.md) |
| [nftables](https://wiki.nftables.org/) | the packet filter on Linux, under [LINUX](platform/linux.md) |
| [TUN/TAP](https://docs.kernel.org/networking/tuntap.html) and [kernel_lockdown(7)](https://man7.org/linux/man-pages/man7/kernel_lockdown.7.html) | the NAT64 translator on Linux, under [LINUX](platform/linux.md) |
| [user_namespaces(7)](https://man7.org/linux/man-pages/man7/user_namespaces.7.html) and [mount_setattr(2)](https://man7.org/linux/man-pages/man2/mount_setattr.2.html) | user namespaces and ID-mapped mounts on Linux, under [LINUX](platform/linux.md) |
| [systemd UID and GID ranges](https://systemd.io/UIDS-GIDS/), [nss-systemd(8)](https://www.freedesktop.org/software/systemd/man/latest/nss-systemd.html), [JSON user records](https://systemd.io/USER_RECORD/) and [systemd user names](https://systemd.io/USER_NAMES/) | containers' ID ranges and their publication on Linux, under [LINUX](platform/linux.md) |

## Terminology

### Operator

A person or automated system that manages a host's apps through the [Operator Interface](#operator-interface).

### Host

The machine on which one Seedling daemon runs and manages apps.

### Runtime

The part of the Seedling daemon that evaluates app definitions, observes the host, and acts on it.

### Operator Interface

The network interface through which operators observe and control a host.
Defined in [OI](interface/overview.md).

### Web interface

The service that serves the console to browsers and relays their requests to a host.
Defined in [WEB](web/serving.md#web-interface).

### Console

The browser application through which an operator works with a host.
Defined in [UI](web/console.md#console).

### Canopy

The external fleet service a host reports its status to and obtains certificates from.
Defined in [CNPY](runtime/canopy.md#canopy).

### Mesh

The private, encrypted network that a deployment's hosts and its users' devices form with each other.
Defined in [MESH](mesh/overview.md#mesh).

### Mesh node

A participant in a mesh: a host, or a device a person uses.
Defined in [MESH](mesh/overview.md#node).

### Actor

The principal a request, and the events it causes, are attributed to.
Defined in [WIRE](interface/wire.md#actor).

### Fingerprint

The identifier of a key, derived from its public half.
Defined in [TRN](interface/transport.md#fingerprint).

### App

A named unit of software registered on a host, defined by one definition bundle.

### Definition bundle

The tree of files, including one or more script files, that defines an app.
Defined in [BND](language/bundle.md).

### Script

The BSL source that defines an app, formed from its definition bundle's script files.
Defined in [BSL](language/overview.md#script).

### Resource

A single declared thing an app is made of, such as a deployment, service, ingress or volume.
Defined in [BSL](language/overview.md#resource).

### Resource graph

The set of resources produced by evaluating an app's script with its parameter values.
Defined in [BSL](language/overview.md#resource-graph).

### Static resource

A resource declared when an app's script is evaluated outside every closure the runtime runs as a lifecycle operation.
Defined in [APP](language/app.md#static-resource).

### Action context

Evaluation inside an action closure, including a shell's closure.
Defined in [APP](language/app.md#action-context).

### Action

A named task an app declares, for an operator or the runtime to run.
Defined in [ACN](language/action.md#action).

### Gate

A named step an app declares, which the runtime keeps satisfied by running it whenever its key moves.
Defined in [GATE](language/gate.md#gate).

### Action closure

A closure a script hands the runtime to run as a lifecycle operation: the closure of an action or a shell, or a gate's body.
Defined in [ACN](language/action.md#action-closure).

### Runtime handle

The value through which an action closure directs the runtime.
Defined in [RT](language/rt.md#runtime-handle).

### Barrier

A wait in an action closure for resources to reach a lifecycle state.
Defined in [RT](language/rt.md#barrier).

### Ingress

An externally reachable endpoint of an app that delivers traffic to one of its services.
Defined in [ING](language/ingress.md#ingress).

### Volume

A resource holding a directory of data that containers mount.
Defined in [VOL](language/volume.md#volume).

### External volume

A volume the runtime supplies to an app under a name the app declares.
Defined in [VOL](language/volume.md#external-volume).

### Site volume

A volume an operator manages independently of any app.
Defined in [SITE](runtime/site-resources.md#site-volume).

### Site service

A service an operator manages independently of any app, forwarding to addresses outside the host's apps.
Defined in [SITE](runtime/site-resources.md#site-service).

### Site ingress

A hostname an operator or a discovery provider manages independently of any app.
Defined in [SITE](runtime/site-resources.md#site-ingress).

### Postgres cluster

A PostgreSQL server the runtime runs on a host under a name an operator gives it, holding the Postgres databases mapped to it.
Defined in [PGCL](runtime/postgres/clusters.md#postgres-cluster).

### Postgres database

A database an app declares by name, which the runtime creates on the Postgres cluster an operator maps it to.
Defined in [PGDB](language/postgres.md#postgres-database).

### Generation

A number identifying one state of an app's definition and parameter values.
Defined in [GEN](runtime/generation.md#generation-numbers).

### Generation history

The durable per-app record of every generation.
Defined in [GEN](runtime/generation.md#generation-history).

### Desired state

The resources that should exist for an app, each with its intended lifecycle state.
Defined in [RCN](runtime/reconciliation.md#desired-state).

### Lifecycle state

The stage a resource instance has reached between being wanted and being cleaned up.
Defined in [LCY](runtime/lifecycle.md#lifecycle-states).

### Install phase

Where an app stands in being installed: `NotInstalled`, `Installed` or `Uninstalling`.
An install moves an app to `Installed`, as [ACI](interface/actions.md#install) specifies, and an uninstall through `Uninstalling` back to `NotInstalled`, as [TRD](runtime/app-teardown.md) specifies.

### Lifecycle operation

A single run of an action closure, or of a gate, directing the runtime through a change to an app.
Defined in [OPS](runtime/operations.md#operation).

### World observation history

The timeline of facts the runtime has observed about each resource instance.
Defined in [HIST](runtime/history.md#world-observation-history).

### Autonomous operations log

The record of operations the runtime performed without direction from an action closure.
Defined in [HIST](runtime/history.md#autonomous-operations-log).

### Action execution log

The record of a lifecycle operation's progress through its action closure.
Defined in [HIST](runtime/history.md#action-execution-log).

### Data directory

The host directory holding the runtime's persistent state.
Defined in [ACTU](runtime/actuation.md#data-directory).

### Host prefix

The IPv6 unique local prefix within which the runtime assigns every address on a host.
Defined in [INFRA](runtime/infrastructure.md#host-prefix).

### Fault

A record of a condition on a host that needs an operator's attention.
Defined in [FLT](runtime/faults.md#fault).

### Breaker

A record under which the runtime does not evaluate again a script that ran out of evaluation time with the same definition and inputs.
Defined in [LIM](runtime/engine-limits.md#breaker).

### Licence notice

The statement of Seedling's copyright, licence and absence of warranty.
Defined in [LIC](licensing.md#licence-notice).

### Package listing

The record a Seedling release carries of the third-party packages in it and their licences.
Defined in [LIC](licensing.md#package-listing).

### Infrastructure software

The third-party software the runtime runs in containers of its own to serve every app.
Defined in [LIC](licensing.md#infrastructure-software).
