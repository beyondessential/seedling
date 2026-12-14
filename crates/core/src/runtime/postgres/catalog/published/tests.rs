use super::*;
use crate::runtime::postgres::catalog::Kind;

const PUBLISHED: &str = include_str!("catalog-minimal-trixie.yaml");

fn minimal(images: &str) -> String {
    format!(
        "apiVersion: postgresql.cnpg.io/v1\nkind: ClusterImageCatalog\nspec:\n  images:\n{images}"
    )
}

const BASE: &str = "ghcr.io/cloudnative-pg/postgresql:18.7-minimal-trixie";
const EXT: &str = "ghcr.io/cloudnative-pg/pgvector:1.0.0-18-trixie";

// spec: PGCL#fetching-the-catalog
#[test]
fn the_published_catalog_parses() {
    let entries = parse(PUBLISHED).unwrap();
    let bases: Vec<_> = entries
        .iter()
        .filter(|e| e.key.kind == Kind::Base)
        .map(|e| e.key.major)
        .collect();
    assert_eq!(bases, [15, 16, 17, 18, 19]);
    let pgvector = entries
        .iter()
        .find(|e| e.key == Key::extension(18, "pgvector"))
        .unwrap();
    assert!(
        pgvector
            .image
            .starts_with("ghcr.io/cloudnative-pg/pgvector:")
    );
    assert!(pgvector.library_dirs.is_empty() && pgvector.env.is_empty());
}

// spec: PGCL#extensions
#[test]
fn an_extension_keeps_its_library_directories_and_environment() {
    let entries = parse(PUBLISHED).unwrap();
    let postgis = entries
        .iter()
        .find(|e| e.key == Key::extension(18, "postgis"))
        .unwrap();
    assert_eq!(postgis.library_dirs, ["system"]);
    assert_eq!(postgis.env["GDAL_DATA"], "${image_root}/share/gdal");
    assert_eq!(postgis.env["PROJ_DATA"], "${image_root}/share/proj");
}

// spec: PGCL#fetching-the-catalog
#[test]
fn a_document_that_is_not_a_catalog_is_refused() {
    let cases = [
        ("not yaml", "kind: [".to_owned()),
        (
            "other kind",
            "kind: ImageCatalog\nspec:\n  images:\n    - major: 18\n      image: x\n".to_owned(),
        ),
        (
            "no images",
            minimal("    []\n").replace("images:\n    []", "images: []"),
        ),
        (
            "major twice",
            minimal(&format!(
                "    - major: 18\n      image: {BASE}\n    - major: 18\n      image: {BASE}\n"
            )),
        ),
        (
            "bad major",
            minimal(&format!("    - major: eighteen\n      image: {BASE}\n")),
        ),
        (
            "bad reference",
            minimal("    - major: 18\n      image: postgres\n"),
        ),
        (
            "bad extension name",
            minimal(&format!(
                "    - major: 18\n      image: {BASE}\n      extensions:\n        - name: PGVector\n          image:\n            reference: {EXT}\n"
            )),
        ),
        (
            "absolute library directory",
            minimal(&format!(
                "    - major: 18\n      image: {BASE}\n      extensions:\n        - name: pgvector\n          image:\n            reference: {EXT}\n          ld_library_path:\n            - /usr/lib\n"
            )),
        ),
        (
            "bad variable name",
            minimal(&format!(
                "    - major: 18\n      image: {BASE}\n      extensions:\n        - name: pgvector\n          image:\n            reference: {EXT}\n          env:\n            - name: 1X\n              value: y\n"
            )),
        ),
    ];
    for (case, doc) in cases {
        assert!(parse(&doc).is_err(), "{case} was taken");
    }
}
