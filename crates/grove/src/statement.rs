//! What a node says over the signature of its identity key.

use std::{fmt, net::SocketAddr, ops::Deref, sync::Arc};

use aws_lc_rs::digest;
use minicbor::Decoder;
use rustls::SignatureScheme;
use snafu::Snafu;

use crate::{
    address::{Description, MAX_LEARNED, MAX_NAMES, MAX_OWN, NamedPort},
    cbor::{self, Encoding, Writer},
    fields::{Fields, decode_array, encode_addresses, encode_names},
    id::{NodeId, StatementId},
    key::{Algorithm, IdentityKey, PublicKey, Usage},
    secret::{SecretId, StealthSecret},
    trust::NodeType,
};

// spec: MWIR#signed-statements
const CONTEXT: &[u8] = b"bes.grove/1 statement\0";

// spec: MWIR#signed-statements
mod field {
    pub(super) const KIND: i64 = 1;
    pub(super) const SIGNER: i64 = 3;

    // spec: MWIR#mesh-key-statements
    pub(super) const COUNTER: i64 = 4;
    pub(super) const MESH_KEY: i64 = 5;
    pub(super) const MESH_ALGORITHMS: i64 = 6;
    pub(super) const IDENTITY_ALGORITHMS: i64 = 7;

    // spec: MWIR#stealth-secret-statements
    pub(super) const SECRET_NUMBER: i64 = 4;
    pub(super) const SECRET: i64 = 5;

    // spec: MWIR#announcements
    pub(super) const ANNOUNCEMENT_NUMBER: i64 = 4;
    pub(super) const ADDRESSES: i64 = 5;
    pub(super) const LATEST_NUMBER: i64 = 6;
    pub(super) const LATEST_ID: i64 = 7;
    pub(super) const DESCRIPTION: i64 = 8;
    pub(super) const LEARNED: i64 = 9;
    pub(super) const NAMES: i64 = 10;

    // spec: MWIR#membership-statements
    pub(super) const ADMITS: i64 = 4;
    pub(super) const REMOVES: i64 = 5;
    pub(super) const ENVIRONMENT: i64 = 6;
    pub(super) const NODE: i64 = 1;
    pub(super) const NODE_TYPE: i64 = 2;
    pub(super) const INVITED_BY: i64 = 3;
    pub(super) const REASON: i64 = 3;

    // spec: MWIR#secret-endings
    pub(super) const ENDED: i64 = 4;
}

// spec: MWIR#signed-statements
mod kind {
    pub(super) const MESH_KEY: u64 = 1;
    pub(super) const STEALTH_SECRET: u64 = 2;
    pub(super) const ANNOUNCEMENT: u64 = 3;
    pub(super) const MEMBERSHIP: u64 = 4;
    pub(super) const SECRET_ENDING: u64 = 5;
}

/// Why a statement is to be disregarded.
#[derive(Clone, Copy, Debug, Snafu, PartialEq, Eq)]
pub enum Invalid {
    #[snafu(display("not encoded as a statement is"))]
    Encoding,
    #[snafu(display("a field is missing, or is of the wrong type or length"))]
    Field,
    #[snafu(display("the key it came with is not its signer's"))]
    WrongKey,
    #[snafu(display("the signature does not verify"))]
    Signature,
}

/// Which mesh key a node secures its connections with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeshKeyStatement {
    pub counter: u64,
    pub key: PublicKey,
    /// Those accepted for mesh keys that are known here.
    pub mesh_algorithms: Vec<Algorithm>,
    /// Those accepted for identity keys that are known here.
    pub identity_algorithms: Vec<Algorithm>,
}

/// A new stealth secret for a mesh.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretStatement {
    pub number: u64,
    pub secret: StealthSecret,
}

/// Which of two announcements by a node is the later: the counter of its mesh
/// key statement, and then the count of its announcements since.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AnnouncementNumber {
    pub counter: u64,
    pub sequence: u64,
}

/// Where a node can be reached, and how far it has kept up with rotations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Announcement {
    pub number: AnnouncementNumber,
    pub addresses: Vec<SocketAddr>,
    /// Addresses that others have seen the node at, and it does not know as its
    /// own.
    pub learned: Vec<SocketAddr>,
    pub names: Vec<NamedPort>,
    pub description: Option<Description>,
    pub latest_secret: LatestSecret,
}

/// The latest stealth secret a node holds, without the secret itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LatestSecret {
    pub number: u64,
    pub id: SecretId,
}

/// What a node says of which nodes belong to its mesh.
// spec: MTRU#membership-statement
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Membership {
    pub admits: Vec<Admission>,
    pub removes: Vec<Removal>,
    /// Which of Canopy's environments the signer is of, where it is a Canopy
    /// node.
    // spec: MJN#canopy-nodes
    pub environment: Option<Environment>,
    /// Whether it admits a node of a type not known here, which is left out of
    /// `admits`.
    pub(crate) admits_others: bool,
}

impl Membership {
    /// That a node has left for good.
    // spec: MTRU#departure
    pub fn departure(node: NodeId, node_type: NodeType) -> Self {
        Self {
            removes: vec![Removal {
                node,
                node_type,
                reason: None,
            }],
            ..Self::default()
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.admits.is_empty() && self.removes.is_empty()
    }
}

/// That a node belongs to the mesh.
// spec: MTRU#admission
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Admission {
    pub node: NodeId,
    pub node_type: NodeType,
    /// The signer whose invite link it joined by, where that is another than the
    /// one that admits it.
    pub invited_by: Option<NodeId>,
}

impl Admission {
    pub fn new(node: NodeId, node_type: NodeType) -> Self {
        Self {
            node,
            node_type,
            invited_by: None,
        }
    }
}

/// That a node is not to be trusted.
// spec: MTRU#removal
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Removal {
    pub node: NodeId,
    /// What the signer of the statement knew it as.
    pub node_type: NodeType,
    /// Nothing for a member, or for a node that removes itself.
    pub reason: Option<Reason>,
}

/// Why a signer is removed.
// spec: MTRU#retired-and-revoked-signers
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Reason {
    // spec: MWIR#membership-statements
    /// Nobody else can have had its key, so what it did goes on counting.
    Retired = 1,
    Revoked = 2,
}

/// Which of Canopy's environments a mesh is of.
// spec: MJN#canopy-nodes
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Environment(Vec<u8>);

impl Environment {
    // spec: MWIR#membership-statements
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        (1..=64)
            .contains(&bytes.len())
            .then(|| Self(bytes.to_vec()))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Display for Environment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for Environment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Environment({self})")
    }
}

/// That former stealth secrets are no longer to be accepted.
// spec: MWIR#secret-endings
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretEnding {
    pub secrets: Vec<SecretId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    MeshKey(MeshKeyStatement),
    Secret(SecretStatement),
    Announcement(Announcement),
    Membership(Membership),
    SecretEnding(SecretEnding),
    /// A kind not known here, which is only to be passed on.
    // spec: MWIR#unknown-kinds
    Unknown,
}

/// What a statement comes to, without the bytes that show it to others.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    id: StatementId,
    signer: NodeId,
    content: Content,
    limited: bool,
}

impl Facts {
    // spec: MWIR#statement-id
    pub fn id(&self) -> StatementId {
        self.id
    }

    pub fn signer(&self) -> NodeId {
        self.signer
    }

    /// What the statement says, unless it is of a kind not known here or has a
    /// field that limits what it says in a way not known here. Such a statement
    /// is only to be passed on.
    // spec: MWIR#unknown-kinds
    // spec: MWIR#unknown-fields
    pub fn understood(&self) -> Option<&Content> {
        (!self.limited).then_some(&self.content)
    }

    /// What the statement says apart from any limit on it, for deciding which
    /// statements to keep. It is not to be acted on.
    // spec: MWIR#unknown-fields
    pub(crate) fn unlimited(&self) -> &Content {
        &self.content
    }

    /// Whether nodes decide from it whom they trust.
    pub(crate) fn is_membership(&self) -> bool {
        matches!(self.content, Content::Membership(_))
    }

    /// What a statement says of who belongs to the mesh, if it is to be acted
    /// on.
    // spec: MWIR#unknown-fields
    pub(crate) fn membership(&self) -> Option<&Membership> {
        match self.understood()? {
            Content::Membership(said) => Some(said),
            _ => None,
        }
    }

    pub(crate) fn announcement_number(&self) -> Option<AnnouncementNumber> {
        match &self.content {
            Content::Announcement(said) => Some(said.number),
            _ => None,
        }
    }

    /// Whether other statements can be judged by this one, so that it goes
    /// ahead of them.
    // spec: MWIR#statement-streams
    // spec: MWIR#secret-endings
    pub(crate) fn goes_first(&self) -> bool {
        self.is_membership() || matches!(self.content, Content::SecretEnding(_))
    }
}

/// A statement whose signature has been checked.
#[derive(Clone, PartialEq, Eq)]
pub struct Statement {
    encoded: Arc<[u8]>,
    facts: Arc<Facts>,
}

/// Leaves out the encoded statement, which for a stealth secret holds the
/// secret itself.
impl fmt::Debug for Statement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Statement").field(&self.facts).finish()
    }
}

impl Deref for Statement {
    type Target = Facts;

    fn deref(&self) -> &Facts {
        &self.facts
    }
}

impl Statement {
    pub fn sign(identity: &IdentityKey, content: Content) -> Self {
        let body = encode_body(identity.node_id(), &content);
        Self {
            encoded: sign_body(identity, &body).into(),
            facts: Arc::new(Facts {
                id: statement_id(&body),
                signer: identity.node_id(),
                content,
                limited: false,
            }),
        }
    }

    pub fn verify(encoded: &[u8], key: &PublicKey) -> Result<Self, Invalid> {
        Unverified::decode(encoded)?.verify(key)
    }

    /// The bytes that were received or first written, which are the ones to
    /// pass on.
    // spec: MWIR#signed-statements
    pub fn encoded(&self) -> &[u8] {
        &self.encoded
    }

    /// What it comes to, to keep without the rest.
    pub fn facts(&self) -> &Arc<Facts> {
        &self.facts
    }
}

/// A statement with the key to check it by, as statements are passed on and
/// kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signed {
    pub key: PublicKey,
    pub statement: Statement,
}

impl Signed {
    pub fn by(identity: &IdentityKey, content: Content) -> Self {
        Self {
            key: identity.public().clone(),
            statement: Statement::sign(identity, content),
        }
    }

    /// Names the statement, whoever's key came with it.
    pub fn id(&self) -> StatementId {
        self.statement.id()
    }

    pub fn encode(&self) -> Vec<u8> {
        encode_passed(Some(self.key.encoded()), self.statement.encoded())
    }

    pub fn decode(encoded: &[u8]) -> Result<Self, Invalid> {
        let (key, statement) = decode_passed(encoded).ok_or(Invalid::Encoding)?;
        let key = key
            .and_then(|key| PublicKey::decode(Usage::Identity, key).ok())
            .ok_or(Invalid::WrongKey)?;
        let statement = Statement::verify(statement, &key)?;
        Ok(Self { key, statement })
    }
}

/// A signer's key and its statement, as a statement stream and a node
/// certificate both hold them. A stream leaves the key out where it has already
/// had it.
// spec: MWIR#statement-streams
// spec: MWIR#node-certificates
pub(crate) fn encode_passed(key: Option<&[u8]>, statement: &[u8]) -> Vec<u8> {
    cbor::encode(|out| {
        out.array(2)?;
        match key {
            Some(key) => out.bytes(key)?,
            None => out.null()?,
        };
        out.writer_mut().extend_from_slice(statement);
        Ok(())
    })
}

/// Take apart what [`encode_passed`] makes. What is wrong inside the statement
/// is left for [`Unverified`] to find.
// spec: MWIR#statement-streams
pub(crate) fn decode_passed(encoded: &[u8]) -> Option<(Option<&[u8]>, &[u8])> {
    let mut decoder = Decoder::new(encoded);
    if !matches!(decoder.array(), Ok(Some(2))) {
        return None;
    }
    let key = match decoder.datatype().ok()? {
        minicbor::data::Type::Null => {
            decoder.null().ok()?;
            None
        }
        _ => Some(decoder.bytes().ok()?),
    };
    let statement = &encoded[decoder.position()..];
    // The head and key have to be in deterministic encoding too, which writing
    // them again shows.
    (encoded == encode_passed(key, statement)).then_some((key, statement))
}

/// A statement whose signature has yet to be checked.
pub(crate) struct Unverified<'a> {
    encoded: &'a [u8],
    body: &'a [u8],
    signature: &'a [u8],
    fields: Fields<'a>,
    signer: NodeId,
}

impl<'a> Unverified<'a> {
    pub(crate) fn decode(encoded: &'a [u8]) -> Result<Self, Invalid> {
        // spec: MWIR#signed-statements
        let Some((mut decoder, 2)) = cbor::array(encoded) else {
            return Err(Invalid::Encoding);
        };
        let body = decoder.bytes().map_err(|_| Invalid::Encoding)?;
        let signature = decoder.bytes().map_err(|_| Invalid::Encoding)?;
        let fields = Fields::decode(body)?;
        let signer = NodeId::from_bytes(fields.array(field::SIGNER)?);
        Ok(Self {
            encoded,
            body,
            signature,
            fields,
            signer,
        })
    }

    pub(crate) fn signer(&self) -> NodeId {
        self.signer
    }

    // spec: MWIR#signed-statements
    pub(crate) fn verify(self, key: &PublicKey) -> Result<Statement, Invalid> {
        if key.node_id() != self.signer {
            return Err(Invalid::WrongKey);
        }
        let content = self.fields.content()?;
        if !key.verifies(&[CONTEXT, self.body].concat(), self.signature) {
            return Err(Invalid::Signature);
        }
        // spec: MWIR#unknown-kinds
        // spec: MWIR#unknown-fields
        let limited = content == Content::Unknown
            || self.fields.is_limited()
            || matches!(content, Content::Membership(_)) && self.fields.names_limited()?;
        Ok(Statement {
            encoded: self.encoded.into(),
            facts: Arc::new(Facts {
                id: statement_id(self.body),
                signer: self.signer,
                content,
                limited,
            }),
        })
    }
}

/// What only a statement's body holds.
impl Fields<'_> {
    /// Whether an admission or a removal has a field that limits it.
    // spec: MWIR#membership-statements
    fn names_limited(&self) -> Result<bool, Invalid> {
        for named in self.maps(field::ADMITS)?.chain(self.maps(field::REMOVES)?) {
            if named?.is_limited() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    // spec: MWIR#membership-statements
    fn membership(&self) -> Result<Membership, Invalid> {
        let mut said = Membership {
            environment: self
                .has(field::ENVIRONMENT)
                .then(|| {
                    let bytes = self.bytes(field::ENVIRONMENT)?;
                    Environment::from_bytes(bytes).ok_or(Invalid::Field)
                })
                .transpose()?,
            ..Membership::default()
        };
        for admission in self.maps(field::ADMITS)? {
            let admission = admission?;
            let node = admission.node(field::NODE)?;
            let invited_by = admission
                .has(field::INVITED_BY)
                .then(|| admission.node(field::INVITED_BY))
                .transpose()?;
            match admission.node_type(field::NODE_TYPE)? {
                Some(node_type) => said.admits.push(Admission {
                    node,
                    node_type,
                    invited_by,
                }),
                None => said.admits_others = true,
            }
        }
        for removal in self.maps(field::REMOVES)? {
            let removal = removal?;
            let reason = removal
                .has(field::REASON)
                .then(|| removal.unsigned(field::REASON))
                .transpose()?;
            said.removes.push(Removal {
                node: removal.node(field::NODE)?,
                // A type not known here is no host's as far as this node can
                // tell, and it goes by the removal all the same.
                node_type: removal
                    .node_type(field::NODE_TYPE)?
                    .unwrap_or(NodeType::DEVICE_MEMBER),
                reason: reason.map(|reason| match reason == Reason::Retired as u64 {
                    true => Reason::Retired,
                    false => Reason::Revoked,
                }),
            });
        }
        Ok(said)
    }

    // spec: MWIR#announcements
    fn announcement_number(&self, field: i64) -> Result<AnnouncementNumber, Invalid> {
        let number = self.list(field, |item| item.u64().map_err(|_| Invalid::Field))?;
        let [counter, sequence] = number[..] else {
            return Err(Invalid::Field);
        };
        Ok(AnnouncementNumber { counter, sequence })
    }

    // spec: MWIR#algorithms
    fn algorithms(&self, field: i64) -> Result<Vec<Algorithm>, Invalid> {
        let schemes = self.list(field, |item| item.u64().map_err(|_| Invalid::Field))?;
        Ok(schemes
            .into_iter()
            .filter_map(|scheme| {
                Algorithm::from_scheme(SignatureScheme::from(u16::try_from(scheme).ok()?))
            })
            .collect())
    }

    fn content(&self) -> Result<Content, Invalid> {
        Ok(match self.unsigned(field::KIND)? {
            kind::MESH_KEY => Content::MeshKey(MeshKeyStatement {
                counter: self.unsigned(field::COUNTER)?,
                key: PublicKey::decode(Usage::Mesh, self.bytes(field::MESH_KEY)?)
                    .map_err(|_| Invalid::Field)?,
                mesh_algorithms: self.algorithms(field::MESH_ALGORITHMS)?,
                identity_algorithms: self.algorithms(field::IDENTITY_ALGORITHMS)?,
            }),
            kind::STEALTH_SECRET => Content::Secret(SecretStatement {
                number: self.unsigned(field::SECRET_NUMBER)?,
                secret: StealthSecret::from_bytes(self.array(field::SECRET)?),
            }),
            kind::ANNOUNCEMENT => Content::Announcement(Announcement {
                number: self.announcement_number(field::ANNOUNCEMENT_NUMBER)?,
                addresses: self.addresses(field::ADDRESSES, MAX_OWN)?,
                learned: self.addresses(field::LEARNED, MAX_LEARNED)?,
                names: self.names(field::NAMES, MAX_NAMES)?,
                description: self.description(field::DESCRIPTION),
                latest_secret: LatestSecret {
                    number: self.unsigned(field::LATEST_NUMBER)?,
                    id: SecretId::from_bytes(self.array(field::LATEST_ID)?),
                },
            }),
            kind::MEMBERSHIP => Content::Membership(self.membership()?),
            // spec: MWIR#secret-endings
            kind::SECRET_ENDING => Content::SecretEnding(SecretEnding {
                secrets: self.list(field::ENDED, |item| {
                    decode_array(item).map(SecretId::from_bytes)
                })?,
            }),
            // spec: MWIR#unknown-kinds
            _ => Content::Unknown,
        })
    }
}

// spec: MWIR#statement-id
fn statement_id(body: &[u8]) -> StatementId {
    let digest = digest::digest(&digest::SHA256, body);
    StatementId::from_bytes(digest.as_ref().try_into().expect("SHA-256 gives 32 bytes"))
}

// spec: MWIR#membership-statements
fn encode_admission(out: &mut Writer<'_>, said: &Admission) -> Encoding {
    out.map(2 + u64::from(said.invited_by.is_some()))?;
    out.i64(field::NODE)?.bytes(said.node.as_bytes())?;
    out.i64(field::NODE_TYPE)?.u64(said.node_type.number())?;
    if let Some(signer) = said.invited_by {
        out.i64(field::INVITED_BY)?.bytes(signer.as_bytes())?;
    }
    Ok(())
}

// spec: MWIR#membership-statements
fn encode_removal(out: &mut Writer<'_>, said: &Removal) -> Encoding {
    out.map(2 + u64::from(said.reason.is_some()))?;
    out.i64(field::NODE)?.bytes(said.node.as_bytes())?;
    out.i64(field::NODE_TYPE)?.u64(said.node_type.number())?;
    if let Some(reason) = said.reason {
        out.i64(field::REASON)?.u64(reason as u64)?;
    }
    Ok(())
}

// spec: MWIR#signed-statements
fn encode_body(signer: NodeId, content: &Content) -> Vec<u8> {
    let (kind, own_fields) = match content {
        Content::MeshKey(_) => (kind::MESH_KEY, 4),
        Content::Secret(_) => (kind::STEALTH_SECRET, 2),
        Content::Announcement(said) => (
            kind::ANNOUNCEMENT,
            6 + u64::from(said.description.is_some()),
        ),
        Content::Membership(said) => (kind::MEMBERSHIP, 2 + u64::from(said.environment.is_some())),
        Content::SecretEnding(_) => (kind::SECRET_ENDING, 1),
        Content::Unknown => unreachable!("a node signs no kind that it does not know"),
    };
    cbor::encode(|out| {
        out.map(2 + own_fields)?;
        out.i64(field::KIND)?.u64(kind)?;
        out.i64(field::SIGNER)?.bytes(signer.as_bytes())?;
        match content {
            Content::MeshKey(said) => {
                out.i64(field::COUNTER)?.u64(said.counter)?;
                out.i64(field::MESH_KEY)?.bytes(said.key.encoded())?;
                for (field, algorithms) in [
                    (field::MESH_ALGORITHMS, &said.mesh_algorithms),
                    (field::IDENTITY_ALGORITHMS, &said.identity_algorithms),
                ] {
                    out.i64(field)?.array(algorithms.len() as u64)?;
                    for algorithm in algorithms {
                        out.u16(algorithm.scheme().into())?;
                    }
                }
            }
            Content::Secret(said) => {
                out.i64(field::SECRET_NUMBER)?.u64(said.number)?;
                out.i64(field::SECRET)?.bytes(said.secret.as_bytes())?;
            }
            Content::Announcement(said) => {
                out.i64(field::ANNOUNCEMENT_NUMBER)?.array(2)?;
                out.u64(said.number.counter)?.u64(said.number.sequence)?;
                encode_addresses(out.i64(field::ADDRESSES)?, &said.addresses)?;
                out.i64(field::LATEST_NUMBER)?
                    .u64(said.latest_secret.number)?;
                out.i64(field::LATEST_ID)?
                    .bytes(said.latest_secret.id.as_bytes())?;
                if let Some(description) = &said.description {
                    out.i64(field::DESCRIPTION)?.str(description.as_str())?;
                }
                encode_addresses(out.i64(field::LEARNED)?, &said.learned)?;
                encode_names(out.i64(field::NAMES)?, &said.names)?;
            }
            Content::Membership(said) => {
                out.i64(field::ADMITS)?.array(said.admits.len() as u64)?;
                for admission in &said.admits {
                    encode_admission(out, admission)?;
                }
                out.i64(field::REMOVES)?.array(said.removes.len() as u64)?;
                for removal in &said.removes {
                    encode_removal(out, removal)?;
                }
                if let Some(environment) = &said.environment {
                    out.i64(field::ENVIRONMENT)?.bytes(environment.as_bytes())?;
                }
            }
            Content::SecretEnding(said) => {
                out.i64(field::ENDED)?.array(said.secrets.len() as u64)?;
                for secret in &said.secrets {
                    out.bytes(secret.as_bytes())?;
                }
            }
            Content::Unknown => {}
        }
        Ok(())
    })
}

/// Sign a body as it is, whatever is in it.
// spec: MWIR#signed-statements
pub(crate) fn sign_body(identity: &IdentityKey, body: &[u8]) -> Vec<u8> {
    let signature = identity.sign(&[CONTEXT, body].concat());
    cbor::encode(|out| {
        out.array(2)?.bytes(body)?.bytes(&signature)?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key::MeshKey;

    fn identity() -> IdentityKey {
        IdentityKey::from_seed(&[1; 32])
    }

    fn contents() -> [Content; 6] {
        [
            Content::MeshKey(MeshKeyStatement {
                counter: 70_000,
                key: MeshKey::generate(Algorithm::EcdsaP384).public,
                mesh_algorithms: vec![Algorithm::EcdsaP384],
                identity_algorithms: vec![Algorithm::MlDsa65],
            }),
            Content::Secret(SecretStatement {
                number: 1,
                secret: StealthSecret::from_bytes([3; 32]),
            }),
            Content::Announcement(Announcement {
                number: AnnouncementNumber {
                    counter: 70_000,
                    sequence: 2,
                },
                addresses: vec![
                    "10.1.2.3:6374".parse().unwrap(),
                    "[2001:db8::1]:6374".parse().unwrap(),
                ],
                learned: vec!["192.0.2.1:6374".parse().unwrap()],
                names: vec![NamedPort {
                    name: "central.example.org".parse().unwrap(),
                    port: 7000,
                }],
                description: Some("Central, Suva".parse().unwrap()),
                latest_secret: LatestSecret {
                    number: 1,
                    id: SecretId::from_bytes([9; 16]),
                },
            }),
            Content::Membership(Membership {
                admits: vec![
                    Admission {
                        node: NodeId::from_bytes([7; 32]),
                        node_type: NodeType::HOST_SIGNER,
                        invited_by: None,
                    },
                    Admission {
                        node: NodeId::from_bytes([8; 32]),
                        node_type: NodeType::DEVICE_MEMBER,
                        invited_by: Some(NodeId::from_bytes([9; 32])),
                    },
                ],
                removes: vec![
                    Removal {
                        node: NodeId::from_bytes([1; 32]),
                        node_type: NodeType::DEVICE_SIGNER,
                        reason: Some(Reason::Retired),
                    },
                    Removal {
                        node: NodeId::from_bytes([2; 32]),
                        node_type: NodeType::HOST_SIGNER,
                        reason: Some(Reason::Revoked),
                    },
                    Removal {
                        node: NodeId::from_bytes([3; 32]),
                        node_type: NodeType::HOST_MEMBER,
                        reason: None,
                    },
                ],
                environment: Environment::from_bytes(&[4; 16]),
                admits_others: false,
            }),
            Content::Membership(Membership::departure(
                identity().node_id(),
                NodeType::HOST_SIGNER,
            )),
            Content::SecretEnding(SecretEnding {
                secrets: vec![SecretId::from_bytes([9; 16])],
            }),
        ]
    }

    // spec: MWIR#signed-statements
    // spec: MWIR#mesh-key-statements
    // spec: MWIR#stealth-secret-statements
    // spec: MWIR#announcements
    // spec: MWIR#membership-statements
    // spec: MWIR#secret-endings
    #[test]
    fn a_statement_reads_back_as_it_was_signed() {
        let identity = identity();
        for content in contents() {
            let signed = Statement::sign(&identity, content.clone());
            let read = Statement::verify(signed.encoded(), identity.public()).unwrap();
            assert_eq!(read, signed);
            assert_eq!(read.signer(), identity.node_id());
            assert_eq!(read.understood(), Some(&content));
        }
    }

    // The ID of each is the hash of everything it says. That of a mesh key is
    // left out, being another each time.
    // spec: MWIR#signed-statements
    // spec: MWIR#statement-id
    #[test]
    fn what_is_said_is_written_in_the_same_bytes_as_ever() {
        let identity = identity();
        let said = contents().into_iter().skip(1);
        let ids: Vec<_> = said
            .map(|content| Statement::sign(&identity, content).id().to_string())
            .collect();
        assert_eq!(
            ids,
            [
                "feb9eaecee95a2fe5719646d6300dcb018b19a59d27c4fbc39952fddd05ef764",
                "97b96b7aefefb94a5ec6afdf03b0b523cd8868e5b62982b0a99f459ba02a1b6f",
                "3b23aff9f3355ed9181ff0397624a0515d65e5f52419f9308c8483498f962a49",
                "8cbe47fcf17ac3514a5e0fc290faaad7753afb28f0ef20a30d49f5ec7f6c23c8",
                "37ddfbf0aa1e1e9879842a3f310d2746c186841207689fb6c9ed35ab237d75fd",
            ]
        );
    }

    // spec: MWIR#signed-statements
    #[test]
    fn a_statement_altered_anywhere_is_disregarded() {
        let identity = identity();
        let signed = Statement::sign(&identity, contents()[1].clone());
        for byte in 0..signed.encoded().len() {
            let mut altered = signed.encoded().to_vec();
            altered[byte] ^= 1;
            assert!(Statement::verify(&altered, identity.public()).is_err());
        }
        let cut = &signed.encoded()[..signed.encoded().len() - 1];
        assert_eq!(
            Statement::verify(cut, identity.public()),
            Err(Invalid::Encoding)
        );
    }

    // spec: MWIR#signed-statements
    #[test]
    fn a_statement_is_checked_with_its_signers_key_only() {
        let signed = Statement::sign(&identity(), contents()[1].clone());
        let other = IdentityKey::from_seed(&[2; 32]);
        assert_eq!(
            Statement::verify(signed.encoded(), other.public()),
            Err(Invalid::WrongKey)
        );
    }

    /// A stealth secret statement with one field left out or replaced, and
    /// others added after it.
    fn odd(
        skip: Option<i64>,
        extra: u64,
        more: impl FnOnce(&mut Writer<'_>) -> Encoding,
    ) -> Result<Statement, Invalid> {
        let identity = identity();
        let fields: [(i64, Vec<u8>); 4] = [
            (1, cbor::encode(|out| out.u64(2).map(drop))),
            (
                3,
                cbor::encode(|out| out.bytes(identity.node_id().as_bytes()).map(drop)),
            ),
            (4, cbor::encode(|out| out.u64(1).map(drop))),
            (5, cbor::encode(|out| out.bytes(&[3; 32]).map(drop))),
        ];
        let kept = fields.iter().filter(|(key, _)| Some(*key) != skip);
        let mut body = cbor::encode(|out| out.map(kept.clone().count() as u64 + extra).map(drop));
        for (key, value) in kept {
            body.extend(cbor::encode(|out| out.i64(*key).map(drop)));
            body.extend(value);
        }
        body.extend(cbor::encode(more));
        Statement::verify(&sign_body(&identity, &body), identity.public())
    }

    // spec: MWIR#unknown-fields
    #[test]
    fn a_field_not_known_here_is_ignored_or_makes_a_limit_by_its_sign() {
        let plain = odd(None, 0, |_| Ok(())).unwrap();
        assert!(plain.understood().is_some());

        let added = odd(None, 1, |out| {
            out.i64(100)?.array(1)?.map(1)?.str("a")?.f64(0.5)?;
            Ok(())
        });
        // Half has a shorter form than the eight bytes just written.
        assert_eq!(added, Err(Invalid::Encoding));

        let added = odd(None, 1, |out| {
            out.i64(100)?.array(1)?.map(1)?.str("a")?.bool(true)?;
            Ok(())
        })
        .unwrap();
        assert_eq!(added.understood(), plain.understood());

        let limited = odd(None, 1, |out| out.i64(-1)?.bool(true).map(drop)).unwrap();
        assert_eq!(limited.understood(), None);
        assert_eq!(limited.unlimited(), plain.unlimited());
    }

    // spec: MWIR#signed-statements
    #[test]
    fn a_statement_without_a_field_it_needs_is_disregarded() {
        for field in [1, 3, 4, 5] {
            assert_eq!(
                odd(Some(field), 0, |_| Ok(())),
                Err(Invalid::Field),
                "{field}"
            );
        }
        // A secret of the wrong length, and one of the wrong type.
        for wrong in [
            cbor::encode(|out| out.i64(5)?.bytes(&[3; 31]).map(drop)),
            cbor::encode(|out| out.i64(5)?.u64(3).map(drop)),
        ] {
            assert_eq!(
                odd(Some(5), 1, |out| {
                    out.writer_mut().extend_from_slice(&wrong);
                    Ok(())
                }),
                Err(Invalid::Field)
            );
        }
    }

    /// A statement with these fields after the two that every kind has.
    fn made(
        kind: u64,
        fields: u64,
        more: impl FnOnce(&mut Writer<'_>) -> Encoding,
    ) -> Result<Statement, Invalid> {
        let identity = identity();
        let body = cbor::encode(|out| {
            out.map(2 + fields)?;
            out.i64(1)?.u64(kind)?;
            out.i64(3)?.bytes(identity.node_id().as_bytes())?;
            more(out)
        });
        Statement::verify(&sign_body(&identity, &body), identity.public())
    }

    // spec: MWIR#unknown-kinds
    #[test]
    fn a_kind_not_known_here_can_only_be_passed_on() {
        let statement = made(99, 0, |_| Ok(())).unwrap();
        assert_eq!(statement.understood(), None);
        assert_eq!(statement.unlimited(), &Content::Unknown);
    }

    /// A membership statement with one admission and one removal, each with a
    /// field more.
    fn admitting(node_type: u64, reason: u64, more: [i64; 2]) -> Result<Statement, Invalid> {
        made(4, 2, |out| {
            out.i64(4)?.array(1)?.map(3)?;
            out.i64(1)?.bytes(&[7; 32])?.i64(2)?.u64(node_type)?;
            out.i64(more[0])?.bytes(&[9; 32])?;
            out.i64(5)?.array(1)?.map(4)?;
            out.i64(1)?.bytes(&[8; 32])?.i64(2)?.u64(3)?;
            out.i64(3)?.u64(reason)?.i64(more[1])?.u64(0)?;
            Ok(())
        })
    }

    // spec: MWIR#membership-statements
    #[test]
    fn what_is_not_known_here_of_a_node_leaves_the_rest_or_limits_it_all() {
        let said = |statement: Result<Statement, Invalid>| match statement.unwrap().unlimited() {
            Content::Membership(said) => said.clone(),
            other => panic!("a membership statement, not {other:?}"),
        };

        let known = said(admitting(4, 1, [50, 50]));
        assert_eq!(known.admits.len(), 1);
        assert_eq!(known.removes[0].reason, Some(Reason::Retired));

        let other_type = admitting(9, 1, [50, 50]);
        assert!(other_type.as_ref().unwrap().understood().is_some());
        let other_type = said(other_type);
        assert!(other_type.admits.is_empty() && other_type.admits_others);
        assert_eq!(other_type.removes, known.removes);

        let other_reason = said(admitting(4, 9, [50, 50]));
        assert_eq!(other_reason.removes[0].reason, Some(Reason::Revoked));

        for limited in [[-1, 50], [50, -1]] {
            assert_eq!(admitting(4, 1, limited).unwrap().understood(), None);
        }
    }

    // spec: MWIR#membership-statements
    #[test]
    fn an_environment_that_is_empty_or_too_long_has_the_statement_disregarded() {
        let of = |bytes: &[u8]| {
            made(4, 3, |out| {
                out.i64(4)?.array(0)?.i64(5)?.array(0)?;
                out.i64(6)?.bytes(bytes).map(drop)
            })
        };
        assert!(of(&[1; 64]).is_ok());
        for bytes in [&[][..], &[1; 65]] {
            assert_eq!(of(bytes), Err(Invalid::Field));
        }
    }

    fn announced(
        fields: u64,
        more: impl FnOnce(&mut Writer<'_>) -> Encoding,
    ) -> Result<Announcement, Invalid> {
        announced_at(0, fields, more)
    }

    /// An announcement of so many addresses of the node's own.
    fn announced_at(
        addresses: u8,
        fields: u64,
        more: impl FnOnce(&mut Writer<'_>) -> Encoding,
    ) -> Result<Announcement, Invalid> {
        made(3, 4 + fields, |out| {
            out.i64(4)?.array(2)?.u64(1)?.u64(2)?;
            out.i64(5)?.array(addresses.into())?;
            for last in 0..addresses {
                out.array(2)?.bytes(&[198, 51, 100, last])?.u16(6374)?;
            }
            out.i64(6)?.u64(0)?;
            out.i64(7)?.bytes(&[9; 16])?;
            more(out)
        })
        .map(|statement| match statement.understood() {
            Some(Content::Announcement(said)) => said.clone(),
            other => panic!("an announcement, not {other:?}"),
        })
    }

    // spec: MWIR#announcements
    #[test]
    fn what_an_announcement_gives_wrongly_is_left_out_of_it() {
        let empty = |out: &mut Writer<'_>| {
            out.i64(9)?.array(0)?;
            out.i64(10)?.array(0)?;
            Ok(())
        };
        assert!(announced(2, empty).unwrap().addresses.is_empty());
        let first: Vec<_> = (0..16)
            .map(|last| SocketAddr::from(([198, 51, 100, last], 6374)))
            .collect();
        for many in [16, 17, 200] {
            assert_eq!(announced_at(many, 2, empty).unwrap().addresses, first);
        }
        for bad in ["", "two\nlines", &"a".repeat(65)] {
            let said = announced(3, |out| {
                out.i64(8)?.str(bad)?;
                empty(out)
            });
            assert_eq!(said.unwrap().description, None, "{bad:?}");
        }

        let said = announced(2, |out| {
            out.i64(9)?.array(9)?;
            for last in 0..9 {
                out.array(2)?.bytes(&[192, 0, 2, last])?.u16(6374)?;
            }
            out.i64(10)?.array(10)?;
            for name in ["a", "not a name", "b", "c", "d", "e", "f", "g", "h", "i"] {
                out.array(2)?.str(name)?.u16(6374)?;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(said.learned.len(), 8);
        let names: Vec<_> = said.names.iter().map(|named| named.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "c", "d", "e", "f", "g"]);

        assert_eq!(announced(0, |_| Ok(())), Err(Invalid::Field));
    }

    // spec: MWIR#algorithms
    #[test]
    fn an_algorithm_not_known_here_is_left_out() {
        let identity = identity();
        let key = MeshKey::generate(Algorithm::EcdsaP384).public;
        let body = cbor::encode(|out| {
            out.map(6)?;
            out.i64(1)?.u64(1)?;
            out.i64(3)?.bytes(identity.node_id().as_bytes())?;
            out.i64(4)?.u64(1)?;
            out.i64(5)?.bytes(key.encoded())?;
            out.i64(6)?
                .array(3)?
                .u64(0xfe01)?
                .u64(0x0503)?
                .u64(1 << 40)?;
            out.i64(7)?.array(1)?.u64(0x0905)?;
            Ok(())
        });
        let statement = Statement::verify(&sign_body(&identity, &body), identity.public()).unwrap();
        let Some(Content::MeshKey(said)) = statement.understood() else {
            panic!("a mesh key statement");
        };
        assert_eq!(said.mesh_algorithms, [Algorithm::EcdsaP384]);
        assert_eq!(said.identity_algorithms, [Algorithm::MlDsa65]);
    }

    /// A stealth secret never appears in debug output, however it is wrapped.
    #[test]
    fn a_secret_statement_shows_nothing_of_its_secret() {
        let identity = IdentityKey::from_seed(&[1; 32]);
        let secret = StealthSecret::from_bytes([0xab; 32]);
        let signed = Signed::by(
            &identity,
            Content::Secret(SecretStatement { number: 1, secret }),
        );
        let shown = format!("{signed:?}");
        assert!(shown.contains("StealthSecret(..)"), "{shown}");
        assert!(!shown.contains("171, 171"), "{shown}");
        assert!(!shown.contains("abababab"), "{shown}");
    }
}
