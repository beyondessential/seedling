use seedling_bundle::Bundle;
use seedling_protocol::actor::Actor;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Where the client says it obtained a pushed bundle. Recorded as reported,
/// never verified.
// spec: DEFN#definition-sources
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    pub url: String,
    pub revision: String,
}

/// How a definition reached the runtime: the part of its provenance that is
/// not derived from the bundle itself.
// spec: DEFN#provenance-reporting
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    Fetched {
        reference: String,
        digest: String,
    },
    Pushed {
        pushed_by: Option<Actor>,
        reported_origin: Option<Origin>,
    },
    /// A definition the runtime supplies itself, recorded with the version
    /// of the Seedling that supplied it.
    BuiltIn {
        seedling_version: String,
    },
}

impl Source {
    /// Provenance for a definition stored before provenance was recorded:
    /// it was pushed, by nobody known.
    pub fn unknown_push() -> Self {
        Self::Pushed {
            pushed_by: None,
            reported_origin: None,
        }
    }

    /// Provenance for a definition this Seedling supplies itself.
    // spec: DEFN#provenance-reporting
    pub fn built_in() -> Self {
        Self::BuiltIn {
            seedling_version: super::version::running().to_string(),
        }
    }

    pub fn to_db(&self) -> String {
        serde_json::to_string(self).expect("provenance serialises")
    }

    pub fn from_db(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(text)
    }

    /// The tag-bearing reference a re-check should resolve, if this
    /// definition has one.
    // spec: RCK#resolution
    pub fn recheckable_reference(&self) -> Option<&str> {
        match self {
            Self::Fetched { reference, .. } if !reference.contains('@') => Some(reference),
            Self::Fetched { .. } | Self::Pushed { .. } | Self::BuiltIn { .. } => None,
        }
    }

    /// The full provenance object for a definition with this source.
    // spec: DEFN#provenance-reporting
    pub fn to_json(&self, bundle: &Bundle) -> Value {
        self.to_json_with(
            bundle.hash(),
            bundle.seedling_versions().map(|r| r.as_str()),
            // Only a template stored while unsupported can break the
            // metadata rules, and its table is then unknown, not empty.
            bundle.metadata().ok(),
        )
    }

    /// The same, for a caller holding the bundle-derived fields without the
    /// bundle: a history page already has the content hash in the row it is
    /// listing, and reads the metadata file on its own rather than
    /// materialising every definition it names.
    // spec: DEFN#provenance-reporting
    pub fn to_json_with(
        &self,
        content_hash: &str,
        seedling_versions: Option<&str>,
        metadata: Option<&Map<String, Value>>,
    ) -> Value {
        let mut obj = match serde_json::to_value(self).expect("provenance serialises") {
            Value::Object(map) => map,
            _ => unreachable!("an internally tagged enum serialises as an object"),
        };
        obj.insert("content_hash".into(), json!(content_hash));
        obj.insert("seedling_versions".into(), json!(seedling_versions));
        obj.insert("metadata".into(), json!(metadata));
        Value::Object(obj)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: DEFN#provenance-reporting
    #[test]
    fn pushed_provenance_carries_actor_origin_and_hash() {
        let bundle = Bundle::from_files([
            ("app.seed.rhai".to_owned(), b"app;".to_vec()),
            (
                "seedling.toml".to_owned(),
                b"seedling = \">=0.12\"\n[metadata]\nversion = \"2.71.4\"".to_vec(),
            ),
        ])
        .unwrap();
        let source = Source::Pushed {
            pushed_by: Some(Actor {
                kind: Some("ctl".into()),
                id: Some("fp".into()),
                display: None,
                session: None,
            }),
            reported_origin: Some(Origin {
                url: "https://github.com/o/r/tree/main/app".into(),
                revision: "abc123".into(),
            }),
        };
        let v = source.to_json(&bundle);
        assert_eq!(v["kind"], "pushed");
        assert_eq!(v["pushed_by"]["kind"], "ctl");
        assert_eq!(v["reported_origin"]["revision"], "abc123");
        assert_eq!(v["content_hash"], bundle.hash());
        assert_eq!(v["seedling_versions"], ">=0.12");
        assert_eq!(v["metadata"], json!({ "version": "2.71.4" }));
        assert_eq!(Source::from_db(&source.to_db()).unwrap(), source);
    }

    // spec: DEFN#provenance-reporting
    #[test]
    fn fetched_provenance_carries_reference_and_digest() {
        let bundle = Bundle::from_script("app;").unwrap();
        let v = Source::Fetched {
            reference: "ghcr.io/o/app-def:1.2".into(),
            digest: "sha256:abc".into(),
        }
        .to_json(&bundle);
        assert_eq!(v["kind"], "fetched");
        assert_eq!(v["reference"], "ghcr.io/o/app-def:1.2");
        assert_eq!(v["digest"], "sha256:abc");
        assert_eq!(v["seedling_versions"], Value::Null);
        assert_eq!(v["metadata"], json!({}));
    }

    // spec: DEFN#provenance-reporting
    #[test]
    fn metadata_breaking_the_rules_is_reported_as_unknown() {
        let bundle = Bundle::from_files([
            ("app.seed.rhai".to_owned(), b"app;".to_vec()),
            (
                "seedling.toml".to_owned(),
                b"seedling = \">=99\"\nmetadata = 1".to_vec(),
            ),
        ])
        .expect("an unsupported bundle is still holdable");
        let v = Source::unknown_push().to_json(&bundle);
        assert_eq!(v["metadata"], Value::Null);
    }

    // spec: DEFN#provenance-reporting
    #[test]
    fn built_in_provenance_carries_the_seedling_version() {
        let bundle = Bundle::from_script("app;").unwrap();
        let source = Source::built_in();
        let v = source.to_json(&bundle);
        assert_eq!(v["kind"], "built_in");
        assert_eq!(v["seedling_version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(v["content_hash"], bundle.hash());
        assert_eq!(v["seedling_versions"], Value::Null);
        assert_eq!(v["metadata"], json!({}));
        assert_eq!(v.as_object().unwrap().len(), 5, "{v}");
        assert_eq!(Source::from_db(&source.to_db()).unwrap(), source);
    }

    // spec: RCK#resolution
    #[test]
    fn only_tagged_fetches_are_rechecked() {
        let tagged = Source::Fetched {
            reference: "ghcr.io/o/d:1".into(),
            digest: "sha256:a".into(),
        };
        let pinned = Source::Fetched {
            reference: "ghcr.io/o/d@sha256:a".into(),
            digest: "sha256:a".into(),
        };
        assert_eq!(tagged.recheckable_reference(), Some("ghcr.io/o/d:1"));
        assert_eq!(pinned.recheckable_reference(), None);
        assert_eq!(Source::unknown_push().recheckable_reference(), None);
        assert_eq!(Source::built_in().recheckable_reference(), None);
    }
}
