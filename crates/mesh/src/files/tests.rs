use secrecy::SecretSlice;
use seedling_core::runtime::secrets::key_file::{KeyStore, KeyStoreError, KeyStoreProbe};

use super::*;

/// A key store that seals by naming itself, or none.
#[derive(Clone, Copy)]
struct Fake(Option<u8>);

impl KeyStore for Fake {
    fn seal(&self, key: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
        Ok([&[self.0.unwrap()], key].concat())
    }

    fn unseal(&self, sealed: &[u8]) -> Result<SecretSlice<u8>, KeyStoreError> {
        match sealed.split_first() {
            Some((tag, key)) if Some(*tag) == self.0 => Ok(key.to_vec().into()),
            _ => Err("sealed by another store".into()),
        }
    }
}

impl KeyStoreProvider for Fake {
    fn opt_out(&self) -> &'static str {
        "--without-fake"
    }

    fn probe(&self) -> KeyStoreProbe {
        match self.0 {
            Some(_) => KeyStoreProbe::Present(Box::new(*self)),
            None => KeyStoreProbe::Absent,
        }
    }
}

fn directory(at: &Path, store: Option<u8>) -> Directory {
    Directory::new(at.join("mesh"), Box::new(Fake(store))).unwrap()
}

fn names(directory: &Directory) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(&directory.path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.starts_with("mesh.db-"))
        .collect();
    names.sort_by_key(|name| (name.starts_with("mesh"), name.clone()));
    names
}

fn node(found: Found) -> Kept {
    match found {
        Found::Node(kept) => *kept,
        Found::Nothing => panic!("found nothing"),
        Found::Unreadable(fault) => panic!("{fault:?}"),
    }
}

fn fault(found: Found) -> Fault {
    match found {
        Found::Unreadable(fault) => fault,
        Found::Nothing => panic!("found nothing"),
        Found::Node(_) => panic!("found a node"),
    }
}

// spec: MPRC#mesh-directory-contents
#[test]
fn a_node_is_kept_in_files_closed_to_others() {
    use std::os::unix::fs::PermissionsExt;
    let at = tempfile::tempdir().unwrap();
    let directory = directory(at.path(), None);
    assert!(matches!(directory.open(None), Found::Nothing));
    let begun = directory.begin(true).unwrap();
    let id = begun.keys[0].node_id();
    drop(begun);
    assert_eq!(
        names(&directory),
        [format!("{id}.key"), "mesh.db".into(), "mesh.db.key".into()]
    );
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&directory.path), 0o700);
    for name in names(&directory) {
        assert_eq!(mode(&directory.path.join(&name)), 0o600, "{name}");
    }
    assert_eq!(node(directory.open(None)).keys[0].node_id(), id);

    // One that others can read is closed to them.
    fs::set_permissions(&directory.path, fs::Permissions::from_mode(0o755)).unwrap();
    Directory::new(directory.path.clone(), Box::new(Fake(None))).unwrap();
    assert_eq!(mode(&directory.path), 0o700);
}

// spec: MIDN#identity-keys
// spec: SEC#changing-form
#[test]
fn keys_change_form_when_told_to() {
    let at = tempfile::tempdir().unwrap();
    let directory = directory(at.path(), Some(1));
    let id = directory.begin(true).unwrap().keys[0].node_id();
    let sealed = [
        format!("{id}.key.sealed"),
        "mesh.db".into(),
        "mesh.db.key.sealed".into(),
    ];
    let plain = [format!("{id}.key"), "mesh.db".into(), "mesh.db.key".into()];
    assert_eq!(names(&directory), sealed);
    directory.change_form(&[id], false).unwrap();
    assert_eq!(names(&directory), plain);
    directory.change_form(&[id], true).unwrap();
    assert_eq!(names(&directory), sealed);
    assert_eq!(node(directory.open(Some(false))).keys[0].node_id(), id);
    assert_eq!(names(&directory), plain);
}

// spec: MPRC#unreadable-state
#[test]
fn what_is_missing_or_unreadable_is_named_and_left_alone() {
    let at = tempfile::tempdir().unwrap();
    let found = directory(at.path(), Some(1));
    let id = found.begin(true).unwrap().keys[0].node_id();
    let before = names(&found);

    // The same files on another machine.
    let moved = directory(at.path(), Some(2));
    let wrong = fault(moved.open(None));
    assert_eq!(wrong.file, "mesh.db.key.sealed");
    assert_eq!(names(&found), before);

    let hide = |name: &str| {
        let path = found.path.join(name);
        fs::rename(&path, at.path().join(name)).unwrap();
        let found = fault(found.open(None));
        fs::rename(at.path().join(name), &path).unwrap();
        (found.file, found.problem)
    };
    let missing = |file: &str| (file.to_owned(), "it is missing".to_owned());
    assert_eq!(hide("mesh.db"), missing("mesh.db"));
    assert_eq!(hide("mesh.db.key.sealed"), missing("mesh.db.key"));
    assert_eq!(
        hide(&format!("{id}.key.sealed")),
        missing(&format!("{id}.key"))
    );
    assert_eq!(node(found.open(None)).keys[0].node_id(), id);

    fs::write(
        found.path.join("mesh.db"),
        "nonsense, and quite a lot of it",
    )
    .unwrap();
    assert_eq!(fault(found.open(None)).file, "mesh.db");
}

// spec: MPRC#unreadable-state
#[test]
fn a_node_that_cannot_be_read_is_discarded_for_another() {
    let at = tempfile::tempdir().unwrap();
    let id = directory(at.path(), Some(1)).begin(true).unwrap().keys[0].node_id();
    let moved = directory(at.path(), Some(2));
    let begun = moved.begin_again(true, &Asker::NOBODY).unwrap();
    let next = begun.keys[0].node_id();
    assert_ne!(next, id);
    assert_eq!(begun.store.store.reports(9).unwrap().len(), 1);
    drop(begun);
    assert_eq!(names(&moved).len(), 3);
    assert_eq!(node(moved.open(None)).keys[0].node_id(), next);
}

// spec: MPRC#unreadable-state
#[test]
fn a_beginning_cut_short_is_begun_again() {
    let at = tempfile::tempdir().unwrap();
    let directory = directory(at.path(), None);
    let store = Store::open(&directory.state()).unwrap();
    directory.new_identity(&store, true).unwrap();
    drop(store);
    assert_eq!(names(&directory).len(), 2);
    assert!(matches!(directory.open(None), Found::Nothing));
    assert_eq!(names(&directory), ["mesh.db"]);
    directory.begin(true).unwrap();
    node(directory.open(None));
}

// spec: MJN#leaving
#[test]
fn the_key_of_an_identity_no_longer_used_is_discarded() {
    let at = tempfile::tempdir().unwrap();
    let directory = directory(at.path(), None);
    let kept = directory.begin(true).unwrap();
    let old = kept.keys[0].node_id();
    let next = directory.new_identity(&kept.store.store, true).unwrap();
    begin(&kept.store, next.node_id()).unwrap();
    assert_eq!(names(&directory).len(), 4, "both keys, until it's swept");
    // As though the process had stopped there.
    drop(kept);
    let kept = node(directory.open(None));
    assert_eq!(kept.keys.len(), 1);
    assert_eq!(kept.keys[0].node_id(), next.node_id());
    assert!(!names(&directory).contains(&format!("{old}.key")));

    // One that was never put to use goes the same way.
    directory.new_identity(&kept.store.store, true).unwrap();
    directory.sweep(&kept.store);
    assert_eq!(names(&directory).len(), 3);
}
