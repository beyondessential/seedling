use super::*;

const PG18: &str = "ghcr.io/cloudnative-pg/postgresql:18.7-202612070809-minimal-trixie";
const PG19: &str = "ghcr.io/cloudnative-pg/postgresql:19.0-202612070809-minimal-trixie";

fn base(major: u32, image: &str) -> Entry {
    Entry {
        key: Key::base(major),
        image: image.to_owned(),
        library_dirs: Vec::new(),
        env: BTreeMap::new(),
    }
}

fn extension(major: u32, name: &str, image: &str) -> Entry {
    Entry {
        key: Key::extension(major, name),
        image: image.to_owned(),
        library_dirs: vec!["system".to_owned()],
        env: BTreeMap::from([("X".to_owned(), "${image_root}/x".to_owned())]),
    }
}

// spec: PGCL#fetching-the-catalog
#[test]
fn before_any_fetch_the_catalog_holds_only_the_operators_entries() {
    let db = Db::open_in_memory().unwrap();
    let empty = read(&db).unwrap();
    assert!(empty.fetched_at.is_none() && empty.entries.is_empty());
    assert_eq!(empty.latest_major(), None);

    put_operator(&db, &base(18, PG18)).unwrap();
    let catalog = read(&db).unwrap();
    assert_eq!(catalog.latest_major(), Some(18));
    assert_eq!(
        catalog.entries[0].source,
        Source::Operator { replaces: None }
    );
}

// spec: PGCL#fetching-the-catalog
// spec: PGM#host-catalog
#[test]
fn an_operators_entry_lies_over_the_fetched_one_until_removed() {
    let db = Db::open_in_memory().unwrap();
    replace_fetched(&db, &[base(18, PG18)], "2026-12-14T00:00:00Z").unwrap();
    let mine = "registry.example.com/postgres:18.8";
    put_operator(&db, &base(18, mine)).unwrap();

    let catalog = read(&db).unwrap();
    assert_eq!(catalog.entries.len(), 1);
    assert_eq!(catalog.base_image(18).unwrap().image, mine);
    assert_eq!(
        catalog.entries[0].source,
        Source::Operator {
            replaces: Some(PG18.to_owned())
        }
    );

    assert!(remove_operator(&db, &Key::base(18)).unwrap());
    assert!(!remove_operator(&db, &Key::base(18)).unwrap());
    let catalog = read(&db).unwrap();
    assert_eq!(catalog.base_image(18).unwrap().image, PG18);
    assert_eq!(catalog.entries[0].source, Source::Fetched);
}

// spec: PGM#host-catalog
#[test]
fn an_entry_whose_fetched_one_is_dropped_replaces_nothing() {
    let db = Db::open_in_memory().unwrap();
    replace_fetched(&db, &[base(18, PG18)], "2026-12-14T00:00:00Z").unwrap();
    put_operator(&db, &base(18, "registry.example.com/postgres:18.8")).unwrap();
    replace_fetched(&db, &[base(19, PG19)], "2026-12-15T00:00:00Z").unwrap();
    let catalog = read(&db).unwrap();
    let mine = catalog
        .entries
        .iter()
        .find(|e| e.entry.key == Key::base(18))
        .unwrap();
    assert_eq!(mine.source, Source::Operator { replaces: None });
    assert_eq!(catalog.fetched_at.as_deref(), Some("2026-12-15T00:00:00Z"));
    assert_eq!(catalog.latest_major(), Some(19));
}

// spec: PGM#host-catalog
#[test]
fn entries_are_ordered_by_major_then_kind_then_name() {
    let db = Db::open_in_memory().unwrap();
    replace_fetched(
        &db,
        &[
            extension(19, "pgvector", "ghcr.io/a/pgvector:1"),
            base(19, PG19),
            extension(18, "postgis", "ghcr.io/a/postgis:1"),
            extension(18, "pgaudit", "ghcr.io/a/pgaudit:1"),
            base(18, PG18),
        ],
        "2026-12-14T00:00:00Z",
    )
    .unwrap();
    let keys: Vec<_> = read(&db)
        .unwrap()
        .entries
        .into_iter()
        .map(|e| e.entry.key)
        .collect();
    assert_eq!(
        keys,
        [
            Key::base(18),
            Key::extension(18, "pgaudit"),
            Key::extension(18, "postgis"),
            Key::base(19),
            Key::extension(19, "pgvector"),
        ]
    );
}

// spec: PGCL#extensions
#[test]
fn an_extension_entry_keeps_its_library_directories_and_environment() {
    let db = Db::open_in_memory().unwrap();
    let ext = extension(18, "postgis", "ghcr.io/a/postgis:1");
    replace_fetched(&db, std::slice::from_ref(&ext), "2026-12-14T00:00:00Z").unwrap();
    assert_eq!(fetched(&db, &ext.key).unwrap().unwrap(), ext);
    assert_eq!(read(&db).unwrap().entries[0].entry, ext);
}

// spec: PGM#host-catalog
#[test]
fn entries_breaking_the_rules_are_refused() {
    let mut with_dirs = base(18, PG18);
    with_dirs.library_dirs.push("lib".to_owned());
    let mut dotdot = extension(18, "postgis", "ghcr.io/a/postgis:1");
    dotdot.library_dirs = vec!["lib/../../etc".to_owned()];
    let mut bad_var = extension(18, "postgis", "ghcr.io/a/postgis:1");
    bad_var.env = BTreeMap::from([("A-B".to_owned(), "x".to_owned())]);
    for bad in [
        with_dirs,
        dotdot,
        bad_var,
        extension(18, "PostGIS", "ghcr.io/a/postgis:1"),
        base(18, "postgres:18"),
    ] {
        assert!(bad.check().is_err(), "{bad:?}");
    }
    assert!(
        extension(18, "postgis", "ghcr.io/a/postgis:1")
            .check()
            .is_ok()
    );
}

// spec: PGCL#images
#[test]
fn tags_give_versions_where_they_begin_with_one() {
    assert_eq!(tagged_version(PG18), Some((18, 7)));
    assert_eq!(
        tagged_version("docker.io/library/postgres:18.1"),
        Some((18, 1))
    );
    assert_eq!(
        tagged_version("registry.example.com:5000/pg/postgres:18.10-trixie@sha256:abcd"),
        Some((18, 10))
    );
    for none in [
        "docker.io/library/postgres:18",
        "docker.io/library/postgres:latest",
        "docker.io/library/postgres:19beta1",
        "docker.io/library/postgres@sha256:0123456789abcdef0123456789abcdef",
        "registry.example.com:5000/postgres",
    ] {
        assert_eq!(tagged_version(none), None, "{none}");
    }
}

// spec: PGCL#images
#[test]
fn a_cluster_is_behind_only_where_both_versions_are_known() {
    let db = Db::open_in_memory().unwrap();
    replace_fetched(&db, &[base(18, PG18)], "2026-12-14T00:00:00Z").unwrap();
    let catalog = read(&db).unwrap();
    assert_eq!(
        behind(&catalog, 18, Some("18.5")),
        Behind::By("18.7".to_owned())
    );
    assert_eq!(behind(&catalog, 18, Some("18.7")), Behind::UpToDate);
    assert_eq!(behind(&catalog, 18, Some("18.9")), Behind::UpToDate);
    assert_eq!(behind(&catalog, 18, None), Behind::Unknown);
    assert_eq!(behind(&catalog, 18, Some("eighteen")), Behind::Unknown);
    assert_eq!(behind(&catalog, 19, Some("19.0")), Behind::Unknown);

    put_operator(&db, &base(18, "docker.io/library/postgres:latest")).unwrap();
    assert_eq!(
        behind(&read(&db).unwrap(), 18, Some("18.5")),
        Behind::Unknown
    );
    put_operator(&db, &base(18, "docker.io/library/postgres:19.1")).unwrap();
    assert_eq!(
        behind(&read(&db).unwrap(), 18, Some("18.5")),
        Behind::Unknown
    );
}
