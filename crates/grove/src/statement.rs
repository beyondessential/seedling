//! What a node says over the signature of its identity key.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    fmt,
    net::SocketAddr,
    ops::Deref,
    sync::Arc,
};

use aws_lc_rs::digest;
use minicbor::Decoder;
use rustls::SignatureScheme;
use snafu::Snafu;

use crate::{
    address::{Description, MAX_LEARNED, MAX_NAMES, MAX_OWN, NamedPort},
    cbor::{self, Encoding, Writer},
    fields::{Encoded, Fields, Unread, decode_array, encode_addresses, encode_names},
    id::{NodeId, StatementId},
    key::{Algorithm, IdentityKey, PublicKey, SignerKey, Usage, is_of_unknown_algorithm},
    secret::{SecretId, StealthSecret},
    trust::{GivenType, NodeType},
};

// spec: MWIR#signed-statements
const CONTEXT: &[u8] = b"bes.grove/1 statement\0";

/// The longest that a statement can be.
// spec: MWIR#signed-statements
const MAX_STATEMENT: usize = 1_000_000;

/// The most nodes that a membership statement is to admit and remove in all. Some
/// nodes keep none that names more.
// spec: MWIR#membership-statements
// spec: MWIR#kept-membership-statements
pub(crate) const MAX_NAMED: usize = 64;

/// The longest that a membership statement is to be, and the longest statement to
/// keep that any limit on how many to keep counts.
// spec: MWIR#membership-statements
// spec: MWIR#kept-membership-statements
// spec: MWIR#unknown-kinds
pub(crate) const MAX_LIMITED_LEN: usize = 65_536;

/// How long what several items of a statement come to can be, which leaves room
/// for the signature and for everything around them.
const MAX_ITEMS: usize = MAX_LIMITED_LEN - 8_192;

/// The most that the fields of a removal which aren't known here can come to,
/// for a node to sign them over.
// spec: MWIR#membership-statements
const MAX_UNKNOWN_FIELDS: usize = 1_024;

// spec: MWIR#signed-statements
mod field {
    pub(super) const KIND: i64 = 1;
    pub(super) const SIGNER: i64 = 3;

    // spec: MWIR#unknown-kinds
    pub(super) const HOLDING: i64 = 2;
    pub(super) const ABOUT: i64 = 1;
    pub(super) const NUMBER: i64 = 2;
    pub(super) const DEVICE_NEED_NOT: i64 = 3;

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
    pub(super) const LAST_KNOWN: u64 = SECRET_ENDING;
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
    #[snafu(display("its signer's key is of an algorithm not known here"))]
    Algorithm,
    #[snafu(display("the signature does not verify"))]
    Signature,
    #[snafu(display("it is limited in a way not known here"))]
    Limited,
    #[snafu(display("it is about a key of an algorithm not known here"))]
    OtherAlgorithm,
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
    /// The admissions that can't be gone by here, for something in them or beside
    /// them that isn't known.
    pub(crate) unread: Vec<UnreadAdmission>,
}

/// An admission that a node disregards only for what it doesn't know.
// spec: MWIR#membership-statements
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UnreadAdmission {
    pub(crate) node: NodeId,
    pub(crate) node_type: GivenType,
}

impl Membership {
    /// That a node has left for good.
    // spec: MTRU#departure
    pub fn departure(node: NodeId, node_type: NodeType) -> Self {
        Self {
            removes: vec![Removal::new(node, node_type)],
            ..Self::default()
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.admits.is_empty() && self.removes.is_empty()
    }

    /// Every node that it admits, whether or not that can be gone by.
    pub(crate) fn all_admitted(&self) -> impl Iterator<Item = (NodeId, GivenType)> {
        let admits = self.admits.iter();
        let admits = admits.map(|said| (said.node, said.node_type.into()));
        admits.chain(self.unread.iter().map(|said| (said.node, said.node_type)))
    }

    /// What to sign to say this and then the removals in `last`, in as few
    /// statements as can hold it. None of them removes a node twice, and no
    /// other comes after the first of those in `last` but the rest of them.
    /// Whoever has only the first of them trusts nobody whom a signer that they
    /// remove had removed.
    // spec: MWIR#membership-statements
    // spec: MSHM#removing-a-node
    pub(crate) fn in_parts(self, last: Vec<Removal>) -> Vec<Self> {
        self.in_parts_of(MAX_ITEMS, last)
    }

    fn in_parts_of(self, most: usize, last: Vec<Removal>) -> Vec<Self> {
        enum Item {
            Admits(Admission),
            Removes(Removal),
        }

        let environment = self.environment;
        let empty = || Self {
            environment: environment.clone(),
            ..Self::default()
        };
        // The second removal of a node waits until the first of every other.
        let mut times = BTreeMap::new();
        let mut removes: Vec<_> = self
            .removes
            .into_iter()
            .map(|removal| {
                let times = times.entry(removal.node).or_insert(0usize);
                *times += 1;
                (*times, removal)
            })
            .collect();
        // Whatever a signer had removed is trusted again once the signer isn't, unless
        // another has removed it too.
        // spec: MTRU#taking-over
        removes.sort_by_key(|(times, removal)| {
            let known = removal.node_type.known();
            let is_signer = removal.reason.is_some() || known.is_some_and(|known| known.signer);
            (*times, is_signer, removal.node_type.is_host())
        });

        let admits = self.admits.into_iter().map(|admission| {
            let len = cbor::encode(|out| encode_admission(out, &admission)).len();
            (len, Item::Admits(admission))
        });
        let removes = removes.into_iter().map(|(_, removal)| removal).chain(last);
        let removes = removes.map(|removal| {
            let len = cbor::encode(|out| encode_removal(out, &removal)).len();
            (len, Item::Removes(removal))
        });
        let mut parts = Vec::new();
        let (mut size, mut named) = (0, 0);
        let (mut removed, mut part) = (BTreeSet::new(), empty());
        for (len, item) in admits.chain(removes) {
            let is_twice =
                matches!(&item, Item::Removes(removal) if removed.contains(&removal.node));
            let is_full = named == MAX_NAMED || size + len > most && named > 0;
            if is_full || is_twice {
                parts.push(std::mem::replace(&mut part, empty()));
                (size, named) = (0, 0);
                removed.clear();
            }
            size += len;
            named += 1;
            match item {
                Item::Admits(admission) => part.admits.push(admission),
                Item::Removes(removal) => {
                    removed.insert(removal.node);
                    part.removes.push(removal);
                }
            }
        }
        parts.push(part);
        parts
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
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Removal {
    pub node: NodeId,
    /// What the signer of the statement knew it as.
    pub node_type: GivenType,
    /// Nothing for a member, or for a node that removes itself.
    pub reason: Option<Reason>,
    pub unknown: UnknownFields,
}

impl Removal {
    pub fn new(node: NodeId, node_type: impl Into<GivenType>) -> Self {
        Self {
            node,
            node_type: node_type.into(),
            reason: None,
            unknown: UnknownFields::default(),
        }
    }
}

/// What a removal says that isn't known here, for a node to say the same where
/// it makes the removal its own.
// spec: MWIR#membership-statements
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UnknownFields(Arc<Encoded>);

impl UnknownFields {
    #[cfg(test)]
    pub(crate) fn made(key: &[u8], held: &[u8]) -> Self {
        Self(Arc::new(BTreeMap::from([(key.into(), held.into())])))
    }

    /// Nothing where there is too much to sign over.
    fn of(removal: &Fields<'_>) -> Self {
        let others = removal.others(&[field::NODE, field::NODE_TYPE, field::REASON]);
        let len: usize = others
            .iter()
            .map(|(key, held)| key.len() + held.len())
            .sum();
        match len <= MAX_UNKNOWN_FIELDS {
            true => Self(Arc::new(others)),
            false => Self::default(),
        }
    }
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
    /// One that is kept for its [counter](crate::state::Kind::MeshKey), and of which no
    /// more than that can be gone by.
    // spec: MIDN#counters
    UnreadMeshKey(u64),
    Secret(SecretStatement),
    Announcement(Announcement),
    /// One that is limited, and of which only the number can be read.
    // spec: MWIR#unknown-kinds
    UnreadAnnouncement(AnnouncementNumber),
    Membership(Membership),
    SecretEnding(SecretEnding),
    /// One that is only to be kept and passed on.
    Unknown(Unknown),
}

/// A statement of a kind not known here, or one to be taken for such.
// spec: MWIR#unknown-kinds
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unknown {
    pub(crate) kind: u64,
    /// Nothing where it has no number, and so takes the place of no other.
    pub(crate) latest_of: Option<(Line, AnnouncementNumber)>,
}

/// The statements of an unknown kind by one signer about one thing, of which only
/// the latest is kept. They are in the order of their digest, which stands for all
/// three here, since what they are about can be long.
// spec: MWIR#unknown-kinds
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Line([u8; 32]);

impl Line {
    fn of(signer: NodeId, kind: u64, about: &[u8]) -> Self {
        let kind = cbor::encode(|out| out.u64(kind).map(drop));
        let joined = [signer.as_bytes(), &*kind, about].concat();
        let digest = digest::digest(&digest::SHA256, &joined);
        Self(digest.as_ref().try_into().expect("SHA-256 gives 32 bytes"))
    }

    pub(crate) fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// What a statement says of how to hold it.
// spec: MWIR#unknown-kinds
#[derive(Default)]
struct Holding<'a> {
    /// Empty where its signer has only one of the kind to say.
    about: &'a [u8],
    number: Option<AnnouncementNumber>,
    device_need_not: bool,
}

/// What a statement comes to, without the bytes that show it to others.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    id: StatementId,
    signer: NodeId,
    content: Content,
    limited: bool,
    len: usize,
    named: usize,
    concerns: Box<[NodeId]>,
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
    pub(crate) fn regardless_of_limits(&self) -> &Content {
        &self.content
    }

    /// Whether it states a stealth secret in a way that can't be read here.
    // spec: MWIR#unknown-kinds
    pub(crate) fn is_unread_secret(&self) -> bool {
        matches!(&self.content, Content::Unknown(said) if said.kind == kind::STEALTH_SECRET)
    }

    /// Whether nodes decide from it whom they trust.
    pub(crate) fn is_membership(&self) -> bool {
        matches!(self.content, Content::Membership(_))
    }

    /// How many bytes the whole of the statement is.
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// How many nodes it admits and removes, those that can't be read among them.
    // spec: MWIR#kept-membership-statements
    pub(crate) fn named(&self) -> usize {
        self.named
    }

    /// The nodes that it is about, where a device that is none of them need not
    /// hold it. There are none where every node is to.
    // spec: MWIR#held-statements
    pub(crate) fn concerns(&self) -> &[NodeId] {
        &self.concerns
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
            Content::UnreadAnnouncement(number) => Some(*number),
            _ => None,
        }
    }

    /// Which others of an unknown kind it takes the place of, or has its place
    /// taken by. Nothing where it has no number.
    // spec: MWIR#unknown-kinds
    pub(crate) fn line(&self) -> Option<Line> {
        match &self.content {
            Content::Unknown(said) => said.latest_of.map(|(line, _)| line),
            _ => None,
        }
    }

    /// What puts it ahead of another that it would take the place of, which is
    /// by its number, and by its ID where the two have the same.
    // spec: MWIR#announcements
    // spec: MWIR#unknown-kinds
    pub(crate) fn rank(&self) -> Option<(AnnouncementNumber, Reverse<StatementId>)> {
        let number = match &self.content {
            Content::Announcement(said) => said.number,
            Content::UnreadAnnouncement(number) => *number,
            Content::Unknown(said) => said.latest_of?.1,
            _ => return None,
        };
        Some((number, Reverse(self.id)))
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
        let encoded = sign_body(identity, &encode_body(identity.node_id(), &content));
        let signed = Unverified::decode(&encoded).expect("a node can read what it writes");
        signed.holding(content)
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
    pub key: SignerKey,
    pub statement: Statement,
}

impl Signed {
    pub fn by(identity: &IdentityKey, content: Content) -> Self {
        Self {
            key: identity.public().clone().into(),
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
        let key = key.and_then(SignerKey::decode).ok_or(Invalid::WrongKey)?;
        Unverified::decode(statement)?.signed_by(&key)
    }

    /// Decode the mesh key statement with the highest counter seen from a peer.
    /// One that this version disregards still has that counter, and is still
    /// what the peer is to be handed where it presents a lower one.
    // spec: MIDN#counters
    pub(crate) fn decode_seen(encoded: &[u8]) -> Result<Self, Invalid> {
        let why = match Self::decode(encoded) {
            Err(why) => why,
            read => return read,
        };
        let (key, statement) = decode_passed(encoded).ok_or(why)?;
        let Some(SignerKey::Known(key)) = key.and_then(SignerKey::decode) else {
            return Err(why);
        };
        let statement = Unverified::decode(statement)?;
        let counter = statement.counter(&key).ok_or(why)?;
        Ok(Self {
            key: key.into(),
            statement: statement.holding(Content::UnreadMeshKey(counter)),
        })
    }

    /// Which statement this is and whose it says it is, whether or not it is
    /// one to disregard. Nothing where it isn't in the form that
    /// [`encode`](Self::encode) gives.
    pub(crate) fn named_in(encoded: &[u8]) -> Option<(StatementId, NodeId)> {
        let (_, statement) = decode_passed(encoded)?;
        let statement = Unverified::decode(statement).ok()?;
        Some((statement.id(), statement.signer))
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
// spec: MWIR#node-certificates
pub(crate) fn decode_passed(encoded: &[u8]) -> Option<(Option<&[u8]>, &[u8])> {
    let items = cbor::items(encoded)?;
    (items.len() == 2).then(|| decode_begun(&items)).flatten()
}

/// The same of an array on a statement stream, which can go on after the two.
// spec: MWIR#statement-streams
pub(crate) fn decode_streamed(encoded: &[u8]) -> Option<(Option<&[u8]>, &[u8])> {
    decode_begun(&cbor::items(encoded)?)
}

fn decode_begun<'a>(items: &[&'a [u8]]) -> Option<(Option<&'a [u8]>, &'a [u8])> {
    let [key, statement, ..] = *items else {
        return None;
    };
    let mut decoder = Decoder::new(key);
    let key = match decoder.datatype().ok()? {
        minicbor::data::Type::Null => None,
        _ => Some(decoder.bytes().ok()?),
    };
    Some((key, statement))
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
        if encoded.len() > MAX_STATEMENT {
            return Err(Invalid::Encoding);
        }
        let Some((mut decoder, 2)) = cbor::array(encoded) else {
            return Err(Invalid::Encoding);
        };
        let body = decoder.bytes().map_err(|_| Invalid::Encoding)?;
        let signature = decoder.bytes().map_err(|_| Invalid::Encoding)?;
        let fields = Fields::decode_even_limited(body)?;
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

    // spec: MWIR#statement-id
    // spec: MWIR#keys-and-identifiers
    fn id(&self) -> StatementId {
        let digest = digest::digest(&digest::SHA256, &[self.body, self.signature].concat());
        StatementId::from_bytes(digest.as_ref().try_into().expect("SHA-256 gives 32 bytes"))
    }

    // spec: MWIR#signed-statements
    pub(crate) fn verify(self, key: &PublicKey) -> Result<Statement, Invalid> {
        if key.node_id() != self.signer {
            return Err(Invalid::WrongKey);
        }
        // What is made of one that can't be read depends on its being the signer's.
        self.check(key)?;
        let content = self.fields.content(self.signer)?;
        Ok(self.holding(content))
    }

    fn check(&self, key: &PublicKey) -> Result<(), Invalid> {
        match key.verifies(&[CONTEXT, self.body].concat(), self.signature) {
            true => Ok(()),
            false => Err(Invalid::Signature),
        }
    }

    /// Check it by the key that came with it, where that can be done.
    // spec: MWIR#unknown-kinds
    pub(crate) fn signed_by(self, key: &SignerKey) -> Result<Signed, Invalid> {
        let statement = match key {
            SignerKey::Known(key) => self.verify(key)?,
            SignerKey::Unknown(_) if key.node_id() != self.signer => {
                return Err(Invalid::WrongKey);
            }
            SignerKey::Unknown(_) => {
                let content = self.fields.unchecked(self.signer);
                let content = content.ok_or(Invalid::Algorithm)?;
                self.holding(content)
            }
        };
        Ok(Signed {
            key: key.clone(),
            statement,
        })
    }

    /// The counter in a mesh key statement by this key, whatever else that has
    /// or lacks.
    // spec: MWIR#counter-refusals
    pub(crate) fn counter(&self, key: &PublicKey) -> Option<u64> {
        let is_own = key.node_id() == self.signer && self.check(key).is_ok();
        let kind = self.fields.unsigned(field::KIND).ok()?;
        (is_own && kind == kind::MESH_KEY)
            .then(|| self.fields.unsigned(field::COUNTER).ok())
            .flatten()
    }

    fn holding(self, content: Content) -> Statement {
        // What a membership statement says that isn't known here limits no more
        // than its admissions, which are told apart already.
        // spec: MWIR#unknown-kinds
        // spec: MWIR#unknown-fields
        let limited = match content {
            Content::Unknown(_) | Content::UnreadMeshKey(_) => true,
            Content::Membership(_) => false,
            _ => self.fields.is_limited(),
        };
        Statement {
            encoded: self.encoded.into(),
            facts: Arc::new(Facts {
                id: self.id(),
                signer: self.signer,
                content,
                limited,
                len: self.encoded.len(),
                named: self.fields.named(),
                concerns: self.fields.concerns(self.signer).into(),
            }),
        }
    }
}

/// What only a statement's body holds.
impl<'a> Fields<'a> {
    // spec: MWIR#membership-statements
    fn membership(&self) -> Result<Membership, Invalid> {
        // spec: MWIR#unknown-fields
        let limited = self.is_limited();
        let mut said = Membership::default();
        let mut reads_all = !limited;
        for removal in self.maps_even_limited(field::REMOVES)? {
            match removal.and_then(|removal| removal.removal()) {
                Ok(removal) => said.removes.push(removal),
                // The one it would remove may be among those it admits.
                // spec: MWIR#unknown-items
                Err(_) => reads_all = false,
            }
        }
        let environment = self.if_given(field::ENVIRONMENT, |fields, field| {
            Environment::from_bytes(fields.bytes(field)?).ok_or(Invalid::Field)
        });
        said.environment = match environment {
            Ok(environment) => environment.filter(|_| !limited),
            Err(_) if limited => None,
            Err(invalid) => return Err(invalid),
        };
        let admits = match self.maps_even_limited(field::ADMITS) {
            Ok(admits) => Some(admits),
            Err(_) if limited => None,
            Err(invalid) => return Err(invalid),
        };
        for fields in admits.into_iter().flatten().flatten() {
            let Ok((node, node_type, invited_by)) = fields.admission() else {
                continue;
            };
            match node_type {
                GivenType::Known(node_type) if reads_all && !fields.is_limited() => {
                    said.admits.push(Admission {
                        node,
                        node_type,
                        invited_by,
                    });
                }
                _ => said.unread.push(UnreadAdmission { node, node_type }),
            }
        }
        Ok(said)
    }

    // spec: MWIR#membership-statements
    fn admission(&self) -> Result<(NodeId, GivenType, Option<NodeId>), Invalid> {
        Ok((
            self.node(field::NODE)?,
            self.node_type(field::NODE_TYPE)?,
            self.if_given(field::INVITED_BY, Self::node)?,
        ))
    }

    /// One is acted on whatever limits it, and whatever type it gives.
    // spec: MWIR#membership-statements
    // spec: MWIR#unknown-fields
    fn removal(&self) -> Result<Removal, Invalid> {
        let reason = self.if_given(field::REASON, Self::unsigned)?;
        Ok(Removal {
            node: self.node(field::NODE)?,
            node_type: self.node_type(field::NODE_TYPE)?,
            reason: reason.map(|reason| match reason == Reason::Retired as u64 {
                true => Reason::Retired,
                false => Reason::Revoked,
            }),
            unknown: UnknownFields::of(self),
        })
    }

    /// What it says of how to hold it, which is nothing where that can't be read.
    // spec: MWIR#unknown-kinds
    fn holding(&self, kind: u64) -> Holding<'a> {
        let need_not = |fields: &Self| {
            let given = fields.if_given(field::DEVICE_NEED_NOT, Self::unsigned)?;
            Ok::<_, Unread>(given == Some(1))
        };
        let read = || match kind {
            kind::ANNOUNCEMENT => Ok(Holding {
                device_need_not: need_not(&self.map(field::HOLDING)?)?,
                ..Holding::default()
            }),
            1..=kind::LAST_KNOWN => Ok(Holding::default()),
            _ => {
                let fields = self.map(field::HOLDING)?;
                let about = fields.if_given(field::ABOUT, Self::bytes)?;
                Ok::<_, Unread>(Holding {
                    about: about.unwrap_or_default(),
                    number: fields.if_given(field::NUMBER, Self::announcement_number)?,
                    device_need_not: need_not(&fields)?,
                })
            }
        };
        read().unwrap_or_default()
    }

    /// What to make of a statement that is only to be kept and passed on.
    // spec: MWIR#unknown-kinds
    fn unknown(&self, signer: NodeId, kind: u64) -> Unknown {
        let held = self.holding(kind);
        let number = match kind {
            kind::ANNOUNCEMENT => self.announcement_number(field::ANNOUNCEMENT_NUMBER).ok(),
            _ => held.number,
        };
        let latest_of = number.map(|number| (Line::of(signer, kind, held.about), number));
        Unknown { kind, latest_of }
    }

    /// What to make of a statement whose signature can't be checked.
    // spec: MWIR#unknown-kinds
    fn unchecked(&self, signer: NodeId) -> Option<Content> {
        let kind = self.unsigned(field::KIND).ok()?;
        (kind != kind::MESH_KEY).then(|| Content::Unknown(self.unknown(signer, kind)))
    }

    /// How many nodes a membership statement admits and removes. Nodes of other
    /// versions have to come to the same, so this counts what can't be read.
    // spec: MWIR#kept-membership-statements
    fn named(&self) -> usize {
        if self.unsigned(field::KIND) != Ok(kind::MEMBERSHIP) {
            return 0;
        }
        let items = |field| self.items(field).map_or(0, |items| items.len());
        items(field::ADMITS) + items(field::REMOVES)
    }

    /// The nodes that it is about, where a device that is none of them need not
    /// hold it. This goes by what it says and not by what is made of that here,
    /// since nodes of other versions have to come to the same.
    // spec: MWIR#held-statements
    fn concerns(&self, signer: NodeId) -> Vec<NodeId> {
        let members = || {
            if !self.items(field::REMOVES).ok()?.is_empty() {
                return None;
            }
            let admits = self.maps_even_limited(field::ADMITS).ok()?.map(|said| {
                let said = said.ok()?;
                let node_type = said.node_type(field::NODE_TYPE).ok()?;
                (node_type == NodeType::DEVICE_MEMBER.into())
                    .then(|| said.node(field::NODE).ok())
                    .flatten()
            });
            admits.collect::<Option<Vec<_>>>()
        };
        match self.unsigned(field::KIND) {
            Ok(kind::MEMBERSHIP) => members().unwrap_or_default(),
            Ok(kind) if self.holding(kind).device_need_not => vec![signer],
            _ => Vec::new(),
        }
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
        let schemes = self.readable(field, |item| item.u64().map_err(|_| Invalid::Field))?;
        Ok(schemes
            .into_iter()
            .filter_map(|scheme| {
                Algorithm::from_scheme(SignatureScheme::from(u16::try_from(scheme).ok()?))
            })
            .collect())
    }

    fn content(&self, signer: NodeId) -> Result<Content, Invalid> {
        let kind = self.unsigned(field::KIND)?;
        let read = self.content_of(signer, kind);
        // spec: MWIR#unknown-kinds
        if read.is_ok() || !self.is_limited() {
            return read;
        }
        if kind == kind::MESH_KEY {
            return Err(Invalid::Limited);
        }
        let number = self.announcement_number(field::ANNOUNCEMENT_NUMBER);
        Ok(match (kind, number) {
            (kind::ANNOUNCEMENT, Ok(number)) => Content::UnreadAnnouncement(number),
            _ => Content::Unknown(self.unknown(signer, kind)),
        })
    }

    fn mesh_key(&self) -> Result<PublicKey, Invalid> {
        let encoded = self.bytes(field::MESH_KEY)?;
        PublicKey::decode(Usage::Mesh, encoded).map_err(|_| {
            match is_of_unknown_algorithm(encoded) {
                true => Invalid::OtherAlgorithm,
                false => Invalid::Field,
            }
        })
    }

    fn content_of(&self, signer: NodeId, kind: u64) -> Result<Content, Invalid> {
        Ok(match kind {
            kind::MESH_KEY => Content::MeshKey(MeshKeyStatement {
                counter: self.unsigned(field::COUNTER)?,
                key: self.mesh_key()?,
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
                secrets: self.readable(field::ENDED, |item| {
                    decode_array(item).map(SecretId::from_bytes)
                })?,
            }),
            // spec: MWIR#unknown-kinds
            _ => Content::Unknown(self.unknown(signer, kind)),
        })
    }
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
    // The order of the encoded keys is that of the fields.
    let mut fields = Encoded::clone(&said.unknown.0);
    let mut give = |field: i64, value: &dyn Fn(&mut Writer<'_>) -> Encoding| {
        let key = cbor::encode(|out| out.i64(field).map(drop));
        fields.insert(key.into(), cbor::encode(value).into());
    };
    give(field::NODE, &|out| {
        out.bytes(said.node.as_bytes()).map(drop)
    });
    give(field::NODE_TYPE, &|out| {
        out.u64(said.node_type.number()).map(drop)
    });
    if let Some(reason) = said.reason {
        give(field::REASON, &|out| out.u64(reason as u64).map(drop));
    }
    out.map(fields.len() as u64)?;
    for (key, value) in fields {
        out.writer_mut().extend_from_slice(&key);
        out.writer_mut().extend_from_slice(&value);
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
        Content::UnreadMeshKey(_) | Content::UnreadAnnouncement(_) | Content::Unknown(_) => {
            unreachable!("a node signs nothing that it can't read")
        }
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
            Content::UnreadMeshKey(_) | Content::UnreadAnnouncement(_) | Content::Unknown(_) => {}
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
                        reason: Some(Reason::Retired),
                        ..Removal::new(NodeId::from_bytes([1; 32]), NodeType::DEVICE_SIGNER)
                    },
                    Removal {
                        reason: Some(Reason::Revoked),
                        ..Removal::new(NodeId::from_bytes([2; 32]), NodeType::HOST_SIGNER)
                    },
                    Removal::new(NodeId::from_bytes([3; 32]), NodeType::HOST_MEMBER),
                ],
                environment: Environment::from_bytes(&[4; 16]),
                unread: Vec::new(),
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

    fn sha256(bytes: &[u8]) -> String {
        let digest = digest::digest(&digest::SHA256, bytes);
        StatementId::from_bytes(digest.as_ref().try_into().unwrap()).to_string()
    }

    // spec: MWIR#statement-id
    // spec: MWIR#keys-and-identifiers
    #[test]
    fn an_id_is_of_what_is_said_and_of_the_signature_over_it() {
        let identity = identity();
        let content = || contents()[1].clone();
        let (one, other) = [(); 2]
            .map(|()| Statement::sign(&identity, content()))
            .into();
        assert_ne!(one.id(), other.id());
        for statement in [one, other] {
            let Unverified {
                body, signature, ..
            } = Unverified::decode(statement.encoded()).unwrap();
            assert_eq!(body, encode_body(identity.node_id(), &content()));
            let id = statement.id().to_string();
            assert_eq!(id, sha256(&[body, signature].concat()));
        }
    }

    // That of a mesh key is left out, being another each time.
    // spec: MWIR#signed-statements
    #[test]
    fn what_is_said_is_written_in_the_same_bytes_as_ever() {
        let signer = identity().node_id();
        let said = contents().into_iter().skip(1);
        let digests: Vec<_> = said
            .map(|content| sha256(&encode_body(signer, &content)))
            .collect();
        assert_eq!(
            digests,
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
        assert_eq!(limited.regardless_of_limits(), plain.regardless_of_limits());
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
        assert!(
            matches!(statement.regardless_of_limits(), Content::Unknown(said) if said.kind == 99)
        );
    }

    fn unknown(statement: &Facts) -> &Unknown {
        match statement.regardless_of_limits() {
            Content::Unknown(said) => said,
            other => panic!("one of an unknown kind, not {other:?}"),
        }
    }

    // spec: MWIR#unknown-kinds
    #[test]
    fn an_unknown_kind_says_how_to_hold_it() {
        let held = |kind, holding: &dyn Fn(&mut Writer<'_>) -> Encoding| {
            let identity = identity();
            let body = cbor::encode(|out| {
                out.map(3)?.u8(1)?.u64(kind)?.u8(2)?;
                holding(out)?;
                out.u8(3)?.bytes(identity.node_id().as_bytes()).map(drop)
            });
            Statement::verify(&sign_body(&identity, &body), identity.public()).unwrap()
        };
        let signer = identity().node_id();
        let number = AnnouncementNumber {
            counter: 7,
            sequence: 8,
        };
        let full = held(99, &|out| {
            out.map(4)?.u8(1)?.bytes(b"it")?;
            out.u8(2)?.array(2)?.u8(7)?.u8(8)?;
            out.u8(3)?.u8(1)?.u8(9)?.u8(0).map(drop)
        });
        let joined = [signer.as_bytes(), &[0x18, 99][..], b"it"].concat();
        let digest = digest::digest(&digest::SHA256, &joined);
        let (line, said) = unknown(&full).latest_of.unwrap();
        assert_eq!(line.as_bytes()[..], *digest.as_ref());
        assert_eq!(said, number);
        assert_eq!(full.concerns(), [signer]);

        // What can't be read of it counts as left out, and so does all of it where
        // one field can't be.
        for holding in [
            |out: &mut Writer<'_>| out.u8(3).map(drop),
            |out: &mut Writer<'_>| out.map(1)?.u8(1)?.bytes(b"").map(drop),
            |out: &mut Writer<'_>| {
                out.map(2)?.u8(1)?.u8(1)?;
                out.u8(3)?.u8(1).map(drop)
            },
            |out: &mut Writer<'_>| {
                out.map(2)?.u8(3)?.u8(1)?;
                out.i8(-1)?.u8(0).map(drop)
            },
        ] {
            let statement = held(99, &holding);
            assert_eq!(unknown(&statement).latest_of, None);
            assert!(statement.concerns().is_empty());
        }

        // To be about nothing is to be the signer's only one of the kind.
        let about = |about: Option<&[u8]>| {
            let statement = held(99, &|out| {
                out.map(1 + u64::from(about.is_some()))?;
                if let Some(about) = about {
                    out.u8(1)?.bytes(about)?;
                }
                out.u8(2)?.array(2)?.u8(7)?.u8(8).map(drop)
            });
            statement.line().unwrap()
        };
        assert_eq!(about(Some(b"")), about(None));
        assert_ne!(about(Some(b"it")), about(None));
    }

    // spec: MWIR#unknown-kinds
    #[test]
    fn only_the_kinds_that_may_say_how_to_hold_them_are_held_so() {
        let concerns = |kind: u64, holding: &dyn Fn(&mut Writer<'_>) -> Encoding| {
            let identity = identity();
            let body = cbor::encode(|out| {
                out.map(4)?.u8(1)?.u64(kind)?.u8(2)?;
                holding(out)?;
                out.u8(3)?.bytes(identity.node_id().as_bytes())?;
                out.i8(-1)?.u8(0).map(drop)
            });
            let statement = Statement::verify(&sign_body(&identity, &body), identity.public());
            let statement = statement.unwrap();
            (
                statement.concerns().len(),
                unknown(&statement).latest_of.is_some(),
            )
        };
        let full = |out: &mut Writer<'_>| {
            out.map(2)?.u8(2)?.array(2)?.u8(7)?.u8(8)?;
            out.u8(3)?.u8(1).map(drop)
        };
        for (kind, expected) in [
            (0, (1, true)),
            (2, (0, false)),
            (3, (1, false)),
            (5, (0, false)),
            (6, (1, true)),
        ] {
            assert_eq!(concerns(kind, &full), expected, "{kind}");
        }

        // An announcement goes by the third, whatever is wrong with the others.
        let others_wrong = |out: &mut Writer<'_>| {
            out.map(3)?.u8(1)?.u8(5)?.u8(2)?.bytes(b"no")?;
            out.u8(3)?.u8(1).map(drop)
        };
        assert_eq!(concerns(3, &others_wrong), (1, false));
        assert_eq!(concerns(6, &others_wrong), (0, false));
        let itself_wrong = |out: &mut Writer<'_>| out.map(1)?.u8(3)?.bytes(b"no").map(drop);
        assert_eq!(concerns(3, &itself_wrong), (0, false));
    }

    // spec: MWIR#unknown-kinds
    // spec: MWIR#unknown-fields
    #[test]
    fn a_limited_statement_that_lacks_something_is_of_an_unknown_kind() {
        let limit = |out: &mut Writer<'_>| out.i8(-1)?.u8(0).map(drop);
        for kind in [2, 5] {
            assert_eq!(unknown(&made(kind, 1, limit).unwrap()).kind, kind);
            assert_eq!(made(kind, 0, |_| Ok(())), Err(Invalid::Field));
        }
        assert_eq!(made(1, 1, limit), Err(Invalid::Limited));
        assert_eq!(unknown(&made(3, 1, limit).unwrap()).latest_of, None);

        // An announcement takes its place by its number, whatever it lacks.
        let announced = made(3, 2, |out| {
            out.u8(4)?.array(2)?.u8(1)?.u8(2)?;
            limit(out)
        })
        .unwrap();
        let number = AnnouncementNumber {
            counter: 1,
            sequence: 2,
        };
        let read = announced.regardless_of_limits();
        assert_eq!(*read, Content::UnreadAnnouncement(number));
        assert_eq!(announced.announcement_number(), Some(number));
        assert!(announced.understood().is_none());

        // The removals of a membership statement are acted on.
        assert_eq!(unknown(&made(4, 1, limit).unwrap()).kind, 4);
        let removing = made(4, 2, |out| {
            out.u8(5)?.array(2)?.map(3)?;
            out.u8(1)?.bytes(&[8; 32])?.u8(2)?.u8(9)?;
            out.i8(-7)?.u8(1)?;
            // One that can't be read is passed over.
            out.map(0)?;
            limit(out)
        })
        .unwrap();
        let said = removing.membership().unwrap();
        assert_eq!(said.removes.len(), 1);
        assert_eq!(said.removes[0].node_type, GivenType::Unknown(9));
    }

    /// A membership statement of these admissions and removals, each written by
    /// its own.
    fn of_items(
        admits: &[&dyn Fn(&mut Writer<'_>) -> Encoding],
        removes: &[&dyn Fn(&mut Writer<'_>) -> Encoding],
    ) -> Statement {
        made(4, 2, |out| {
            out.u8(4)?.array(admits.len() as u64)?;
            admits.iter().try_for_each(|item| item(out))?;
            out.u8(5)?.array(removes.len() as u64)?;
            removes.iter().try_for_each(|item| item(out))
        })
        .unwrap()
    }

    // spec: MWIR#membership-statements
    // spec: MWIR#unknown-items
    // spec: MWIR#held-statements
    #[test]
    fn an_admission_is_judged_by_itself_and_by_whether_every_removal_can_be_read() {
        let member = |out: &mut Writer<'_>| {
            out.map(2)?.u8(1)?.bytes(&[7; 32])?;
            out.u8(2)?.u8(4).map(drop)
        };
        let host = |out: &mut Writer<'_>| {
            out.map(2)?.u8(1)?.bytes(&[8; 32])?;
            out.u8(2)?.u8(1).map(drop)
        };
        let lacking = |out: &mut Writer<'_>| out.map(1)?.u8(1)?.bytes(&[9; 32]).map(drop);
        let admitted = NodeId::from_bytes([7; 32]);

        let alone = of_items(&[&member], &[]);
        assert_eq!(alone.concerns(), [admitted]);
        assert_eq!(of_items(&[], &[]).concerns(), []);
        assert_eq!(of_items(&[&member, &host], &[]).concerns(), []);
        assert_eq!(of_items(&[&member], &[&host]).concerns(), []);

        let beside = of_items(&[&member, &lacking], &[]);
        let said = beside.membership().unwrap();
        assert_eq!((said.admits.len(), said.unread.len()), (1, 0));
        assert_eq!(beside.concerns(), [], "it can't all be read");

        let unsure = of_items(&[&member], &[&host, &lacking]);
        let said = unsure.membership().unwrap();
        assert!(said.admits.is_empty());
        assert_eq!(said.unread[0].node, admitted);
        assert_eq!(said.removes.len(), 1);
    }

    // spec: MWIR#membership-statements
    #[test]
    fn what_a_removal_says_that_is_not_known_here_is_written_as_it_was() {
        let of_len = |len: usize| {
            let statement = of_items(
                &[],
                &[&|out| {
                    out.map(6)?.u8(0)?.u8(5)?;
                    out.u8(1)?.bytes(&[8; 32])?.u8(2)?.u8(3)?;
                    out.u8(3)?.u8(1)?;
                    out.u8(50)?.bytes(&vec![1; len])?;
                    out.i8(-4)?.array(1)?.u8(1).map(drop)
                }],
            );
            statement.membership().unwrap().clone()
        };
        let said = of_len(900);
        let copy = Statement::sign(&identity(), Content::Membership(said.clone()));
        let read = Statement::verify(copy.encoded(), identity().public()).unwrap();
        assert_eq!(read.membership(), Some(&said));
        assert_ne!(said.removes[0].unknown, UnknownFields::default());
        assert_eq!(of_len(1_024).removes[0].unknown, UnknownFields::default());
    }

    // spec: MWIR#signed-statements
    // spec: MSHM#removing-a-node
    #[test]
    fn what_one_statement_cannot_hold_is_signed_in_several() {
        let node = |number: u8| NodeId::from_bytes([number; 32]);
        let removal = |number| Removal::new(node(number), NodeType::DEVICE_MEMBER);
        let odd = |number| Removal {
            unknown: UnknownFields::made(&[4], &[1]),
            ..removal(number)
        };
        let all = Membership {
            admits: (0..20)
                .map(|number| Admission::new(node(number), NodeType::DEVICE_MEMBER))
                .collect(),
            removes: (20..40)
                .flat_map(|number| [removal(number), odd(number)])
                .collect(),
            ..Membership::default()
        };
        let last = vec![removal(50), odd(50)];
        for most in [100, 500, MAX_ITEMS] {
            let parts = all.clone().in_parts_of(most, last.clone());
            let admits: Vec<_> = parts.iter().flat_map(|part| part.admits.clone()).collect();
            assert_eq!(admits, all.admits);
            let removes: Vec<_> = parts.iter().flat_map(|part| part.removes.clone()).collect();
            assert!(removes.ends_with(&last));
            let of = |removes: &[Removal]| removes.iter().cloned().collect::<BTreeSet<_>>();
            let expected = [&all.removes[..], &last].concat();
            assert_eq!(of(&removes), of(&expected));
            for part in &parts {
                let nodes: BTreeSet<_> = part.removes.iter().map(|gone| gone.node).collect();
                assert_eq!(nodes.len(), part.removes.len(), "none twice");
                let signed = Statement::sign(&identity(), Content::Membership(part.clone()));
                assert!(signed.len() <= most + 8_192);
            }
        }
        // The second removal of a node needs another, and so does that of the last.
        assert_eq!(all.in_parts(last).len(), 3);
    }

    // spec: MWIR#membership-statements
    // spec: MSHM#removing-a-node
    #[test]
    fn a_statement_names_at_most_sixty_four_nodes() {
        let node = |number: u8| NodeId::from_bytes([number; 32]);
        let removal = |number| Removal::new(node(number), NodeType::DEVICE_MEMBER);
        let parts = |admitted: u8, removed: u8, last: u8| {
            let admits = 0..admitted;
            let removes = admitted..admitted + removed;
            let all = Membership {
                admits: admits
                    .map(|number| Admission::new(node(number), NodeType::DEVICE_MEMBER))
                    .collect(),
                removes: removes.map(removal).collect(),
                ..Membership::default()
            };
            let parts = all.in_parts((200..200 + last).map(removal).collect());
            let named = |part: &Membership| {
                let signed = Statement::sign(&identity(), Content::Membership(part.clone()));
                assert_eq!(signed.named(), part.admits.len() + part.removes.len());
                signed.named()
            };
            parts.iter().map(named).collect::<Vec<_>>()
        };
        assert_eq!(parts(64, 0, 0), [64]);
        assert_eq!(parts(65, 0, 0), [64, 1]);
        assert_eq!(parts(0, 64, 0), [64]);
        assert_eq!(parts(40, 23, 1), [64]);
        assert_eq!(parts(40, 24, 1), [64, 1]);
        assert_eq!(parts(100, 30, 1), [64, 64, 3]);
    }

    // spec: MWIR#signed-statements
    #[test]
    fn a_statement_is_at_most_a_million_bytes() {
        let of = |len: usize| made(99, 1, |out| out.u8(4)?.bytes(&vec![0; len]).map(drop));
        let rest = of(900_000).unwrap().len() - 900_000;
        assert_eq!(of(1_000_000 - rest).unwrap().len(), 1_000_000);
        assert_eq!(of(1_000_001 - rest), Err(Invalid::Encoding));
    }

    /// A key of an algorithm that isn't known here, and a statement of this kind
    /// said to be by it.
    fn by_unknown_algorithm(kind: u8, len: usize) -> (Vec<u8>, Vec<u8>) {
        let mut key = vec![
            0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0,
        ];
        key.extend([5; 32]);
        if len > key.len() {
            let held = len - 18;
            let length = |len: usize| (len as u16).to_be_bytes();
            key = [&[0x30, 0x82], &length(len - 4)[..]].concat();
            key.extend([0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x82]);
            key.extend(length(held + 1));
            key.push(0);
            key.resize(len, 5);
        }
        let signer = crate::key::node_id_of(&key);
        let body = cbor::encode(|out| {
            out.map(3)?.u8(1)?.u8(kind)?;
            out.u8(3)?.bytes(signer.as_bytes())?;
            out.u8(4)?.array(2)?.u8(1)?.u8(2).map(drop)
        });
        let encoded = cbor::encode(|out| out.array(2)?.bytes(&body)?.bytes(b"?").map(drop));
        (key, encoded)
    }

    // spec: MWIR#unknown-kinds
    #[test]
    fn a_statement_that_cannot_be_checked_is_of_an_unknown_kind() {
        let read = |key: &[u8], statement: &[u8]| {
            let key = SignerKey::decode(key)?;
            Unverified::decode(statement).ok()?.signed_by(&key).ok()
        };
        for (kind, is_numbered) in [(2, false), (3, true), (4, false), (99, false)] {
            let (key, encoded) = by_unknown_algorithm(kind, 0);
            let signed = read(&key, &encoded).unwrap();
            let said = unknown(&signed.statement);
            assert_eq!(said.kind, kind.into());
            assert_eq!(said.latest_of.is_some(), is_numbered);
            assert_eq!(signed.statement.encoded(), encoded);
            assert_eq!(Signed::decode(&signed.encode()), Ok(signed));
        }
        let (key, encoded) = by_unknown_algorithm(1, 0);
        assert_eq!(read(&key, &encoded), None, "a mesh key");
        let (_, encoded) = by_unknown_algorithm(99, 0);
        assert_eq!(read(identity().public().encoded(), &encoded), None);

        for (len, is_kept) in [(4_096, true), (4_097, false)] {
            let (key, encoded) = by_unknown_algorithm(99, len);
            assert_eq!(key.len(), len);
            assert_eq!(read(&key, &encoded).is_some(), is_kept, "{len}");
        }
    }

    // spec: MWIR#counter-refusals
    #[test]
    fn the_counter_of_a_mesh_key_statement_is_read_whatever_else_it_has() {
        let identity = identity();
        let counter = |kind: u8, more: &[u8]| {
            let body = cbor::encode(|out| {
                out.map(3 + u64::from(!more.is_empty()))?.u8(1)?.u8(kind)?;
                out.u8(3)?.bytes(identity.node_id().as_bytes())?;
                out.u8(field::COUNTER as u8)?.u8(77)?;
                out.writer_mut().extend_from_slice(more);
                Ok(())
            });
            let encoded = sign_body(&identity, &body);
            Unverified::decode(&encoded)
                .ok()?
                .counter(identity.public())
        };
        assert_eq!(counter(1, &[]), Some(77));
        assert_eq!(counter(1, &[0x20, 0]), Some(77));
        assert_eq!(counter(2, &[]), None);
    }

    // spec: MIDN#counters
    #[test]
    fn a_mesh_key_statement_that_is_kept_goes_on_standing_for_its_counter() {
        let identity = identity();
        let kept = |statement: &[u8]| encode_passed(Some(identity.public().encoded()), statement);
        let signed = |kind: u8, limit: bool| {
            let body = cbor::encode(|out| {
                out.map(3 + u64::from(limit))?.u8(1)?.u8(kind)?;
                out.u8(3)?.bytes(identity.node_id().as_bytes())?;
                out.u8(field::COUNTER as u8)?.u8(77)?;
                if limit {
                    out.i8(-1)?.u8(0)?;
                }
                Ok(())
            });
            sign_body(&identity, &body)
        };
        for limit in [true, false] {
            let encoded = kept(&signed(1, limit));
            assert!(Signed::decode(&encoded).is_err());
            let seen = Signed::decode_seen(&encoded).unwrap();
            let content = seen.statement.regardless_of_limits();
            assert_eq!(*content, Content::UnreadMeshKey(77));
            assert_eq!(seen.statement.understood(), None);
            assert_eq!(seen.encode(), encoded);
            assert_eq!(seen.id(), Signed::named_in(&encoded).unwrap().0);
        }
        assert_eq!(
            Signed::decode_seen(&kept(&signed(2, false))),
            Err(Invalid::Field),
            "it is of another kind"
        );
        let mut altered = signed(1, false);
        *altered.last_mut().unwrap() ^= 1;
        let altered = kept(&altered);
        assert_eq!(Signed::decode_seen(&altered), Err(Invalid::Signature));
        let (key, encoded) = by_unknown_algorithm(1, 0);
        let encoded = encode_passed(Some(&key), &encoded);
        assert_eq!(Signed::decode_seen(&encoded), Err(Invalid::Algorithm));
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
        let said =
            |statement: Result<Statement, Invalid>| match statement.unwrap().regardless_of_limits()
            {
                Content::Membership(said) => said.clone(),
                other => panic!("a membership statement, not {other:?}"),
            };

        let known = said(admitting(4, 1, [50, 50]));
        assert_eq!(known.admits.len(), 1);
        assert_eq!(known.removes[0].reason, Some(Reason::Retired));

        let unread = |said: &Membership| {
            assert!(said.admits.is_empty());
            let unread = said.unread.iter();
            unread
                .map(|said| (said.node, said.node_type.number()))
                .collect::<Vec<_>>()
        };
        let admitted = NodeId::from_bytes([7; 32]);
        let other_type = said(admitting(9, 1, [50, 50]));
        assert_eq!(unread(&other_type), [(admitted, 9)]);
        assert_eq!(other_type.removes, known.removes);

        let other_reason = said(admitting(4, 9, [50, 50]));
        assert_eq!(other_reason.removes[0].reason, Some(Reason::Revoked));

        // A limit on an admission leaves it unread, and one on a removal nothing.
        // spec: MWIR#unknown-fields
        let limited = said(admitting(4, 1, [-1, 50]));
        assert_eq!(unread(&limited), [(admitted, 4)]);
        assert_eq!(limited.removes, known.removes);
        let limited = said(admitting(4, 1, [50, -1]));
        assert_eq!(limited.admits, known.admits);
        assert_eq!(limited.removes[0].node, known.removes[0].node);
        assert_ne!(limited.removes[0].unknown, known.removes[0].unknown);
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
