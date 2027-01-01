//! What the two ends of an admission send each other.

use std::{collections::BTreeSet, io};

use tokio::time::timeout;

use crate::{
    address::Description,
    book::ToPass,
    cbor::{self, Encoding, Writer},
    fields::{Fields, Unread},
    id::NodeId,
    secret::StealthSecret,
    state::HeldSecret,
    statement::{Admission, Content, Environment, Facts, Signed},
    trust::{GivenType, NodeType},
};

use super::{
    super::{
        Changing, Inner,
        streams::{Passed, READ_TOGETHER, Reader, Signers},
    },
    SILENCE,
};

/// More than any map here takes but that of a mesh of thousands of hosts.
const MAX_MAP: usize = 1_048_576;

// spec: MWIR#admission-request
mod request {
    pub(super) const TOKEN: i64 = 1;
}

// spec: MWIR#admission-request
mod side {
    pub(super) const HOSTS: i64 = 2;
    pub(super) const DEVICES: i64 = 3;
    pub(super) const ENVIRONMENTS: i64 = 4;
    pub(super) const HOST: i64 = 1;
    pub(super) const DESCRIPTION: i64 = 2;
}

// spec: MWIR#admission-request
mod answer {
    pub(super) const VERDICT: i64 = 1;
    pub(super) const NODE_TYPE: i64 = 5;
    pub(super) const REASON: i64 = 6;
    pub(super) const ACCEPTED: u64 = 1;
    pub(super) const REFUSED: u64 = 2;
}

// spec: MWIR#admission-grants
mod grant {
    pub(super) const SECRET_NUMBER: i64 = 1;
    pub(super) const SECRET: i64 = 2;
}

/// A host node, as another names it to an operator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub node: NodeId,
    pub description: Option<Description>,
}

/// Whom one end of an admission trusts, its own identities left out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Side {
    pub(super) hosts: Vec<Host>,
    pub(super) devices: u64,
    pub(super) environments: BTreeSet<Environment>,
}

impl Side {
    pub(super) fn of(changing: &Changing) -> Self {
        let book = &changing.book;
        let description = |node| book.announced(node)?.description.clone();
        Self {
            hosts: book
                .other_hosts()
                .map(|node| Host {
                    node,
                    description: description(node),
                })
                .collect(),
            devices: book.others().filter(|(_, of)| !of.host).count() as u64,
            environments: book.view().environments().values().cloned().collect(),
        }
    }

    /// Whether this end trusts no other node.
    // spec: MWIR#admission-request
    pub(super) fn is_alone(&self) -> bool {
        self.hosts.is_empty() && self.devices == 0
    }

    // spec: MWIR#admission-request
    pub(super) fn is_of_another_environment(&self, other: &Self) -> bool {
        !self.environments.is_empty()
            && !other.environments.is_empty()
            && self.environments != other.environments
    }

    fn encode(&self, out: &mut Writer<'_>) -> Encoding {
        out.i64(side::HOSTS)?.array(self.hosts.len() as u64)?;
        for host in &self.hosts {
            out.map(1 + u64::from(host.description.is_some()))?;
            out.i64(side::HOST)?.bytes(host.node.as_bytes())?;
            if let Some(description) = &host.description {
                out.i64(side::DESCRIPTION)?.str(description.as_str())?;
            }
        }
        out.i64(side::DEVICES)?.u64(self.devices)?;
        out.i64(side::ENVIRONMENTS)?
            .array(self.environments.len() as u64)?;
        for environment in &self.environments {
            out.bytes(environment.as_bytes())?;
        }
        Ok(())
    }

    /// A host or an environment that can't be read is as good as a limit, since
    /// leaving it out would hide it from whoever decides.
    // spec: MWIR#unknown-fields
    // spec: MWIR#unknown-items
    fn read(fields: &Fields<'_>) -> Result<Self, Unread> {
        let hosts = fields.maps(side::HOSTS)?.map(|host| {
            let host = host.map_err(|_| Unread::Limited)?;
            Ok(Host {
                node: host.node(side::HOST).map_err(|_| Unread::Limited)?,
                description: host.description(side::DESCRIPTION),
            })
        });
        let hosts = hosts.collect::<Result<_, Unread>>()?;
        let given = fields.items(side::ENVIRONMENTS)?.into_iter();
        let environments = given.map(|item| {
            let bytes = minicbor::Decoder::new(item).bytes().ok();
            bytes
                .and_then(Environment::from_bytes)
                .ok_or(Unread::Limited)
        });
        Ok(Self {
            hosts,
            environments: environments.collect::<Result<_, _>>()?,
            devices: fields.unsigned(side::DEVICES)?,
        })
    }
}

/// What the end that opened the connection says of itself.
pub(crate) struct Request {
    pub(super) token: Vec<u8>,
    pub(super) side: Side,
}

impl Request {
    // spec: MWIR#admission-request
    pub(super) fn encode(&self) -> Vec<u8> {
        cbor::encode(|out| {
            out.map(4)?.i64(request::TOKEN)?.bytes(&self.token)?;
            self.side.encode(out)
        })
    }

    pub(crate) fn decode(encoded: &[u8]) -> Result<Self, Unread> {
        let fields = Fields::decode(encoded)?;
        Ok(Self {
            side: Side::read(&fields)?,
            token: fields.bytes(request::TOKEN)?.to_vec(),
        })
    }
}

/// Why one node would not have another join it.
// spec: MWIR#admission-request
// spec: MSHM#joining
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The ticket can't be redeemed by this node, or not any longer.
    Ticket,
    /// The two meshes are of different environments.
    // spec: MJN#joining-two-hosts
    OtherEnvironment,
    /// One of the two holds a removal of the other, or knows it to have
    /// departed.
    Removed,
    /// Another node of the mesh has the same mesh address.
    AddressTaken,
    /// The node is joining another, or is leaving its mesh.
    Busy,
    /// The request had something that the other node's version doesn't know.
    NotUnderstood,
    /// The node that presented the ticket has to run a later version first.
    TooOld,
    /// The node that redeems the ticket is a host member that trusts others,
    /// and whatever it admits counts for itself alone.
    HostMember,
    /// The ticket is for a host member, and the node that redeems it trusts
    /// others.
    ForHostMember,
    /// The ticket is for a further identity of a node in the same mesh, and the
    /// two don't trust each other.
    NotInMesh,
    /// No reason was given, or none that this version knows.
    Unexplained,
}

impl Refusal {
    /// Those that the end which issued the ticket gives.
    const NUMBERED: [Self; 7] = [
        Self::Ticket,
        Self::OtherEnvironment,
        Self::Removed,
        Self::AddressTaken,
        Self::Busy,
        Self::NotUnderstood,
        Self::TooOld,
    ];

    fn number(self) -> Option<u64> {
        let at = Self::NUMBERED.iter().position(|other| *other == self)?;
        Some(at as u64 + 1)
    }

    fn of(number: u64) -> Self {
        let at = usize::try_from(number).ok().and_then(|n| n.checked_sub(1));
        at.and_then(|at| Self::NUMBERED.get(at).copied())
            .unwrap_or(Self::Unexplained)
    }
}

/// What the end that issued the ticket makes of the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    Accepted {
        side: Side,
        /// What it is to admit the other end as.
        node_type: NodeType,
    },
    Refused(Refusal),
}

impl Answer {
    // spec: MWIR#admission-request
    pub(super) fn encode(&self) -> Vec<u8> {
        cbor::encode(|out| {
            match self {
                Self::Accepted { side, node_type } => {
                    out.map(5)?.i64(answer::VERDICT)?.u64(answer::ACCEPTED)?;
                    side.encode(out)?;
                    out.i64(answer::NODE_TYPE)?.u64(node_type.number())?;
                }
                Self::Refused(refusal) => {
                    let reason = refusal.number();
                    out.map(1 + u64::from(reason.is_some()))?;
                    out.i64(answer::VERDICT)?.u64(answer::REFUSED)?;
                    if let Some(reason) = reason {
                        out.i64(answer::REASON)?.u64(reason)?;
                    }
                }
            }
            Ok(())
        })
    }

    pub(crate) fn decode(encoded: &[u8]) -> Result<Self, Unread> {
        let fields = Fields::decode(encoded)?;
        Ok(match fields.unsigned(answer::VERDICT)? {
            answer::ACCEPTED => match fields.node_type(answer::NODE_TYPE)? {
                GivenType::Known(node_type) => Self::Accepted {
                    side: Side::read(&fields)?,
                    node_type,
                },
                GivenType::Unknown(_) => Self::Refused(Refusal::TooOld),
            },
            answer::REFUSED => {
                let reason = fields.unsigned(answer::REASON);
                Self::Refused(reason.map_or(Refusal::Unexplained, Refusal::of))
            }
            // spec: MWIR#admission-request
            _ => Self::Refused(Refusal::Unexplained),
        })
    }
}

/// Read one map, or nothing where the other end sends none that can be read.
pub(super) async fn read_map(stream: &mut Reader) -> Option<Vec<u8>> {
    cbor::read_item(stream, MAX_MAP).await.ok()?
}

/// The front of a grant, ahead of its statements.
pub(crate) struct Head(Option<(u64, StealthSecret)>);

impl Head {
    // spec: MWIR#admission-grants
    fn encode(&self) -> Vec<u8> {
        cbor::encode(|out| {
            let Some((number, secret)) = &self.0 else {
                return out.map(0).map(drop);
            };
            out.map(2)?;
            out.i64(grant::SECRET_NUMBER)?.u64(*number)?;
            out.i64(grant::SECRET)?.bytes(secret.as_bytes())?;
            Ok(())
        })
    }

    pub(crate) fn decode(encoded: &[u8]) -> Result<Self, Unread> {
        let fields = Fields::decode(encoded)?;
        if !fields.has(grant::SECRET_NUMBER) && !fields.has(grant::SECRET) {
            return Ok(Self(None));
        }
        Ok(Self(Some((
            fields.unsigned(grant::SECRET_NUMBER)?,
            StealthSecret::from_bytes(fields.array(grant::SECRET)?),
        ))))
    }
}

/// What one end of an admission gives the other, for each to be in the other's
/// mesh.
pub(super) struct Grant {
    /// With its statement, where it has to have one.
    pub(super) secret: Option<HeldSecret>,
    pub(super) statements: Vec<Signed>,
    /// The signers of the statements of a secret in it that can't be read.
    pub(super) unread_secrets: BTreeSet<NodeId>,
}

/// A grant that is to be given, with its statements still in storage.
pub(super) struct Giving {
    pub(super) secret: Option<HeldSecret>,
    statements: Vec<ToPass>,
}

impl Giving {
    /// What `peer` is to be given, with this node's own admission of it at the
    /// front if there is one.
    // spec: MWIR#admission-grants
    pub(super) fn to(changing: &Changing, peer: NodeId, secret: Option<HeldSecret>) -> Self {
        let book = &changing.book;
        // spec: MTRU#passing-on-statements
        let mut statements = book.passing_between(0, u64::MAX, None);
        statements.retain(|held| held.is_membership());
        statements.sort_by_key(|held| !admits(held, book.primary(), peer));
        Self { secret, statements }
    }

    pub(super) async fn write(&self, inner: &Inner, passed: &mut Passed) -> io::Result<()> {
        let secret = self.secret.as_ref();
        let head = Head(secret.map(|held| (held.number, held.secret.clone())));
        passed.write_raw(&head.encode()).await?;
        for some in self.statements.chunks(READ_TOGETHER) {
            for signed in &inner.read(some).map_err(io::Error::other)? {
                passed.write(signed).await?;
            }
        }
        if let Some(signed) = secret.and_then(|held| held.signed.as_ref()) {
            passed.write(signed).await?;
        }
        passed.finish();
        Ok(())
    }
}

impl Grant {
    /// Read a grant, or say why it isn't to be acted on.
    /// `admitting` gives the two nodes of which the first has to begin by
    /// admitting the second.
    // spec: MWIR#admission-grants
    pub(super) async fn read(
        stream: &mut Reader,
        admitting: Option<[NodeId; 2]>,
    ) -> Result<Self, Unread> {
        let head = timeout(SILENCE, read_map(stream)).await.ok().flatten();
        let Head(secret) = Head::decode(&head.ok_or(Unread::Undecodable)?)?;
        let mut secret = secret.map(|(number, secret)| HeldSecret {
            number,
            secret,
            signed: None,
        });

        let mut signers = Signers::default();
        let mut statements = Vec::new();
        let mut unread_secrets = BTreeSet::new();
        loop {
            let next = timeout(SILENCE, signers.next(stream)).await;
            let Ok(Ok(next)) = next else {
                return Err(Unread::Undecodable);
            };
            let Some(signed) = next else { break };
            if statements.is_empty()
                && let Some([by, of]) = admitting
            {
                let first = signed.as_ref().map(|signed| &signed.statement);
                let first = first.filter(|first| first.signer() == by);
                let first = first.ok_or(Unread::Undecodable)?;
                if !admits(first, by, of) {
                    return Err(match is_unread_of(first, of) {
                        true => Unread::Limited,
                        false => Unread::Undecodable,
                    });
                }
            }
            let Some(signed) = signed else { continue };
            match (signed.statement.regardless_of_limits(), &mut secret) {
                (Content::Secret(said), Some(held))
                    if said.number == held.number && said.secret == held.secret =>
                {
                    held.signed = Some(signed);
                }
                (Content::Membership(_), _) => statements.push(signed),
                _ if signed.statement.is_unread_secret() => {
                    unread_secrets.insert(signed.statement.signer());
                }
                _ => {}
            }
        }
        let whole = admitting.is_none() || !statements.is_empty();
        whole
            .then_some(Self {
                secret,
                statements,
                unread_secrets,
            })
            .ok_or(Unread::Undecodable)
    }

    /// What the first statement admits a node as.
    pub(super) fn admits_as(&self, node: NodeId) -> Option<NodeType> {
        admission_of(&self.statements.first()?.statement, node).map(|said| said.node_type)
    }
}

fn admission_of(statement: &Facts, node: NodeId) -> Option<Admission> {
    let mut admits = statement.membership()?.admits.iter();
    admits.find(|said| said.node == node).copied()
}

/// Whether it may admit a node, in a way that can't be read here.
// spec: MWIR#membership-statements
fn is_unread_of(statement: &Facts, node: NodeId) -> bool {
    match statement.regardless_of_limits() {
        Content::Membership(said) => said.unread.iter().any(|said| said.node == node),
        Content::Unknown(_) => true,
        _ => false,
    }
}

fn admits(statement: &Facts, by: NodeId, of: NodeId) -> bool {
    statement.signer() == by && admission_of(statement, of).is_some_and(|said| said.node_type.host)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn side() -> Side {
        Side {
            hosts: vec![
                Host {
                    node: NodeId::from_bytes([1; 32]),
                    description: Some("Central".parse().unwrap()),
                },
                Host {
                    node: NodeId::from_bytes([2; 32]),
                    description: None,
                },
            ],
            devices: 3,
            environments: Environment::from_bytes(b"production").into_iter().collect(),
        }
    }

    // spec: MWIR#admission-request
    #[test]
    fn a_request_and_each_answer_read_back() {
        for side in [side(), Side::default()] {
            let request = Request {
                token: vec![7; 32],
                side: side.clone(),
            };
            let read = Request::decode(&request.encode()).unwrap();
            assert_eq!((read.token, read.side), (request.token, side));
        }

        let accepted =
            [NodeType::HOST_SIGNER, NodeType::HOST_MEMBER].map(|node_type| Answer::Accepted {
                side: side(),
                node_type,
            });
        let refused = Refusal::NUMBERED.into_iter().map(Answer::Refused);
        for answer in accepted.into_iter().chain(refused) {
            assert_eq!(Answer::decode(&answer.encode()), Ok(answer));
        }
        let accepted = Answer::Accepted {
            side: Side::default(),
            node_type: NodeType::HOST_MEMBER,
        };
        assert_eq!(hex::encode(accepted.encode()), "a501010280030004800502");
        let accepted = Answer::Accepted {
            side: side(),
            node_type: NodeType::HOST_SIGNER,
        };
        let node = |byte: &str| format!("015820{}", byte.repeat(32));
        assert_eq!(
            hex::encode(accepted.encode()),
            [
                "a501010282",
                &format!("a2{}026743656e7472616c", node("01")),
                &format!("a1{}", node("02")),
                "0303",
                "04814a70726f64756374696f6e",
                "0501",
            ]
            .concat()
        );
        let refused = Answer::Refused(Refusal::OtherEnvironment);
        assert_eq!(hex::encode(refused.encode()), "a201020602");
    }

    // spec: MWIR#admission-request
    // spec: MWIR#unknown-fields
    #[test]
    fn what_a_later_version_says_is_a_refusal_unless_it_can_be_ignored() {
        let decode = |text| Answer::decode(&hex::decode(text).unwrap());
        let unexplained = Ok(Answer::Refused(Refusal::Unexplained));
        assert_eq!(decode("a10109"), unexplained, "a verdict not known here");
        assert_eq!(decode("a201030601"), unexplained, "one with a reason");
        assert_eq!(decode("a201020609"), unexplained, "a reason not known here");
        assert_eq!(decode("a10102"), unexplained, "no reason");
        let more = decode("a60101028003000480050218c800");
        assert!(matches!(more, Ok(Answer::Accepted { .. })), "a field more");
        let undecodable = Err(Unread::Undecodable);
        assert_eq!(decode("a601010280030004800502"), undecodable);
        assert_eq!(decode("a0"), undecodable);
        let limited = Err(Unread::Limited);
        assert_eq!(decode("a201022000"), limited, "a limit not known here");
        assert_eq!(
            decode("a50101028003000480050a"),
            Ok(Answer::Refused(Refusal::TooOld)),
            "a type not known here"
        );
        for (hosts, environments) in [
            ("81a0", "80"),
            ("8105", "80"),
            ("80", "8105"),
            ("80", "8140"),
        ] {
            let answer = format!("a5010102{hosts}030004{environments}0502");
            let read = Answer::decode(&hex::decode(&answer).unwrap());
            assert_eq!(read, limited, "{answer}");
        }
    }

    // spec: MWIR#admission-request
    // spec: MWIR#unknown-fields
    #[test]
    fn a_request_says_whether_it_asks_for_something_not_known_here() {
        let decode = |text: &str| Request::decode(&hex::decode(text).unwrap()).map(drop);
        let node = "01".repeat(32);
        assert_eq!(decode("a4014107028003000480"), Ok(()));
        assert_eq!(decode("a501410702800300048018c800"), Ok(()), "a field more");
        for limited in [
            "a50141070280030004802000".to_owned(),
            "a12000".to_owned(),
            format!("a40141070281a2015820{node}200003000480"),
            "a40141070281a003000480".to_owned(),
            "a401410702800300048105".to_owned(),
        ] {
            assert_eq!(decode(&limited), Err(Unread::Limited), "{limited}");
        }
        for undecodable in ["a30141070280030004", "a3028003000480", "a30141070280"] {
            assert_eq!(
                decode(undecodable),
                Err(Unread::Undecodable),
                "{undecodable}"
            );
        }
    }

    // spec: MJN#joining-two-hosts
    #[test]
    fn only_two_environments_that_are_both_given_can_differ() {
        let of = |names: &[&str]| Side {
            environments: names
                .iter()
                .filter_map(|name| Environment::from_bytes(name.as_bytes()))
                .collect(),
            ..Side::default()
        };
        assert!(of(&["production"]).is_of_another_environment(&of(&["test"])));
        assert!(of(&["production", "test"]).is_of_another_environment(&of(&["test"])));
        assert!(!of(&["production"]).is_of_another_environment(&of(&["production"])));
        assert!(!of(&["production"]).is_of_another_environment(&of(&[])));
        assert!(!of(&[]).is_of_another_environment(&of(&["test"])));
    }

    // spec: MWIR#admission-grants
    #[test]
    fn a_grant_gives_a_secret_with_its_number_or_neither() {
        let decode = |text: &str| Head::decode(&hex::decode(text).unwrap());
        assert!(decode("a0").unwrap().0.is_none());
        let head = Head(Some((2, StealthSecret::from_bytes([9; 32]))));
        assert_eq!(Head::decode(&head.encode()).unwrap().0, head.0);
        assert!(decode("a10102").is_err());
        assert!(decode("a118c800").unwrap().0.is_none(), "a field more");
        assert!(matches!(decode("a12000"), Err(Unread::Limited)));
    }
}
