# About page: plan

## Decisions

- All of Seedling is GPL-3.0-or-later. This card adds the licence file at the repository root and declares the licence on every crate; today only `crates/protocol` declares one.
- The CLI gets an equivalent command, with the same links, licence and dependency listing as the web page.
- The Debian package installs `/usr/share/doc/seedling/copyright`, generated from the same package listing. `etc/ci/build-deb.sh` installs only the README there today.

## Notes for the build

- The listing covers both the Rust crates (normal dependencies, not dev or build) and the frontend's production npm packages. That was 722 packages at v0.26.0.
- 25 of the 606 Rust crates ship no licence file in their published package (`age`, `governor` and the `bestool-*` crates among them), so the listing needs a fallback, such as the standard text for the declared licence.
- Distinct Rust licence texts come to about 1 MB before compression, so identical texts are worth storing once.
- The mockup's counts come from x86_64 Linux. Other targets may resolve to a slightly different set.
- The listing is the union over the released architectures, so it is not generated from the build machine's target alone.
- The page shows the web interface's own version, not the daemon's from `/server/status`: the two can run at different versions.
- The listing is generated once by `seedling-licences-gen` and embedded by the `seedling-licences` crate, rather than committed: a 1.3 MB file would change with every dependency update. An optimised build refuses to compile without a listing that matches the lockfiles.
- The Debian copyright file comes from `seedling --licences` of the daemon being packaged, so it cannot differ from it.
- The Rust standard library is not in the listing: it is not in the lockfile.

## Checklist

- [x] Licence file, and the licence declared on every crate
- [x] Generator, from `Cargo.lock` and `package-lock.json`
- [x] Listing embedded, with a build-time guard on optimised builds
- [x] `seedling-ctl about` commands and `seedling --licences`
- [x] `/about` method and the About page
- [x] Debian copyright file
- [x] Release and pull request workflows
- [x] Docs
