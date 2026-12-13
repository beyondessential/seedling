use std::path::{Component, PathBuf};

use bytes::Bytes;
use rhai::{CustomType, Dynamic, EvalAltResult, Map, TypeBuilder};
use serde::{Deserialize, Serialize};

use crate::runtime::barrier::runtime::is_in_action_closure;

use super::{
    Freezable, Holder,
    export::ExportOptions,
    file::{Directory, File},
    resource::{Resource, ResourceKind, ResourceName},
    take::take_int_in_range,
};

// spec: VOL#write-paths
pub(crate) fn validate_volume_write_path(path: &str) -> Result<(), Box<EvalAltResult>> {
    if volume_path_depth(path)? == 0 {
        return Err("volume write path must not resolve to '/'".into());
    }
    Ok(())
}

/// Validate the target of `write_dir`: as for a single write, except that
/// the volume root itself is a valid place to write a directory into.
// spec: VOL#declared-file-writes
pub(crate) fn validate_volume_dir_path(path: &str) -> Result<(), Box<EvalAltResult>> {
    volume_path_depth(path).map(|_| ())
}

/// How deep inside the volume `path` resolves, or why it is not a valid
/// volume path at all.
fn volume_path_depth(path: &str) -> Result<usize, Box<EvalAltResult>> {
    if path.contains('\0') {
        return Err("volume write path must not contain null bytes".into());
    }
    if !path.starts_with('/') {
        return Err(format!("volume write path must be absolute, got '{path}'").into());
    }

    // The rule is that the path must not *escape* the root once `.` and `..`
    // are resolved, not that it may not mention `..` at all. Rejecting the
    // component outright also refused paths that resolve safely inside the
    // volume, like `/etc/../etc/conf`.
    //
    // Resolved textually, without touching the filesystem: this runs at
    // definition time, where the volume does not exist yet and a symlink
    // inside it could not be followed anyway.
    let mut depth: usize = 0;
    for component in PathBuf::from(path).components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::ParentDir => {
                depth = depth.checked_sub(1).ok_or_else(|| -> Box<EvalAltResult> {
                    format!("volume write path must not escape the volume root: '{path}'").into()
                })?;
            }
            // `/` and `.` contribute nothing. A Windows prefix cannot appear
            // in a path that already had to start with `/`.
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }

    Ok(depth)
}

/// Join a directory's path inside a volume with a bundle-relative file path.
fn join_volume_path(dir: &str, rel: &str) -> String {
    let dir = dir.trim_end_matches('/');
    format!("{dir}/{rel}")
}

/// The user and group that own a volume's root, the files its declared
/// writes and `rt.write` create, and the directories created on the way to
/// them, as a container mounting the volume sees them.
// spec: VOL#ownership
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct VolumeOwner {
    pub uid: u32,
    pub gid: u32,
}

/// The files to write into a volume, in declaration order, with the owner
/// they are written as.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeclaredWrites {
    pub owner: VolumeOwner,
    pub files: Vec<(String, Bytes)>,
}

#[derive(Debug, Default, Clone)]
pub struct VolumeDef {
    pub read_only: bool,
    pub tmpfs: bool,
    pub owner: VolumeOwner,
    /// Declared file writes, in declaration order, as the bytes to write.
    pub writes: Vec<(String, Bytes)>,
    pub exported: Option<ExportOptions>,
    // spec: BSL#descriptions
    pub description: Option<String>,
    // spec: APP#resource-canopy-types
    pub canopy_type: Option<String>,
}

impl VolumeDef {
    /// The declared file writes with the owner they are written as.
    pub fn declared(&self) -> DeclaredWrites {
        DeclaredWrites {
            owner: self.owner,
            files: self.writes.clone(),
        }
    }
}

/// The highest user or group ID a volume's owner can name, the last ID a
/// container's user namespace maps.
const MAX_OWNER_ID: i64 = 65535;

// spec: VOL#ownership
fn volume_owner(uid: i64, gid: i64) -> Result<VolumeOwner, Box<EvalAltResult>> {
    Ok(VolumeOwner {
        uid: take_int_in_range("uid", uid, 0..=MAX_OWNER_ID)?,
        gid: take_int_in_range("gid", gid, 0..=MAX_OWNER_ID)?,
    })
}

// spec: VOL#declaration
#[derive(Debug, Clone)]
pub struct Volume {
    pub name: Option<ResourceName>,
    /// Stable identifier for anonymous dynamic volumes.
    /// Set at creation time inside an action closure from the operation context.
    /// Used to derive the podman volume name.
    pub anon_id: Option<String>,
    pub def: Holder<VolumeDef>,
    pub frozen: bool,
}

impl super::app::StaticResource for Volume {
    const KIND: ResourceKind = ResourceKind::Volume;

    fn from_resource(resource: &Resource) -> Option<&Self> {
        match resource {
            Resource::Volume(r) => Some(r),
            _ => None,
        }
    }

    fn freeze(&mut self) {
        self.frozen = true;
    }
}

impl Volume {
    pub fn new(name: Option<ResourceName>) -> Self {
        Self {
            name,
            anon_id: None,
            def: Default::default(),
            frozen: false,
        }
    }

    pub fn new_anonymous(anon_id: String) -> Self {
        Self {
            name: None,
            anon_id: Some(anon_id),
            def: Default::default(),
            frozen: false,
        }
    }
}

impl super::Freezable for Volume {
    // spec: APP#static-resource-immutability
    fn is_frozen(&self) -> bool {
        // The action-context check catches static volumes captured from outer scope,
        // which keep `frozen=false` because only the in-action re-fetch stamps the flag.
        self.frozen || (self.name.is_some() && is_in_action_closure())
    }
}

impl CustomType for Volume {
    fn build(mut builder: TypeBuilder<Self>) {
        builder
            .with_name("Volume")
            // spec: VOL#storage-options
            .with_fn(
                "readonly",
                |this: &mut Self| -> Result<Volume, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    this.def.lock().read_only = true;
                    Ok(this.clone())
                },
            )
            // spec: VOL#storage-options
            .with_fn(
                "tmpfs",
                |this: &mut Self| -> Result<Volume, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    this.def.lock().tmpfs = true;
                    Ok(this.clone())
                },
            )
            // spec: VOL#ownership
            .with_fn(
                "owner",
                |this: &mut Self, uid: i64| -> Result<Volume, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    this.def.lock().owner = volume_owner(uid, uid)?;
                    Ok(this.clone())
                },
            )
            // spec: VOL#ownership
            .with_fn(
                "owner",
                |this: &mut Self, uid: i64, gid: i64| -> Result<Volume, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    this.def.lock().owner = volume_owner(uid, gid)?;
                    Ok(this.clone())
                },
            )
            // spec: VOL#declared-file-writes
            .with_fn(
                "write",
                |this: &mut Self,
                 path: &str,
                 contents: &str|
                 -> Result<Volume, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    validate_volume_write_path(path)?;
                    this.def
                        .lock()
                        .writes
                        .push((path.into(), Bytes::copy_from_slice(contents.as_bytes())));
                    Ok(this.clone())
                },
            )
            // spec: VOL#declared-file-writes
            .with_fn(
                "write",
                |this: &mut Self,
                 path: &str,
                 contents: rhai::Blob|
                 -> Result<Volume, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    validate_volume_write_path(path)?;
                    this.def.lock().writes.push((path.into(), contents.into()));
                    Ok(this.clone())
                },
            )
            // spec: VOL#declared-file-writes
            .with_fn(
                "write",
                |this: &mut Self, path: &str, file: File| -> Result<Volume, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    validate_volume_write_path(path)?;
                    this.def.lock().writes.push((path.into(), file.contents));
                    Ok(this.clone())
                },
            )
            // spec: VOL#declared-file-writes
            .with_fn(
                "write_dir",
                |this: &mut Self,
                 path: &str,
                 dir: Directory|
                 -> Result<Volume, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    validate_volume_dir_path(path)?;
                    let mut def = this.def.lock();
                    for (rel, contents) in dir.files {
                        def.writes.push((join_volume_path(path, &rel), contents));
                    }
                    drop(def);
                    Ok(this.clone())
                },
            )
            // spec: VOL#export
            .with_fn(
                "exported",
                |this: &mut Self| -> Result<Volume, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    if this.name.is_none() {
                        return Err("only named volumes can be exported".into());
                    }
                    this.def.lock().exported = Some(ExportOptions { description: None });
                    Ok(this.clone())
                },
            )
            // spec: VOL#export
            .with_fn(
                "exported",
                |this: &mut Self, options: Map| -> Result<Volume, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    if this.name.is_none() {
                        return Err("only named volumes can be exported".into());
                    }
                    this.def.lock().exported = Some(ExportOptions::from_rhai_map(options)?);
                    Ok(this.clone())
                },
            )
            // spec: BSL#descriptions
            .with_fn(
                "description",
                |this: &mut Self, desc: &str| -> Result<Volume, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    this.def.lock().description = Some(desc.to_owned());
                    Ok(this.clone())
                },
            )
            // spec: APP#resource-canopy-types
            .with_fn(
                "canopy_type",
                |this: &mut Self, canopy_type: Dynamic| -> Result<Volume, Box<EvalAltResult>> {
                    let canopy_type = super::resource::declare_canopy_type(canopy_type)?;
                    this.ensure_unfrozen()?;
                    this.def.lock().canopy_type = Some(canopy_type);
                    Ok(this.clone())
                },
            );
    }
}

/// An operation-scoped volume binding injected by the runtime before an action closure runs.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OperationVolumeBinding {
    pub host_path: std::path::PathBuf,
    pub read_only: bool,
}

/// One logical volume binding the runtime wants to hand to an action closure.
///
/// Used with [`build_operation_volume_params`] to turn a map of logical keys
/// (`"source"`, `"destination"`, `"output"`, ...) into a pair of:
///
///  - an [`OperationVolumeBinding`] map keyed by a generated, collision-free
///    name;
///  - a `param` object map populated with `<key>_volume` (and optionally
///    `<key>_filename`) entries that the action closure uses to look up the
///    binding via `app.external_volume(param["<key>_volume"])`.
// spec: OPS#operation-scoped-volumes
#[derive(Debug, Clone)]
pub struct VolumeParamSpec {
    pub host_path: std::path::PathBuf,
    pub read_only: bool,
    /// Optional filename the action must use within the volume. When set, the
    /// runtime also injects `<key>_filename` into the action's param map.
    // spec: OPS#operation-scoped-volumes
    pub filename: Option<String>,
}

/// Build operation-scoped volume bindings and the matching `_volume` /
/// `_filename` params for a set of logical keys.
///
/// Each entry `(logical_key, spec)` produces:
///  - a generated name of the form `seedling-op-<operation-id>-<n>`, with the
///    whole operation id (hyphens dropped) and `n` counting the bindings made,
///  - an [`OperationVolumeBinding`] entry under that generated name,
///  - `param["<logical_key>_volume"]` = the generated name,
///  - `param["<logical_key>_filename"]` = `spec.filename` when present.
///
/// Operation ids are unique, so a name never repeats across operations, and
/// the count keeps one operation's bindings apart, so no name is another
/// binding's. The name stays within the 63 characters a volume name allows
/// whatever the keys are called.
// spec: OPS#operation-scoped-volumes
pub fn build_operation_volume_params<I, K>(
    operation_id: &str,
    bindings: I,
) -> (
    std::collections::HashMap<String, OperationVolumeBinding>,
    serde_json::Map<String, serde_json::Value>,
)
where
    I: IntoIterator<Item = (K, VolumeParamSpec)>,
    K: AsRef<str>,
{
    let operation: String = operation_id.chars().filter(|c| *c != '-').collect();
    let mut out_bindings = std::collections::HashMap::new();
    let mut out_params = serde_json::Map::new();
    for (n, (key, spec)) in bindings.into_iter().enumerate() {
        let key = key.as_ref();
        let volume_name = format!("seedling-op-{operation}-{n}");
        out_bindings.insert(
            volume_name.clone(),
            OperationVolumeBinding {
                host_path: spec.host_path,
                read_only: spec.read_only,
            },
        );
        out_params.insert(
            format!("{key}_volume"),
            serde_json::Value::String(volume_name),
        );
        if let Some(filename) = spec.filename {
            // spec: OPS#operation-scoped-volumes
            out_params.insert(
                format!("{key}_filename"),
                serde_json::Value::String(filename),
            );
        }
    }
    (out_bindings, out_params)
}

// spec: VOL#external-volumes
#[derive(Debug, Default, Clone)]
pub struct ExternalVolumeDef {
    // spec: BSL#descriptions
    pub description: Option<String>,
    // spec: APP#resource-canopy-types
    pub canopy_type: Option<String>,
}

// spec: VOL#external-volumes
#[derive(Debug, Clone)]
pub struct ExternalVolume {
    pub name: ResourceName,
    /// Set when this external volume resolves to an operation-scoped binding rather
    /// than a static external volume mapping.
    // spec: VOL#external-volumes
    pub operation_binding: Option<OperationVolumeBinding>,
    pub def: Holder<ExternalVolumeDef>,
    /// Set on a static external volume handed out in the action context,
    /// which an action closure may not modify.
    // spec: APP#static-resource-immutability
    pub frozen: bool,
}

impl Freezable for ExternalVolume {
    fn is_frozen(&self) -> bool {
        self.frozen
    }
}

impl CustomType for ExternalVolume {
    fn build(mut builder: TypeBuilder<Self>) {
        builder
            .with_name("ExternalVolume")
            // spec: BSL#descriptions
            .with_fn(
                "description",
                |this: &mut Self, desc: &str| -> Result<Self, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    this.def.lock().description = Some(desc.to_owned());
                    Ok(this.clone())
                },
            )
            // spec: APP#resource-canopy-types
            .with_fn(
                "canopy_type",
                |this: &mut Self, canopy_type: Dynamic| -> Result<Self, Box<EvalAltResult>> {
                    let canopy_type = super::resource::declare_canopy_type(canopy_type)?;
                    this.ensure_unfrozen()?;
                    this.def.lock().canopy_type = Some(canopy_type);
                    Ok(this.clone())
                },
            );
    }
}

#[cfg(test)]
mod tests {

    // spec: VOL#write-paths
    // The rule is "must not escape the root after canonicalisation", not
    // "must not mention `..`" — the stricter reading refused paths that
    // resolve safely inside the volume.
    #[test]
    fn a_dotdot_that_stays_inside_the_volume_is_allowed() {
        for path in [
            "/etc/../etc/conf",
            "/a/b/../c",
            "/./config.toml",
            "/a/b/../../a/file",
        ] {
            validate_volume_write_path(path)
                .unwrap_or_else(|e| panic!("{path} resolves inside the root: {e}"));
        }
    }

    // spec: VOL#write-paths
    #[test]
    fn a_dotdot_that_escapes_the_volume_is_refused() {
        for path in ["/../etc/passwd", "/a/../../etc/passwd", "/a/b/../../.."] {
            let err = validate_volume_write_path(path).expect_err("{path} escapes");
            assert!(
                err.to_string().contains("escape") || err.to_string().contains("'/'"),
                "{path}: {err}"
            );
        }
    }

    // spec: VOL#write-paths
    #[test]
    fn a_path_resolving_to_the_root_is_refused() {
        for path in ["/", "/.", "/a/.."] {
            let _ = validate_volume_write_path(path).expect_err("resolves to the volume root");
        }
    }

    // spec: VOL#write-paths
    #[test]
    fn the_other_rules_still_hold() {
        let _ = validate_volume_write_path("relative/path").expect_err("must be absolute");
        let _ = validate_volume_write_path("/nul\0byte").expect_err("no null bytes");
        validate_volume_write_path("/etc/conf").expect("an ordinary path is fine");
    }
    use super::*;

    // spec: OPS#operation-scoped-volumes
    #[test]
    fn build_operation_volume_params_injects_volume_and_filename() {
        let (bindings, params) = build_operation_volume_params(
            "abcd1234-5678-4abc-9def-000000000001",
            [
                (
                    "source",
                    VolumeParamSpec {
                        host_path: "/tmp/a".into(),
                        read_only: true,
                        filename: None,
                    },
                ),
                (
                    "output",
                    VolumeParamSpec {
                        host_path: "/tmp/b".into(),
                        read_only: false,
                        filename: Some("snapshots.json".into()),
                    },
                ),
            ],
        );

        let source_name = params["source_volume"].as_str().unwrap();
        let output_name = params["output_volume"].as_str().unwrap();
        assert_ne!(source_name, output_name);
        for name in [source_name, output_name] {
            assert!(name.starts_with("seedling-op-abcd12345678"), "{name}");
            seedling_protocol::names::ExternalVolumeName::new(name)
                .expect("a generated name is a valid volume name");
        }

        assert_eq!(
            params["output_filename"].as_str().unwrap(),
            "snapshots.json"
        );
        assert!(params.get("source_filename").is_none());

        let src = bindings.get(source_name).unwrap();
        assert_eq!(src.host_path, std::path::PathBuf::from("/tmp/a"));
        assert!(src.read_only);
        let out = bindings.get(output_name).unwrap();
        assert_eq!(out.host_path, std::path::PathBuf::from("/tmp/b"));
        assert!(!out.read_only);
    }

    // spec: OPS#operation-scoped-volumes
    #[test]
    fn build_operation_volume_params_unique_per_operation() {
        let (_, params_a) = build_operation_volume_params(
            "aaaaaaaa-1111-4000-8000-000000000001",
            [(
                "source",
                VolumeParamSpec {
                    host_path: "/x".into(),
                    read_only: true,
                    filename: None,
                },
            )],
        );
        let (_, params_b) = build_operation_volume_params(
            "bbbbbbbb-2222-4000-8000-000000000002",
            [(
                "source",
                VolumeParamSpec {
                    host_path: "/x".into(),
                    read_only: true,
                    filename: None,
                },
            )],
        );
        assert_ne!(params_a["source_volume"], params_b["source_volume"]);
    }

    // spec: OPS#operation-scoped-volumes
    #[test]
    fn operations_sharing_an_id_prefix_get_different_names_however_long_the_keys_are() {
        let key = "k".repeat(61);
        let spec = || VolumeParamSpec {
            host_path: "/x".into(),
            read_only: true,
            filename: None,
        };
        let (_, one) = build_operation_volume_params(
            "abcd1234-1111-4000-8000-000000000001",
            [(key.as_str(), spec())],
        );
        let (_, two) = build_operation_volume_params(
            "abcd1234-2222-4000-8000-000000000002",
            [(key.as_str(), spec())],
        );
        let name = |p: &serde_json::Map<String, serde_json::Value>| {
            p[&format!("{key}_volume")].as_str().unwrap().to_owned()
        };
        assert_ne!(name(&one), name(&two));
        seedling_protocol::names::ExternalVolumeName::new(name(&one))
            .expect("a long key does not make the name invalid");
    }
}
