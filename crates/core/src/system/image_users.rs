//! Which IDs a container's process runs as, resolved through its image's own
//! user and group databases as the container runtime resolves them, so a
//! container that could not run in its user namespace is refused before it
//! starts.

use std::{
    collections::{BTreeMap, HashMap},
    fmt,
};

use parking_lot::Mutex;

use crate::{runtime::id_ranges::RANGE_SIZE, system::types::ImageUserFiles};

/// The highest user or group ID a container's user namespace maps.
pub(crate) const HIGHEST_MAPPED_ID: u32 = RANGE_SIZE - 1;

/// Which of a process's IDs is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdKind {
    User,
    Group,
    SupplementaryGroup,
}

impl fmt::Display for IdKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::User => "user",
            Self::Group => "group",
            Self::SupplementaryGroup => "supplementary group",
        })
    }
}

/// An ID a container's process would run as that its user namespace does not
/// map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnmappedId {
    pub kind: IdKind,
    pub id: u32,
}

/// The IDs a process runs as.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProcessIds {
    uid: u32,
    gid: u32,
    supplementary: Vec<u32>,
}

/// The IDs a container whose user is `user` (`user[:group]`, by name or
/// number, empty for root) runs as in an image carrying `files`. `None` where
/// a name is not in the image's databases, which the container runtime
/// reports itself when it starts the container.
fn resolve(user: &str, files: &ImageUserFiles) -> Option<ProcessIds> {
    let passwd = files.passwd.as_deref().map(entries).unwrap_or_default();
    let groups = files.group.as_deref().map(entries).unwrap_or_default();
    let (user, group) = match user.split_once(':') {
        Some((user, group)) => (user, Some(group)),
        None => (user, None),
    };

    let numeric = if user.is_empty() {
        Some(0)
    } else {
        user.parse::<u32>().ok()
    };
    let (uid, name, default_gid) = match numeric {
        Some(uid) => {
            let entry = passwd
                .iter()
                .find(|e| e.get(2).and_then(|id| id.parse().ok()) == Some(uid));
            (uid, entry.map(|e| e[0]), entry.and_then(|e| e.get(3)))
        }
        None => {
            let entry = passwd.iter().find(|e| e[0] == user)?;
            (entry.get(2)?.parse().ok()?, Some(user), entry.get(3))
        }
    };

    let gid = match group {
        Some(group) => match group.parse::<u32>() {
            Ok(gid) => gid,
            Err(_) => groups
                .iter()
                .find(|e| e[0] == group)?
                .get(2)?
                .parse()
                .ok()?,
        },
        None => default_gid.and_then(|gid| gid.parse().ok()).unwrap_or(0),
    };

    // Supplementary groups come from the group database only when the group
    // is not given, as the container runtime takes them.
    let supplementary = match (group, name) {
        (None, Some(name)) => groups
            .iter()
            .filter(|e| e.get(3).is_some_and(|m| m.split(',').any(|m| m == name)))
            .filter_map(|e| e.get(2)?.parse().ok())
            .collect(),
        _ => Vec::new(),
    };

    Some(ProcessIds {
        uid,
        gid,
        supplementary,
    })
}

/// The colon-separated fields of each entry of a user or group database.
fn entries(content: &[u8]) -> Vec<Vec<&str>> {
    std::str::from_utf8(content)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.split(':').collect())
        .collect()
}

/// The first ID of `ids` its container's user namespace does not map.
fn first_unmapped(ids: &ProcessIds) -> Option<UnmappedId> {
    std::iter::once((IdKind::User, ids.uid))
        .chain(std::iter::once((IdKind::Group, ids.gid)))
        .chain(
            ids.supplementary
                .iter()
                .map(|&gid| (IdKind::SupplementaryGroup, gid)),
        )
        .find(|&(_, id)| id > HIGHEST_MAPPED_ID)
        .map(|(kind, id)| UnmappedId { kind, id })
}

/// The ID a container whose spec names `user` would run as but its user
/// namespace does not map, given its image's `files`.
// spec: ACTU#user-namespaces
pub fn unmapped_id(user: Option<&str>, files: &ImageUserFiles) -> Option<UnmappedId> {
    let user = user
        .filter(|user| !user.is_empty())
        .or(files.configured_user.as_deref())
        .unwrap_or("");
    first_unmapped(&resolve(user, files)?)
}

/// An image ID and the user a container names, if any.
type ImageUser = (String, Option<String>);

/// How many resolutions [`ImageUsers`] keeps. Every pulled image is a new
/// image ID, so without a bound the cache would grow for as long as the
/// daemon runs.
const CACHED_RESOLUTIONS: usize = 1024;

/// What each image, by image ID, resolves each container user to, so an
/// image's databases are read once rather than at every start.
#[derive(Default)]
pub struct ImageUsers {
    resolved: Mutex<Resolutions>,
}

/// The resolutions kept, each with when it was last used, counted in uses, and
/// the resolutions by when they were last used, oldest first.
#[derive(Default)]
struct Resolutions {
    by_user: HashMap<ImageUser, (Option<UnmappedId>, u64)>,
    by_use: BTreeMap<u64, ImageUser>,
    uses: u64,
}

impl Resolutions {
    /// Note the resolution last used at `used` as used now, returning now.
    fn touch(&mut self, used: u64) -> u64 {
        let now = self.uses;
        self.uses += 1;
        if let Some(key) = self.by_use.remove(&used) {
            self.by_use.insert(now, key);
        }
        now
    }
}

impl ImageUsers {
    /// What `image_id` resolves `user` to, if kept. Each use is noted, so the
    /// resolution given up when the cache is full is the one least recently
    /// used.
    pub(crate) fn get(&self, image_id: &str, user: Option<&str>) -> Option<Option<UnmappedId>> {
        let key = (image_id.to_owned(), user.map(str::to_owned));
        let mut resolved = self.resolved.lock();
        let (unmapped, used) = *resolved.by_user.get(&key)?;
        let now = resolved.touch(used);
        if let Some(entry) = resolved.by_user.get_mut(&key) {
            entry.1 = now;
        }
        Some(unmapped)
    }

    /// Keep what `image_id` resolves `user` to. A full cache gives up its
    /// least recently used resolution, read again from the image if it is
    /// needed again, so a full cache costs one image read per new resolution
    /// at most.
    pub(crate) fn insert(&self, image_id: &str, user: Option<&str>, unmapped: Option<UnmappedId>) {
        let key = (image_id.to_owned(), user.map(str::to_owned));
        let mut resolved = self.resolved.lock();
        if let Some(&(_, used)) = resolved.by_user.get(&key) {
            let now = resolved.touch(used);
            resolved.by_user.insert(key, (unmapped, now));
            return;
        }
        let now = resolved.uses;
        resolved.uses += 1;
        resolved.by_use.insert(now, key.clone());
        resolved.by_user.insert(key, (unmapped, now));
        while resolved.by_user.len() > CACHED_RESOLUTIONS {
            let Some((_, oldest)) = resolved.by_use.pop_first() else {
                break;
            };
            resolved.by_user.remove(&oldest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWD: &str = "\
root:x:0:0:root:/root:/bin/sh
# a comment
nobody:x:65534:65534::/:/sbin/nologin
edge:x:65535:65535::/:/bin/sh
app:x:70000:1000::/app:/bin/sh
lowapp:x:1000:70002::/app:/bin/sh
";
    const GROUP: &str = "\
root:x:0:
staff:x:1000:app,lowapp
wide:x:70001:lowapp
big:x:70002:
";

    fn files(user: Option<&str>) -> ImageUserFiles {
        ImageUserFiles {
            configured_user: user.map(str::to_owned),
            passwd: Some(PASSWD.into()),
            group: Some(GROUP.into()),
        }
    }

    fn unmapped(kind: IdKind, id: u32) -> Option<UnmappedId> {
        Some(UnmappedId { kind, id })
    }

    // spec: ACTU#user-namespaces
    #[test]
    fn a_named_user_resolving_above_the_mapped_ids_is_named() {
        assert_eq!(
            unmapped_id(Some("app"), &files(None)),
            unmapped(IdKind::User, 70000)
        );
    }

    // spec: ACTU#user-namespaces
    #[test]
    fn the_images_configured_user_applies_where_the_spec_names_none() {
        assert_eq!(
            unmapped_id(None, &files(Some("app"))),
            unmapped(IdKind::User, 70000)
        );
        assert_eq!(unmapped_id(Some(""), &files(Some("nobody"))), None);
        assert_eq!(unmapped_id(Some("nobody"), &files(Some("app"))), None);
        assert_eq!(
            unmapped_id(None, &files(Some("70000"))),
            unmapped(IdKind::User, 70000)
        );
    }

    // spec: ACTU#user-namespaces
    #[test]
    fn the_last_mapped_id_is_mapped_and_the_next_is_not() {
        assert_eq!(unmapped_id(Some("edge"), &files(None)), None);
        assert_eq!(unmapped_id(Some("65535:65535"), &files(None)), None);
        assert_eq!(
            unmapped_id(Some("65536"), &files(None)),
            unmapped(IdKind::User, 65536)
        );
        assert_eq!(
            unmapped_id(Some("0:65536"), &files(None)),
            unmapped(IdKind::Group, 65536)
        );
    }

    // spec: ACTU#user-namespaces
    #[test]
    fn a_users_primary_group_comes_from_its_entry_unless_a_group_is_given() {
        assert_eq!(
            unmapped_id(Some("lowapp"), &files(None)),
            unmapped(IdKind::Group, 70002)
        );
        assert_eq!(unmapped_id(Some("lowapp:staff"), &files(None)), None);
        assert_eq!(
            unmapped_id(Some("nobody:big"), &files(None)),
            unmapped(IdKind::Group, 70002)
        );
        assert_eq!(
            unmapped_id(Some("1000"), &files(None)),
            unmapped(IdKind::Group, 70002),
            "a numeric user in the database takes its entry's group"
        );
        assert_eq!(
            unmapped_id(Some("4242"), &files(None)),
            None,
            "a numeric user not in it runs as group 0"
        );
    }

    // spec: ACTU#user-namespaces
    #[test]
    fn supplementary_groups_count_only_where_no_group_is_given() {
        let only_supplementary = ImageUserFiles {
            configured_user: None,
            passwd: Some("lowapp:x:1000:1000::/:/bin/sh\n".into()),
            group: Some(GROUP.into()),
        };
        assert_eq!(
            unmapped_id(Some("lowapp"), &only_supplementary),
            unmapped(IdKind::SupplementaryGroup, 70001)
        );
        assert_eq!(unmapped_id(Some("lowapp:1000"), &only_supplementary), None);
    }

    #[test]
    fn the_cache_of_resolutions_is_bounded() {
        let cache = ImageUsers::default();
        for n in 0..CACHED_RESOLUTIONS {
            cache.insert(&format!("sha256:{n}"), None, None);
        }
        assert_eq!(cache.get("sha256:0", None), Some(None));
        cache.insert(&format!("sha256:{CACHED_RESOLUTIONS}"), None, None);
        assert_eq!(cache.resolved.lock().by_user.len(), CACHED_RESOLUTIONS);
        assert_eq!(
            cache.get(&format!("sha256:{CACHED_RESOLUTIONS}"), None),
            Some(None),
            "the latest resolution is kept"
        );
        assert_eq!(
            cache.get("sha256:1", None),
            None,
            "the least recently used is given up"
        );
        assert_eq!(
            cache.get("sha256:0", None),
            Some(None),
            "a resolution used since it was kept stays"
        );
    }

    // spec: ACTU#user-namespaces
    #[test]
    fn a_name_the_image_does_not_have_is_left_to_the_container_runtime() {
        assert_eq!(unmapped_id(Some("ghost"), &files(None)), None);
        assert_eq!(unmapped_id(Some("app:ghost"), &files(None)), None);
        let bare = ImageUserFiles::default();
        assert_eq!(unmapped_id(Some("app"), &bare), None);
        assert_eq!(unmapped_id(None, &bare), None);
        assert_eq!(
            unmapped_id(Some("70000"), &bare),
            unmapped(IdKind::User, 70000),
            "a number needs no database"
        );
    }
}
