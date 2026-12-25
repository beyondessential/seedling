//! Embeds the package listing `seedling-licences-gen` wrote, where it wrote
//! one for the dependencies being built.

use std::{env, fs, path::Path};

#[path = "src/lockfiles.rs"]
mod lockfiles;

fn main() {
    let crate_dir = env::var("CARGO_MANIFEST_DIR").unwrap();
    let crate_dir = Path::new(&crate_dir);
    let root = crate_dir.join("../..");
    let generated = crate_dir.join("generated");

    // Cargo takes a path that does not exist as changed on every build, so
    // the directory is watched rather than the files that may not be in it.
    fs::create_dir_all(&generated).unwrap();
    println!("cargo:rerun-if-changed=generated");
    for lockfile in lockfiles::PATHS {
        println!("cargo:rerun-if-changed=../../{lockfile}");
    }

    let current = lockfiles::read(&root).unwrap();
    // A listing of other dependencies than these is no listing of this build.
    let matches = fs::read_to_string(generated.join("lockfiles")).is_ok_and(|of| of == current);

    // spec: LIC#package-contents
    assert!(
        matches || env::var("PROFILE").as_deref() != Ok("release"),
        "an optimised build must carry the package listing, and there is none for these lockfiles; run `just licences`"
    );

    let listing = if matches {
        fs::read_to_string(generated.join("listing.json")).unwrap()
    } else {
        "null".to_owned()
    };
    let out = env::var("OUT_DIR").unwrap();
    fs::write(Path::new(&out).join("listing.json"), listing).unwrap();
}
