---
id: LIC
---

# Licensing

Applies to the licence Seedling is distributed under, to the record a Seedling release carries of the third-party packages in it and their licences, and to the credit it gives the software it runs beside itself.

## Borrowed terms

| term | meaning |
| --- | --- |
| SPDX licence expression | the licences a package may be used under, written as short identifiers joined by `AND`, `OR` and `WITH`, [SPDX licence expressions](https://spdx.github.io/spdx-spec/v3.0.1/annexes/spdx-license-expressions/) |
| SPDX licence list | the published list of licences, each with its identifier and standard text, [SPDX licence list](https://spdx.org/licenses/) |

## Terminology

### Licence notice

The statement of Seedling's copyright, of the licence Seedling is distributed under, and of the absence of warranty.

### Package listing

The record a Seedling release carries of every third-party package in it, with each package's licence.

### Infrastructure software

Third-party software that is not in a release, and that the runtime runs in containers of its own to serve every app: the [proxy](runtime/proxy.md), the [resolver](runtime/resolver.md), the [NAT64 translator](runtime/nat64.md) and [Postgres clusters](runtime/postgres/clusters.md).

## Seedling's licence

Seedling is free software, distributed under the [GNU General Public License](https://www.gnu.org/licenses/gpl-3.0.html), version 3 or, at the recipient's option, any later version (`GPL-3.0-or-later`).
Its source is published at `https://github.com/beyondessential/seedling`.

The licence notice MUST name Beyond Essential Systems as the copyright holder, MUST say that Seedling may be redistributed and modified under that licence, and MUST say that it comes without warranty.

The [console](web/console.md#about) and the [CLI](interface/client.md#about) MUST each show the licence notice and the full text of the licence.

> [!NOTE]
> The licence asks a program with an interactive interface to show its copyright, the absence of warranty, and how to read the licence.

## Package contents

The package listing MUST hold every third-party package compiled into the daemon, the web interface or the CLI, on any platform the release is built for, and every third-party package delivered to a browser as part of the console.
Packages used only to build or test Seedling MAY be left out.
A package present at several versions MUST have an entry for each.

Each entry MUST hold these.

| part | meaning |
| --- | --- |
| name | the package's name, as its registry gives it |
| version | the version in the release |
| licence | the SPDX licence expression the package declares |
| address | where the package or its source is published |
| texts | every licence and notice text the package carries |

Each entry MUST also hold the standard text, from the SPDX licence list, of each licence its expression names that has one.
A release MUST NOT be built while a package in it has no known licence.
A release MUST NOT be built while a package in it names a licence that has no standard text and carries no licence text of its own.

> [!NOTE]
> A package offered under several licences often carries the text of only one of them.

The programs of a release and the console MUST all carry the same package listing.
They MUST be able to show it without network access beyond what they otherwise need.
Started with `--licences`, the daemon MUST print the licence notice, the address of Seedling's source, the [infrastructure software](#infrastructure-software-credits) and every entry of the package listing with its texts, and exit without starting.

A build that is not a release MAY carry no package listing.
Wherever such a build would show the listing, it MUST say that it carries none, and MUST NOT show an empty one.

## Infrastructure software credits

Every build MUST carry a list of the [infrastructure software](#infrastructure-software), in name order, which includes the third-party plugins built into the proxy.
Each entry MUST hold the software's name, its SPDX licence expression, and the address where its source is published.
Each entry MUST also hold the version the runtime of that build runs, except where the host decides the version, as it does through its [Postgres catalog](runtime/postgres/clusters.md#host-catalog).

> [!NOTE]
> A host pulls this software from where it is published, so it is credited apart from the packages a release holds.
