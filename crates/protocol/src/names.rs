use std::{fmt, str::FromStr};

use compact_str::CompactString;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Shared validation
// ---------------------------------------------------------------------------

/// Rejection reason produced by the bsl.name validator. Shared across all
/// name newtypes whose rules match `spec: BSL#names`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidName {
    LeadingUnderscore,
    Malformed(String),
}

impl fmt::Display for InvalidName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LeadingUnderscore => f.write_str("name must not start with an underscore"),
            // The middle run is `len - 2`, so a 3-to-63-character name allows
            // 1 to 61 there. `{1,60}` capped the whole name at 62 and told
            // anyone who read it that a valid 63-character name was invalid.
            Self::Malformed(n) => write!(
                f,
                "invalid name '{n}': must be 3 to 63 characters matching \
                 ^[a-zA-Z][a-zA-Z0-9-]{{1,61}}[a-zA-Z0-9]$"
            ),
        }
    }
}

impl std::error::Error for InvalidName {}

// spec: BSL#names
fn validate_bsl_name(s: &str) -> Result<(), InvalidName> {
    if s.starts_with('_') {
        return Err(InvalidName::LeadingUnderscore);
    }
    let ok = s.len() >= 3
        && s.len() <= 63
        && s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.ends_with(|c: char| c.is_ascii_alphanumeric())
        && s[1..s.len() - 1]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-');
    if ok {
        Ok(())
    } else {
        Err(InvalidName::Malformed(s.to_owned()))
    }
}

// ---------------------------------------------------------------------------
// bsl.name-shaped string newtypes
// ---------------------------------------------------------------------------

/// Generate a `CompactString`-backed bsl.name newtype with the standard API:
/// validating `new`, `new_unchecked`, `as_str`, `into_string`, `Display`,
/// `AsRef<str>`, `Borrow<str>`, `FromStr`, transparent serde, `PartialEq`
/// against `str`/`&str`/`String`, and (under the `rusqlite` feature)
/// `ToSql`/`FromSql`.
///
/// Every type also derives `Default` — the default is an empty string that
/// fails validation; it exists only so derive-`Default` structs embedding
/// the newtype compile, and must be overwritten before anything inspects it.
///
/// `CompactString` holds names up to 24 bytes inline on the stack (zero heap)
/// and falls back to a reference-counted heap representation for longer
/// names, so clone is cheap regardless of length.
macro_rules! bsl_name_newtype {
    (
        $(#[$attr:meta])*
        $name:ident
    ) => {
        $(#[$attr])*
        // spec: BSL#names
        #[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
        #[serde(transparent)]
        pub struct $name(CompactString);

        impl $name {
            /// Validate `s` against the bsl.name rules and wrap it on success.
            pub fn new(s: impl AsRef<str>) -> Result<Self, InvalidName> {
                let s = s.as_ref();
                validate_bsl_name(s)?;
                Ok(Self(CompactString::from(s)))
            }

            /// Wrap `s` without re-running validation. The caller guarantees
            /// that `s` already satisfies the name rules — typically because
            /// it was read from the database or another component that
            /// validated it on the way in.
            pub fn new_unchecked(s: impl Into<CompactString>) -> Self {
                Self(s.into())
            }

            pub fn as_str(&self) -> &str {
                self.0.as_str()
            }

            pub fn into_string(self) -> String {
                self.0.into_string()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.0.as_str())
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                self.0.as_str()
            }
        }

        impl std::borrow::Borrow<str> for $name {
            fn borrow(&self) -> &str {
                self.0.as_str()
            }
        }

        impl FromStr for $name {
            type Err = InvalidName;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::new(s)
            }
        }

        impl From<$name> for String {
            fn from(n: $name) -> Self {
                n.0.into_string()
            }
        }

        impl PartialEq<str> for $name {
            fn eq(&self, other: &str) -> bool {
                self.0.as_str() == other
            }
        }

        impl PartialEq<&str> for $name {
            fn eq(&self, other: &&str) -> bool {
                self.0.as_str() == *other
            }
        }

        impl PartialEq<$name> for str {
            fn eq(&self, other: &$name) -> bool {
                self == other.0.as_str()
            }
        }

        impl PartialEq<String> for $name {
            fn eq(&self, other: &String) -> bool {
                self.0.as_str() == other.as_str()
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(d: D) -> Result<Self, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                let s = CompactString::deserialize(d)?;
                validate_bsl_name(s.as_str()).map_err(serde::de::Error::custom)?;
                Ok(Self(s))
            }
        }

        #[cfg(feature = "rusqlite")]
        impl rusqlite::ToSql for $name {
            fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
                self.0.as_str().to_sql()
            }
        }

        #[cfg(feature = "rusqlite")]
        impl rusqlite::types::FromSql for $name {
            fn column_result(
                value: rusqlite::types::ValueRef<'_>,
            ) -> rusqlite::types::FromSqlResult<Self> {
                // Values in SQLite were written after validation on the way
                // in, so bypass re-validation here (matches the contract of
                // `new_unchecked`).
                value.as_str().map(|s| Self(CompactString::from(s)))
            }
        }
    };
}

bsl_name_newtype! {
    /// Canonical name of a seedling application.
    ///
    /// Construct with [`AppName::new`] to validate. Use [`AppName::new_unchecked`]
    /// only when reading from a trusted source (e.g. a SQLite row written after
    /// a prior validation).
    ///
    /// [`AppName::default`] yields an empty placeholder used only as a
    /// pre-script seed for [`AppDef::default`]; it is invalid by the name
    /// rules and must be overwritten by the BSL `app.name(...)` call before
    /// anything inspects it.
    AppName
}

/// The prefix of a Postgres cluster's key: the app name its workloads run,
/// and its faults are filed, under.
// spec: PGCL#cluster-key
pub const POSTGRES_CLUSTER_KEY_PREFIX: &str = "_postgres/";

impl AppName {
    /// The name faults are held under when they are about the host and no app.
    // spec: FLT#fault-records
    pub fn system() -> AppName {
        AppName::new_unchecked("_system")
    }

    /// `raw` as an app name, or as the key of a validly named Postgres
    /// cluster. On the cluster branch the error is the cluster name's own.
    // spec: PGCL#cluster-key
    pub fn from_app_or_cluster_key(raw: &str) -> Result<AppName, InvalidName> {
        match raw.strip_prefix(POSTGRES_CLUSTER_KEY_PREFIX) {
            Some(cluster) => PostgresClusterName::new(cluster).map(|c| c.key()),
            None => AppName::new(raw),
        }
    }

    /// This name as it appears inside unit, network, slice and volume names.
    ///
    /// An operator app's name is used as it is. A Postgres cluster's key holds
    /// a `/`, which none of those names may, and a leading `_`, which a
    /// container name may not start with, so it becomes `postgres.` followed by
    /// the cluster's name. No app name holds `.`, so no cluster's component
    /// equals any app's.
    pub fn name_component(&self) -> std::borrow::Cow<'_, str> {
        let s = self.as_str();
        if let Some(cluster) = s.strip_prefix(POSTGRES_CLUSTER_KEY_PREFIX) {
            std::borrow::Cow::Owned(format!("postgres.{}", cluster.replace('/', ".")))
        } else if s.contains('/') {
            std::borrow::Cow::Owned(s.replace('/', "."))
        } else {
            std::borrow::Cow::Borrowed(s)
        }
    }
}

bsl_name_newtype! {
    /// Name of a Postgres cluster, as an operator gives it.
    PostgresClusterName
}

impl PostgresClusterName {
    /// The cluster's key, the app name its workloads, faults, logs and metrics
    /// carry. It begins with `_`, which no app name may, so it is never an
    /// operator app's name.
    // spec: PGCL#cluster-key
    pub fn key(&self) -> AppName {
        AppName::new_unchecked(format!("{POSTGRES_CLUSTER_KEY_PREFIX}{self}"))
    }
}

/// Check a PostgreSQL extension's name: 1 to 63 lowercase ASCII letters,
/// digits, `_` and `-`. The error says why the name is refused.
// spec: PGDB#builder-methods
pub fn check_postgres_extension_name(name: &str) -> Result<(), String> {
    if !(1..=63).contains(&name.len()) {
        return Err(format!(
            "extension name {name:?} must be 1 to 63 characters long"
        ));
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err(format!(
            "extension name {name:?} must hold only lowercase ASCII letters, digits, _ and -"
        ));
    }
    Ok(())
}

bsl_name_newtype! {
    /// Canonical name of a BSL action within an app.
    ///
    /// [`ActionName::default`] yields an empty name, invalid by the name
    /// rules, that nothing reports: an action's name is only ever taken from
    /// the action itself.
    ActionName
}

bsl_name_newtype! {
    /// Canonical name of an external-volume slot declared by a BSL app.
    ///
    /// Names the *slot* the app declares in its script (e.g.
    /// `app.external_volume("data")`); the *target* volume the operator maps
    /// into that slot is represented by [`VolumeRef`].
    ExternalVolumeName
}

bsl_name_newtype! {
    /// Canonical name of a parameter declared by a BSL app via
    /// `app.param("...")` or an action's `params` block.
    ///
    /// Used as a `BTreeMap` key in [`AppDef::params`], in the
    /// per-action `params` maps, and as the identifier of an entry in
    /// `ParamsChanged` events.
    ParamName
}

bsl_name_newtype! {
    /// Canonical name of a gate declared by a BSL app via `app.gate("...")`.
    ///
    /// Used as a `BTreeMap` key in [`AppDef::gates`] and identifies the gate
    /// in its record and in the faults filed against it.
    GateName
}

bsl_name_newtype! {
    /// Canonical name of a shell declared by a BSL app via
    /// `app.on_shell("...")`.
    ///
    /// Used as a `BTreeMap` key in [`AppDef::shells`] and identifies
    /// the shell in `ShellStarted`/`ShellExited` events.
    ShellName
}

bsl_name_newtype! {
    /// Canonical name of a site-level volume.
    ///
    /// Site volumes are created and owned by the operator (via
    /// `/volumes/site/create` or a snapshot of another volume), independent of
    /// any app. They're referenced by name when mapping into an app's external
    /// volume slot or when opening a volume-shell session.
    SiteVolumeName
}

bsl_name_newtype! {
    /// Canonical name of a volume declared inside an app's BSL script.
    ///
    /// This is the BSL-level identifier the app uses when calling
    /// `app.volume("data")`. It's distinct from [`VolumeName`] (the
    /// canonical on-disk/podman name) and from [`SiteVolumeName`] (which
    /// lives at the site level).
    AppVolumeName
}

bsl_name_newtype! {
    /// Canonical name of an external-service slot declared by a BSL app.
    ///
    /// Names the *slot* the app declares in its script (e.g.
    /// `app.external_service("db")`); the *target* service the operator
    /// maps into that slot is represented by [`ServiceRef`].
    ExternalServiceName
}

bsl_name_newtype! {
    /// Canonical name of a site-level service.
    ///
    /// Site services are created and owned by the operator (via
    /// `/services/site/create`), independent of any app. They're
    /// referenced by name when mapping into an app's external service
    /// slot, and carry one or more backing `(host, port, protocol)`
    /// endpoints that traffic is distributed over.
    SiteServiceName
}

bsl_name_newtype! {
    /// Canonical name of a service declared inside an app's BSL script.
    ///
    /// This is the BSL-level identifier the app uses when calling
    /// `app.service("api")`. Distinct from [`SiteServiceName`] (which
    /// lives at the site level) and from [`ExternalServiceName`] (the
    /// BSL-level *slot*).
    AppServiceName
}

bsl_name_newtype! {
    /// Canonical name of a site-level ingress.
    ///
    /// Site ingresses are operator-managed (or discovery-managed) named
    /// entry points that live outside any app. Manual site ingresses are
    /// created via `/ingresses/site/create`; discovered ones are
    /// auto-created by a provider (e.g. Tailscale) and carry the same
    /// `bsl.name`-shape identifier the operator sees in CLI/UI listings.
    SiteIngressName
}

bsl_name_newtype! {
    /// Canonical name of a seed-script template stored on the site.
    ///
    /// Template names follow the same rules as app names so that instantiated
    /// apps never trip over name validation later.
    TemplateName
}

// ---------------------------------------------------------------------------
// SessionId, ForwardId, HeldVolumeId, HeldDatabaseId — UUID-backed identifiers
// ---------------------------------------------------------------------------

macro_rules! uuid_newtype {
    (
        $(#[$attr:meta])*
        $name:ident
    ) => {
        $(#[$attr])*
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(Uuid);

        impl $name {
            /// Generate a fresh random identifier.
            pub fn generate() -> Self {
                Self(Uuid::new_v4())
            }

            /// Wrap an existing UUID value.
            pub const fn from_uuid(id: Uuid) -> Self {
                Self(id)
            }

            pub const fn as_uuid(&self) -> &Uuid {
                &self.0
            }

            pub const fn into_uuid(self) -> Uuid {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0, f)
            }
        }

        impl FromStr for $name {
            type Err = uuid::Error;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(s).map(Self)
            }
        }

        impl From<Uuid> for $name {
            fn from(id: Uuid) -> Self {
                Self(id)
            }
        }

        impl From<$name> for Uuid {
            fn from(id: $name) -> Self {
                id.0
            }
        }
    };
}

uuid_newtype! {
    /// Identifier for a running shell session.
    SessionId
}

uuid_newtype! {
    /// Identifier for an active port forward.
    ForwardId
}

uuid_newtype! {
    /// Identifier for a volume that has been removed from service and held
    /// for operator review. The id becomes the directory name under the
    /// `held-volumes` store and the stem of the sidecar `{id}.meta.json`
    /// file, so the wire/on-disk form is the plain UUID string.
    HeldVolumeId
}

uuid_newtype! {
    /// Identifier for a Postgres database set aside on its cluster, after its
    /// app stopped using it, until an operator restores or drops it.
    HeldDatabaseId
}

// ---------------------------------------------------------------------------
// VolumeRef — polymorphic reference to a named volume
// ---------------------------------------------------------------------------

/// Reference to a named volume in the system. A volume lives either at the
/// site level (managed by the operator) or inside an app (declared in its
/// BSL script); a `VolumeRef` names exactly one of those.
///
/// The serialised form is a tagged object — `{"kind": "site", "name": ...}`
/// or `{"kind": "app", "app": ..., "volume": ...}` — so the discriminator is
/// part of the payload and cannot drift.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VolumeRef {
    /// A volume owned by the site.
    Site { name: SiteVolumeName },
    /// A volume declared by a specific app.
    App { app: AppName, volume: AppVolumeName },
}

impl VolumeRef {
    /// The owning app, if this ref points at an app volume.
    pub fn app(&self) -> Option<&AppName> {
        match self {
            Self::Site { .. } => None,
            Self::App { app, .. } => Some(app),
        }
    }
}

// ---------------------------------------------------------------------------
// ServiceRef — polymorphic reference to a named service
// ---------------------------------------------------------------------------

/// Reference to a named service in the system. A service lives either at
/// the site level (managed by the operator) or inside an app (declared in
/// its BSL script); a `ServiceRef` names exactly one of those.
///
/// The serialised form is a tagged object — `{"kind": "site", "name": ...}`
/// or `{"kind": "app", "app": ..., "service": ...}` — so the discriminator
/// is part of the payload and cannot drift.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServiceRef {
    /// A service owned by the site.
    Site { name: SiteServiceName },
    /// A service declared by a specific app.
    App {
        app: AppName,
        service: AppServiceName,
    },
}

impl ServiceRef {
    /// The owning app, if this ref points at an app service.
    pub fn app(&self) -> Option<&AppName> {
        match self {
            Self::Site { .. } => None,
            Self::App { app, .. } => Some(app),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: PGCL#cluster-key
    #[test]
    fn a_cluster_key_is_not_an_app_name() {
        let key = PostgresClusterName::new("main").unwrap().key();
        assert_eq!(key.as_str(), "_postgres/main");
        assert!(AppName::new(key.as_str()).is_err());
    }

    // spec: PGDB#builder-methods
    #[test]
    fn extension_names_follow_the_extension_name_rules() {
        for ok in [
            "vector",
            "pg-ivm",
            "pg_stat_statements",
            "a",
            &"x".repeat(63),
        ] {
            assert!(check_postgres_extension_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", "Vector", "pg ivm", "pg.ivm", "é", &"x".repeat(64)] {
            assert!(check_postgres_extension_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_app_name_component_is_the_name() {
        let app = AppName::new("my-app").unwrap();
        assert_eq!(app.name_component(), "my-app");
    }

    #[test]
    fn a_cluster_component_holds_no_slash_and_matches_no_app() {
        let component = PostgresClusterName::new("pg-main")
            .unwrap()
            .key()
            .name_component()
            .into_owned();
        assert_eq!(component, "postgres.pg-main");
        assert!(!component.contains('/'));
        assert!(AppName::new(component.as_str()).is_err());
    }

    #[test]
    fn accepts_canonical_app_names() {
        AppName::new("web").unwrap();
        AppName::new("my-app").unwrap();
        AppName::new("app-123").unwrap();
        AppName::new("abc").unwrap();
    }

    #[test]
    fn app_rejects_too_short() {
        assert!(matches!(AppName::new("ab"), Err(InvalidName::Malformed(_))));
    }

    #[test]
    fn app_rejects_too_long() {
        assert!(matches!(
            AppName::new("a".repeat(64)),
            Err(InvalidName::Malformed(_))
        ));
    }

    #[test]
    fn app_rejects_leading_hyphen() {
        assert!(matches!(
            AppName::new("-app"),
            Err(InvalidName::Malformed(_))
        ));
    }

    #[test]
    fn app_rejects_trailing_hyphen() {
        assert!(matches!(
            AppName::new("app-"),
            Err(InvalidName::Malformed(_))
        ));
    }

    #[test]
    fn app_rejects_leading_underscore_specifically() {
        assert!(matches!(
            AppName::new("_app"),
            Err(InvalidName::LeadingUnderscore)
        ));
    }

    #[test]
    fn app_rejects_leading_digit() {
        assert!(matches!(
            AppName::new("1app"),
            Err(InvalidName::Malformed(_))
        ));
    }

    #[test]
    fn app_rejects_non_ascii() {
        assert!(matches!(
            AppName::new("café"),
            Err(InvalidName::Malformed(_))
        ));
    }

    #[test]
    fn app_serde_transparent_as_string() {
        let a = AppName::new("my-app").unwrap();
        let json = serde_json::to_string(&a).unwrap();
        assert_eq!(json, "\"my-app\"");
        let b: AppName = serde_json::from_str(&json).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn app_deserialize_rejects_invalid() {
        let res: Result<AppName, _> = serde_json::from_str("\"_nope\"");
        assert!(res.is_err());
    }

    #[test]
    fn app_new_longest_accepted() {
        AppName::new(format!("a{}", "b".repeat(62))).unwrap();
    }

    // spec: BSL#names
    // The message is what anyone hitting the rejection reads to work out the
    // rule, so its bounds have to be the validator's bounds.
    #[test]
    fn malformed_message_states_the_bounds_the_validator_enforces() {
        let longest = "a".repeat(63);
        assert!(AppName::new(longest.clone()).is_ok(), "63 is accepted");
        let too_long = "a".repeat(64);
        let err = AppName::new(too_long).expect_err("64 is rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("3 to 63"),
            "message must state the real bounds: {msg}"
        );
        assert!(
            msg.contains("{1,61}"),
            "the middle run is len - 2, so 61 not 60: {msg}"
        );
    }

    #[test]
    fn action_accepts_canonical() {
        ActionName::new("start").unwrap();
        ActionName::new("backup").unwrap();
        ActionName::new("rotate-certs").unwrap();
    }

    #[test]
    fn action_rejects_leading_underscore() {
        assert!(matches!(
            ActionName::new("_private"),
            Err(InvalidName::LeadingUnderscore)
        ));
    }

    #[test]
    fn action_serde_transparent() {
        let a = ActionName::new("backup").unwrap();
        assert_eq!(serde_json::to_string(&a).unwrap(), "\"backup\"");
        let b: ActionName = serde_json::from_str("\"backup\"").unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn app_and_action_are_distinct_types() {
        // Compile-time: the following would not type-check if the types were the same.
        let a: AppName = AppName::new("web").unwrap();
        let b: ActionName = ActionName::new("web").unwrap();
        assert_eq!(a.as_str(), b.as_str());
    }

    #[test]
    fn session_id_generate_is_unique() {
        let a = SessionId::generate();
        let b = SessionId::generate();
        assert_ne!(a, b);
    }

    #[test]
    fn session_id_serde_is_uuid_string() {
        let id = SessionId::generate();
        let json = serde_json::to_string(&id).unwrap();
        // serialised as "...uuid..." (quoted string)
        assert_eq!(json.len(), 38);
        let round: SessionId = serde_json::from_str(&json).unwrap();
        assert_eq!(id, round);
    }

    #[test]
    fn session_id_parse_round_trips_display() {
        let id = SessionId::generate();
        let s = id.to_string();
        let parsed: SessionId = s.parse().unwrap();
        assert_eq!(id, parsed);
    }

    #[test]
    fn session_id_rejects_garbage() {
        let r: Result<SessionId, _> = "not-a-uuid".parse();
        assert!(r.is_err());
    }

    #[test]
    fn forward_id_is_distinct_from_session_id() {
        // Compile-time: a ForwardId and SessionId share structure but are not assignable.
        let s = SessionId::generate();
        let f = ForwardId::generate();
        assert_ne!(s.as_uuid(), f.as_uuid());
    }

    #[test]
    fn forward_id_serde_round_trip() {
        let id = ForwardId::generate();
        let json = serde_json::to_string(&id).unwrap();
        let round: ForwardId = serde_json::from_str(&json).unwrap();
        assert_eq!(id, round);
    }

    #[test]
    fn held_volume_id_round_trip() {
        let id = HeldVolumeId::generate();
        let s = id.to_string();
        let parsed: HeldVolumeId = s.parse().unwrap();
        assert_eq!(id, parsed);
    }

    #[test]
    fn external_volume_name_accepts_canonical() {
        ExternalVolumeName::new("data").unwrap();
        ExternalVolumeName::new("shared-store").unwrap();
    }

    #[test]
    fn external_volume_name_rejects_underscore_prefix() {
        assert!(matches!(
            ExternalVolumeName::new("_data"),
            Err(InvalidName::LeadingUnderscore)
        ));
    }

    #[test]
    fn external_volume_name_serde_transparent() {
        let n = ExternalVolumeName::new("data").unwrap();
        assert_eq!(serde_json::to_string(&n).unwrap(), "\"data\"");
    }

    #[test]
    fn external_volume_name_is_distinct_from_app_name() {
        let a = AppName::new("data").unwrap();
        let e = ExternalVolumeName::new("data").unwrap();
        assert_eq!(a.as_str(), e.as_str());
    }

    #[test]
    fn template_name_accepts_canonical() {
        TemplateName::new("postgres-stack").unwrap();
    }

    #[test]
    fn site_volume_name_accepts_canonical() {
        SiteVolumeName::new("backups").unwrap();
        SiteVolumeName::new("shared-ca").unwrap();
    }

    #[test]
    fn app_volume_name_accepts_canonical() {
        AppVolumeName::new("data").unwrap();
        AppVolumeName::new("db-storage").unwrap();
    }

    #[test]
    fn volume_names_are_distinct_types() {
        let s = SiteVolumeName::new("shared").unwrap();
        let a = AppVolumeName::new("shared").unwrap();
        assert_eq!(s.as_str(), a.as_str());
    }

    #[test]
    fn volume_ref_site_round_trips() {
        let r = VolumeRef::Site {
            name: SiteVolumeName::new("backups").unwrap(),
        };
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(json, r#"{"kind":"site","name":"backups"}"#);
        let back: VolumeRef = serde_json::from_str(&json).unwrap();
        assert_eq!(r, back);
    }

    #[test]
    fn volume_ref_app_round_trips() {
        let r = VolumeRef::App {
            app: AppName::new("myapp").unwrap(),
            volume: AppVolumeName::new("data").unwrap(),
        };
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(json, r#"{"kind":"app","app":"myapp","volume":"data"}"#);
        let back: VolumeRef = serde_json::from_str(&json).unwrap();
        assert_eq!(r, back);
    }

    #[test]
    fn volume_ref_app_returns_owner() {
        let a = VolumeRef::App {
            app: AppName::new("myapp").unwrap(),
            volume: AppVolumeName::new("data").unwrap(),
        };
        assert_eq!(a.app().map(|n| n.as_str()), Some("myapp"));
        let s = VolumeRef::Site {
            name: SiteVolumeName::new("shared").unwrap(),
        };
        assert!(s.app().is_none());
    }

    #[test]
    fn external_service_name_accepts_canonical() {
        ExternalServiceName::new("api").unwrap();
        ExternalServiceName::new("upstream-api").unwrap();
    }

    #[test]
    fn site_service_name_accepts_canonical() {
        SiteServiceName::new("postgres-prod").unwrap();
    }

    #[test]
    fn site_ingress_name_accepts_canonical() {
        SiteIngressName::new("tailscale").unwrap();
        SiteIngressName::new("legacy-redirect").unwrap();
    }

    #[test]
    fn site_ingress_name_rejects_leading_underscore() {
        assert!(matches!(
            SiteIngressName::new("_tailscale"),
            Err(InvalidName::LeadingUnderscore)
        ));
    }

    #[test]
    fn app_service_name_accepts_canonical() {
        AppServiceName::new("api").unwrap();
    }

    #[test]
    fn service_names_are_distinct_types() {
        let s = SiteServiceName::new("shared").unwrap();
        let a = AppServiceName::new("shared").unwrap();
        let e = ExternalServiceName::new("shared").unwrap();
        assert_eq!(s.as_str(), a.as_str());
        assert_eq!(a.as_str(), e.as_str());
    }

    #[test]
    fn service_ref_site_round_trips() {
        let r = ServiceRef::Site {
            name: SiteServiceName::new("postgres-prod").unwrap(),
        };
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(json, r#"{"kind":"site","name":"postgres-prod"}"#);
        let back: ServiceRef = serde_json::from_str(&json).unwrap();
        assert_eq!(r, back);
    }

    #[test]
    fn service_ref_app_round_trips() {
        let r = ServiceRef::App {
            app: AppName::new("myapp").unwrap(),
            service: AppServiceName::new("api").unwrap(),
        };
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(json, r#"{"kind":"app","app":"myapp","service":"api"}"#);
        let back: ServiceRef = serde_json::from_str(&json).unwrap();
        assert_eq!(r, back);
    }

    #[test]
    fn service_ref_app_returns_owner() {
        let a = ServiceRef::App {
            app: AppName::new("myapp").unwrap(),
            service: AppServiceName::new("api").unwrap(),
        };
        assert_eq!(a.app().map(|n| n.as_str()), Some("myapp"));
        let s = ServiceRef::Site {
            name: SiteServiceName::new("shared").unwrap(),
        };
        assert!(s.app().is_none());
    }
}
