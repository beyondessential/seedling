# About page: test cases

## Package listing (verifies spec: LIC)

- [x] Only what is compiled into a program is listed, reached through Seedling's own crates, without test or build dependencies
- [x] The console's npm packages are listed once each, without dev dependencies
- [x] npm packages not installed as locked stop the generation
- [x] Packages are in name order, with an entry for each version
- [x] Every licence and notice file is carried, and files that only sound like one are not
- [x] A package with no licence text, or with only a notice, gets the standard text of each licence it declares
- [x] A package whose licence is absent or not SPDX stops the generation, and every such package is named
- [x] An address is always one a browser can follow, never another scheme
- [x] A build without a listing says so in the CLI, the console and the daemon's output, and never shows an empty one
- [x] The infrastructure software is credited at the versions the runtime pins, with every plugin built into the proxy

## Console (verifies spec: UI, WEB)

- [x] The About page opens from the navbar
- [x] It shows the version, the links and the notice, and opens the full licence
- [x] A package opens to its address and licence texts
- [x] Filtering by name or licence shows how many match, including none
- [x] The infrastructure software is listed with its links, and says where a version varies
- [x] A failed read is shown as an error
- [x] The web interface answers `/about` with every member

## CLI (verifies spec: CLI)

- [x] `about` and `about licence` need no server and make no client key
- [x] `about infrastructure` prints one per line, in a build with no listing too
- [x] `about packages` prints one package per line
- [x] `about package <name>` prints every version's entry
- [x] An unknown package is an error naming it, with a non-zero exit
