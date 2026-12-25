use serde_json::json;

use super::*;

fn frontend(installed: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let lockfile = json!({ "packages": {
        "": { "name": "console", "version": "0.1.0" },
        "node_modules/@a/b": { "version": "1.0.0", "license": "MIT" },
        "node_modules/c": { "version": "2.0.0", "license": "ISC" },
        "node_modules/c/node_modules/@a/b": { "version": "1.0.0", "license": "MIT" },
        "node_modules/tester": { "version": "3.0.0", "license": "MIT", "dev": true },
    } });
    fs::write(dir.path().join("package-lock.json"), lockfile.to_string()).unwrap();
    for (path, version) in installed {
        let path = dir.path().join("node_modules").join(path);
        fs::create_dir_all(&path).unwrap();
        fs::write(
            path.join("package.json"),
            json!({ "version": version }).to_string(),
        )
        .unwrap();
    }
    dir
}

// spec: LIC#package-contents
#[test]
fn what_the_console_ships_is_found_once_each() {
    let dir = frontend(&[
        ("@a/b", "1.0.0"),
        ("c", "2.0.0"),
        ("c/node_modules/@a/b", "1.0.0"),
    ]);
    let found = in_frontend(dir.path()).unwrap();
    let names: Vec<_> = found
        .iter()
        .map(|p| (p.name.as_str(), p.licence.as_deref()))
        .collect();
    assert_eq!(names, [("@a/b", Some("MIT")), ("c", Some("ISC"))]);
    assert_eq!(
        found[0].address,
        "https://www.npmjs.com/package/@a/b/v/1.0.0"
    );
}

#[test]
fn packages_not_installed_as_locked_are_refused() {
    let absent = frontend(&[("@a/b", "1.0.0")]);
    assert!(in_frontend(absent.path()).unwrap_err().contains("npm ci"));
    let stale = frontend(&[("@a/b", "0.9.0")]);
    assert!(in_frontend(stale.path()).unwrap_err().contains("0.9.0"));
}

// spec: LIC#package-contents
#[test]
fn an_optional_package_counts_only_where_npm_installed_it() {
    let dir = tempfile::tempdir().unwrap();
    let lockfile = json!({ "packages": {
        "": { "name": "console", "version": "0.1.0" },
        "node_modules/here": { "version": "4.0.0", "license": "MIT", "optional": true },
        "node_modules/elsewhere": { "version": "4.0.0", "license": "MIT", "optional": true },
    } });
    fs::write(dir.path().join("package-lock.json"), lockfile.to_string()).unwrap();
    let here = dir.path().join("node_modules/here");
    fs::create_dir_all(&here).unwrap();
    let installed = |version| {
        fs::write(
            here.join("package.json"),
            json!({ "version": version }).to_string(),
        )
        .unwrap()
    };

    installed("4.0.0");
    let found = in_frontend(dir.path()).unwrap();
    let names: Vec<_> = found.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["here"]);

    // One that is installed is held to the version the lockfile gives.
    installed("3.0.0");
    assert!(in_frontend(dir.path()).unwrap_err().contains("3.0.0"));
}
