//! What a node says over the signature of its identity key.

use std::{
    collections::BTreeMap,
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
};

use minicbor::{Decoder, data::Int};
use rustls::SignatureScheme;
use snafu::Snafu;

use crate::{
    cbor,
    id::{MeshId, NodeId},
    key::{Algorithm, IdentityKey, PublicKey, Usage},
    secret::{SecretId, StealthSecret},
};

// spec: MWIR#signed-statements
const CONTEXT: &[u8] = b"bes.grove/1 statement\0";

// spec: MWIR#signed-statements
mod field {
    pub(super) const KIND: i64 = 1;
    pub(super) const MESH: i64 = 2;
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
}

// spec: MWIR#signed-statements
mod kind {
    pub(super) const MESH_KEY: u64 = 1;
    pub(super) const STEALTH_SECRET: u64 = 2;
    pub(super) const ANNOUNCEMENT: u64 = 3;
}

/// Why a statement is to be disregarded.
#[derive(Clone, Copy, Debug, Snafu, PartialEq, Eq)]
pub enum Invalid {
    #[snafu(display("not encoded as a statement is"))]
    Encoding,
    #[snafu(display("a statement of a kind not known here"))]
    UnknownKind,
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
    pub latest_secret: LatestSecret,
}

/// The latest stealth secret a node holds, without the secret itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LatestSecret {
    pub number: u64,
    pub id: SecretId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    MeshKey(MeshKeyStatement),
    Secret(SecretStatement),
    Announcement(Announcement),
}

/// A statement whose signature has been checked.
#[derive(Clone, PartialEq, Eq)]
pub struct Statement {
    encoded: Arc<[u8]>,
    mesh: MeshId,
    signer: NodeId,
    content: Content,
    limited: bool,
}

/// Leaves out the encoded statement, which for a stealth secret holds the
/// secret itself.
impl fmt::Debug for Statement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Statement")
            .field("mesh", &self.mesh)
            .field("signer", &self.signer)
            .field("content", &self.content)
            .field("limited", &self.limited)
            .finish_non_exhaustive()
    }
}

impl Statement {
    pub fn sign(identity: &IdentityKey, mesh: MeshId, content: Content) -> Self {
        let body = encode_body(identity.node_id(), mesh, &content);
        let signature = identity.sign(&[CONTEXT, &body].concat());
        // spec: MWIR#signed-statements
        let encoded = cbor::encode(|out| {
            out.array(2)?.bytes(&body)?.bytes(&signature)?;
            Ok(())
        });
        Self {
            encoded: encoded.into(),
            mesh,
            signer: identity.node_id(),
            content,
            limited: false,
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

    pub fn mesh(&self) -> MeshId {
        self.mesh
    }

    pub fn signer(&self) -> NodeId {
        self.signer
    }

    /// What the statement says, unless it has a field that limits what it says
    /// in a way not known here. Such a statement is only to be passed on.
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
}

/// A statement with the key to check it by, as statements are passed on and
/// kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signed {
    pub key: PublicKey,
    pub statement: Statement,
}

impl Signed {
    pub fn encode(&self) -> Vec<u8> {
        encode_passed(Some(&self.key), &self.statement)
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

/// One array of a statement stream: the signer's key, left out where the stream
/// has already had it, and the statement.
// spec: MWIR#statement-streams
pub(crate) fn encode_passed(key: Option<&PublicKey>, statement: &Statement) -> Vec<u8> {
    cbor::encode(|out| {
        out.array(2)?;
        match key {
            Some(key) => out.bytes(key.encoded())?,
            None => out.null()?,
        };
        out.writer_mut().extend_from_slice(statement.encoded());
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
    let start = decoder.position();
    // The head and key have to be in deterministic encoding too, which writing
    // them again shows.
    let again = cbor::encode(|out| {
        out.array(2)?;
        match key {
            Some(key) => out.bytes(key)?,
            None => out.null()?,
        };
        Ok(())
    });
    (encoded[..start] == again).then_some((key, &encoded[start..]))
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
        if !cbor::is_deterministic(encoded) {
            return Err(Invalid::Encoding);
        }
        let mut decoder = Decoder::new(encoded);
        if !matches!(decoder.array(), Ok(Some(2))) {
            return Err(Invalid::Encoding);
        }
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
        let mesh = MeshId::from_bytes(self.fields.array(field::MESH)?);
        let content = self.fields.content()?;
        if !key.verifies(&[CONTEXT, self.body].concat(), self.signature) {
            return Err(Invalid::Signature);
        }
        // spec: MWIR#unknown-fields
        // None of the kinds known here has a negative field of its own.
        let limited = self.fields.0.keys().any(|field| *field < 0);
        Ok(Statement {
            encoded: self.encoded.into(),
            mesh,
            signer: self.signer,
            content,
            limited,
        })
    }
}

/// The fields of a statement's body, each still encoded.
struct Fields<'a>(BTreeMap<i128, &'a [u8]>);

impl<'a> Fields<'a> {
    fn decode(body: &'a [u8]) -> Result<Self, Invalid> {
        // spec: MWIR#signed-statements
        if !cbor::is_deterministic(body) {
            return Err(Invalid::Encoding);
        }
        let mut decoder = Decoder::new(body);
        let Ok(Some(len)) = decoder.map() else {
            return Err(Invalid::Encoding);
        };
        let mut fields = BTreeMap::new();
        for _ in 0..len {
            let key: Int = decoder.int().map_err(|_| Invalid::Encoding)?;
            let value = cbor::raw(&mut decoder).ok_or(Invalid::Encoding)?;
            fields.insert(key.into(), value);
        }
        Ok(Self(fields))
    }

    fn get(&self, field: i64) -> Result<Decoder<'a>, Invalid> {
        self.0
            .get(&field.into())
            .map(|value| Decoder::new(value))
            .ok_or(Invalid::Field)
    }

    fn unsigned(&self, field: i64) -> Result<u64, Invalid> {
        self.get(field)?.u64().map_err(|_| Invalid::Field)
    }

    fn bytes(&self, field: i64) -> Result<&'a [u8], Invalid> {
        self.get(field)?.bytes().map_err(|_| Invalid::Field)
    }

    fn array<const N: usize>(&self, field: i64) -> Result<[u8; N], Invalid> {
        self.bytes(field)?.try_into().map_err(|_| Invalid::Field)
    }

    fn list<T>(
        &self,
        field: i64,
        item: impl Fn(&mut Decoder<'a>) -> Result<T, Invalid>,
    ) -> Result<Vec<T>, Invalid> {
        let mut decoder = self.get(field)?;
        let Ok(Some(len)) = decoder.array() else {
            return Err(Invalid::Field);
        };
        (0..len).map(|_| item(&mut decoder)).collect()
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
                number: {
                    let number = self.list(field::ANNOUNCEMENT_NUMBER, |item| {
                        item.u64().map_err(|_| Invalid::Field)
                    })?;
                    let [counter, sequence] = number[..] else {
                        return Err(Invalid::Field);
                    };
                    AnnouncementNumber { counter, sequence }
                },
                addresses: self.list(field::ADDRESSES, decode_address)?,
                latest_secret: LatestSecret {
                    number: self.unsigned(field::LATEST_NUMBER)?,
                    id: SecretId::from_bytes(self.array(field::LATEST_ID)?),
                },
            }),
            _ => return Err(Invalid::UnknownKind),
        })
    }
}

// spec: MWIR#announcements
fn decode_address(decoder: &mut Decoder<'_>) -> Result<SocketAddr, Invalid> {
    if !matches!(decoder.array(), Ok(Some(2))) {
        return Err(Invalid::Field);
    }
    let bytes = decoder.bytes().map_err(|_| Invalid::Field)?;
    let ip: IpAddr = if let Ok(v4) = <[u8; 4]>::try_from(bytes) {
        Ipv4Addr::from(v4).into()
    } else if let Ok(v6) = <[u8; 16]>::try_from(bytes) {
        Ipv6Addr::from(v6).into()
    } else {
        return Err(Invalid::Field);
    };
    let port = decoder.u16().map_err(|_| Invalid::Field)?;
    Ok(SocketAddr::new(ip, port))
}

// spec: MWIR#signed-statements
fn encode_body(signer: NodeId, mesh: MeshId, content: &Content) -> Vec<u8> {
    let (kind, own_fields) = match content {
        Content::MeshKey(_) => (kind::MESH_KEY, 4),
        Content::Secret(_) => (kind::STEALTH_SECRET, 2),
        Content::Announcement(_) => (kind::ANNOUNCEMENT, 4),
    };
    cbor::encode(|out| {
        out.map(3 + own_fields)?;
        out.i64(field::KIND)?.u64(kind)?;
        out.i64(field::MESH)?.bytes(mesh.as_bytes())?;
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
                out.i64(field::ANNOUNCEMENT_NUMBER)?
                    .array(2)?
                    .u64(said.number.counter)?
                    .u64(said.number.sequence)?;
                out.i64(field::ADDRESSES)?
                    .array(said.addresses.len() as u64)?;
                for address in &said.addresses {
                    out.array(2)?;
                    match address.ip() {
                        IpAddr::V4(ip) => out.bytes(&ip.octets())?,
                        IpAddr::V6(ip) => out.bytes(&ip.octets())?,
                    };
                    out.u16(address.port())?;
                }
                out.i64(field::LATEST_NUMBER)?
                    .u64(said.latest_secret.number)?;
                out.i64(field::LATEST_ID)?
                    .bytes(said.latest_secret.id.as_bytes())?;
            }
        }
        Ok(())
    })
}

/// Sign a body as it is, whatever is in it.
#[cfg(any(test, fuzzing))]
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

    type Out<'a> = minicbor::Encoder<&'a mut Vec<u8>>;

    const MESH: MeshId = MeshId::from_bytes([5; 16]);

    fn identity() -> IdentityKey {
        IdentityKey::from_seed(&[1; 32])
    }

    fn contents() -> [Content; 3] {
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
                latest_secret: LatestSecret {
                    number: 1,
                    id: SecretId::from_bytes([9; 16]),
                },
            }),
        ]
    }

    // spec: MWIR#signed-statements
    // spec: MWIR#mesh-key-statements
    // spec: MWIR#stealth-secret-statements
    // spec: MWIR#announcements
    #[test]
    fn a_statement_reads_back_as_it_was_signed() {
        let identity = identity();
        for content in contents() {
            let signed = Statement::sign(&identity, MESH, content.clone());
            let read = Statement::verify(signed.encoded(), identity.public()).unwrap();
            assert_eq!(read, signed);
            assert_eq!(read.mesh(), MESH);
            assert_eq!(read.signer(), identity.node_id());
            assert_eq!(read.understood(), Some(&content));
        }
    }

    // spec: MWIR#signed-statements
    #[test]
    fn a_statement_altered_anywhere_is_disregarded() {
        let identity = identity();
        let signed = Statement::sign(&identity, MESH, contents()[1].clone());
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
        let signed = Statement::sign(&identity(), MESH, contents()[1].clone());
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
        more: impl FnOnce(&mut Out<'_>) -> Result<(), minicbor::encode::Error<std::convert::Infallible>>,
    ) -> Result<Statement, Invalid> {
        let identity = identity();
        let fields: [(i64, Vec<u8>); 5] = [
            (1, cbor::encode(|out| out.u64(2).map(drop))),
            (2, cbor::encode(|out| out.bytes(MESH.as_bytes()).map(drop))),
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
        for field in 1..=5 {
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

    // spec: MWIR#signed-statements
    #[test]
    fn a_kind_not_known_here_is_disregarded() {
        let identity = identity();
        let body = cbor::encode(|out| {
            out.map(3)?;
            out.i64(1)?.u64(99)?;
            out.i64(2)?.bytes(MESH.as_bytes())?;
            out.i64(3)?.bytes(identity.node_id().as_bytes())?;
            Ok(())
        });
        assert_eq!(
            Statement::verify(&sign_body(&identity, &body), identity.public()),
            Err(Invalid::UnknownKind)
        );
    }

    // spec: MWIR#algorithms
    #[test]
    fn an_algorithm_not_known_here_is_left_out() {
        let identity = identity();
        let key = MeshKey::generate(Algorithm::EcdsaP384).public;
        let body = cbor::encode(|out| {
            out.map(7)?;
            out.i64(1)?.u64(1)?;
            out.i64(2)?.bytes(MESH.as_bytes())?;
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
        let statement = Statement::sign(
            &identity,
            MeshId::from_bytes([5; 16]),
            Content::Secret(SecretStatement { number: 1, secret }),
        );
        let signed = Signed {
            key: identity.public().clone(),
            statement,
        };
        let shown = format!("{signed:?}");
        assert!(shown.contains("StealthSecret(..)"), "{shown}");
        assert!(!shown.contains("171, 171"), "{shown}");
        assert!(!shown.contains("abababab"), "{shown}");
    }
}
