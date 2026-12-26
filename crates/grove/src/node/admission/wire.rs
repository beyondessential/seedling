//! What the two ends of an admission send each other.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

use tokio::time::timeout;

use crate::{
    book::Set,
    cbor,
    id::{MeshId, NodeId},
    secret::StealthSecret,
    statement::{Approval, Content, Fields, Invalid, Signed},
    trust::NodeType,
};

use super::{
    super::{
        Changing,
        streams::{Passed, Reader, Signers},
    },
    SILENCE,
};

/// More than any map here takes, with room for fields added later.
const MAX_MAP: usize = 65_536;

// spec: MWIR#admission-request
mod request {
    pub(super) const TOKEN: i64 = 1;
    pub(super) const NODES: i64 = 2;
    pub(super) const IS_HOST_SIGNER: i64 = 3;
}

// spec: MWIR#admission-request
mod answer {
    pub(super) const VERDICT: i64 = 1;
    pub(super) const REASON: i64 = 2;
    pub(super) const ADMITTED: u64 = 1;
    pub(super) const JOINS: u64 = 2;
    pub(super) const REFUSED: u64 = 3;
}

// spec: MWIR#admission-grants
mod grant {
    pub(super) const MESH: i64 = 1;
    pub(super) const SECRET_NUMBER: i64 = 2;
    pub(super) const SECRET: i64 = 3;
}

/// What the end that opened the connection says of itself.
pub(crate) struct Request {
    pub(super) token: Vec<u8>,
    pub(super) nodes: u64,
    pub(super) is_host_signer: bool,
}

impl Request {
    // spec: MWIR#admission-request
    pub(super) fn encode(&self) -> Vec<u8> {
        cbor::encode(|out| {
            out.map(3)?;
            out.i64(request::TOKEN)?.bytes(&self.token)?;
            out.i64(request::NODES)?.u64(self.nodes)?;
            out.i64(request::IS_HOST_SIGNER)?
                .bool(self.is_host_signer)?;
            Ok(())
        })
    }

    pub(crate) fn decode(encoded: &[u8]) -> Result<Self, Invalid> {
        let fields = known_fields(encoded)?;
        Ok(Self {
            token: fields.bytes(request::TOKEN)?.to_vec(),
            nodes: fields.unsigned(request::NODES)?,
            is_host_signer: fields.boolean(request::IS_HOST_SIGNER)?,
        })
    }
}

/// Why one node would not have another join it.
// spec: MWIR#admission-request
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The ticket can't be redeemed by this node, or not any longer.
    Ticket,
    /// Both meshes have several nodes, and have to be merged.
    BothHaveSeveral,
    /// The node that redeemed the ticket would have to admit the other, and is
    /// not a host signer.
    NotHostSigner,
    /// One of the two distrusts the other, or knows it to have departed.
    Distrusted,
    /// Another node of the mesh has the same mesh address.
    AddressTaken,
    /// The node is changing mesh.
    Moving,
    /// No reason was given, or none that this version knows.
    Unexplained,
}

impl Refusal {
    const NUMBERED: [Self; 6] = [
        Self::Ticket,
        Self::BothHaveSeveral,
        Self::NotHostSigner,
        Self::Distrusted,
        Self::AddressTaken,
        Self::Moving,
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    /// It admits the other, and its grant follows.
    Admitted,
    /// It is to join the mesh of the other, whose grant follows.
    Joins,
    Refused(Refusal),
}

impl Answer {
    // spec: MWIR#admission-request
    pub(super) fn encode(self) -> Vec<u8> {
        let (verdict, reason) = match self {
            Self::Admitted => (answer::ADMITTED, None),
            Self::Joins => (answer::JOINS, None),
            Self::Refused(refusal) => (answer::REFUSED, refusal.number()),
        };
        cbor::encode(|out| {
            out.map(1 + u64::from(reason.is_some()))?;
            out.i64(answer::VERDICT)?.u64(verdict)?;
            if let Some(reason) = reason {
                out.i64(answer::REASON)?.u64(reason)?;
            }
            Ok(())
        })
    }

    pub(crate) fn decode(encoded: &[u8]) -> Result<Self, Invalid> {
        let fields = known_fields(encoded)?;
        Ok(match fields.unsigned(answer::VERDICT)? {
            answer::ADMITTED => Self::Admitted,
            answer::JOINS => Self::Joins,
            // spec: MWIR#admission-request
            _ => {
                let reason = fields.unsigned(answer::REASON);
                Self::Refused(reason.map_or(Refusal::Unexplained, Refusal::of))
            }
        })
    }
}

// spec: MWIR#unknown-fields
fn known_fields(encoded: &[u8]) -> Result<Fields<'_>, Invalid> {
    let fields = Fields::decode(encoded)?;
    match fields.is_limited() {
        true => Err(Invalid::Field),
        false => Ok(fields),
    }
}

/// Read one map, or nothing where the other end sends none that can be read.
pub(super) async fn read_map(stream: &mut Reader) -> Option<Vec<u8>> {
    cbor::read_item(stream, MAX_MAP).await.ok()?
}

/// The front of a grant, ahead of its statements.
pub(crate) struct Head {
    mesh: MeshId,
    number: u64,
    secret: StealthSecret,
}

impl Head {
    // spec: MWIR#admission-grants
    fn encode(&self) -> Vec<u8> {
        cbor::encode(|out| {
            out.map(3)?;
            out.i64(grant::MESH)?.bytes(self.mesh.as_bytes())?;
            out.i64(grant::SECRET_NUMBER)?.u64(self.number)?;
            out.i64(grant::SECRET)?.bytes(self.secret.as_bytes())?;
            Ok(())
        })
    }

    pub(crate) fn decode(encoded: &[u8]) -> Result<Self, Invalid> {
        let fields = known_fields(encoded)?;
        Ok(Self {
            mesh: MeshId::from_bytes(fields.array(grant::MESH)?),
            number: fields.unsigned(grant::SECRET_NUMBER)?,
            secret: StealthSecret::from_bytes(fields.array(grant::SECRET)?),
        })
    }
}

/// Everything a node needs to be in a mesh.
pub(super) struct Grant {
    pub(super) mesh: MeshId,
    pub(super) number: u64,
    pub(super) secret: StealthSecret,
    /// The statement of the secret, which the one a mesh begins with has not.
    pub(super) signed_secret: Option<Signed>,
    /// The approval of the node being admitted comes first.
    pub(super) statements: Vec<Signed>,
}

impl Grant {
    /// What `peer` is to be given to be in this node's mesh, once `local` has
    /// approved it.
    // spec: MWIR#admission-grants
    pub(super) fn to(changing: &Changing, local: NodeId, peer: NodeId) -> Option<Self> {
        let book = &changing.book;
        let approval = book
            .list()
            .approvals_by(local)
            .find(|(_, said)| said.node == peer)
            .and_then(|(id, _)| book.signed(id))?;
        let current = book.current_secret()?;
        // spec: MTRU#passing-on-the-lists
        let keeps_all = book.standing(peer).trusted()?.signer;
        let rest = book.passing_between(0, u64::MAX, None);
        let rest = rest.into_iter().filter(|signed| {
            signed.statement.unlimited().is_about_trust()
                && (keeps_all || Set::of(signed, [local, peer]) == Set::Main)
        });

        let mut sent = BTreeSet::new();
        let statements = [approval.clone()]
            .into_iter()
            .chain(book.line_of(local))
            .chain(rest)
            .filter(|signed| sent.insert(signed.id()))
            .collect();
        Some(Self {
            mesh: book.mesh(),
            number: current.number,
            secret: current.secret.clone(),
            signed_secret: current.signed.clone(),
            statements,
        })
    }

    pub(super) async fn write(&self, passed: &mut Passed) -> io::Result<()> {
        let head = Head {
            mesh: self.mesh,
            number: self.number,
            secret: self.secret.clone(),
        };
        passed.write_raw(&head.encode()).await?;
        for signed in self.statements.iter().chain(&self.signed_secret) {
            passed.write(signed).await?;
        }
        passed.finish();
        Ok(())
    }

    /// Read a grant by `peer` to `local`, or nothing where there is any reason
    /// not to act on it.
    // spec: MWIR#admission-grants
    pub(super) async fn read(stream: &mut Reader, peer: NodeId, local: NodeId) -> Option<Self> {
        let Head {
            mesh,
            number,
            secret,
        } = Head::decode(&timeout(SILENCE, read_map(stream)).await.ok()??).ok()?;

        let mut signers = Signers::default();
        let mut statements = Vec::new();
        let mut signed_secret = None;
        while let Some(signed) = timeout(SILENCE, signers.next(stream)).await.ok()?.ok()? {
            // Whatever can't be made out may come first only by mistake.
            let Some(signed) = signed else {
                if statements.is_empty() {
                    return None;
                }
                continue;
            };
            if statements.is_empty() && !approves(&signed, mesh, peer, local) {
                return None;
            }
            if signed.statement.mesh() != mesh {
                continue;
            }
            match signed.statement.unlimited() {
                Content::Secret(said) if said.number == number && said.secret == secret => {
                    signed_secret = Some(signed);
                }
                said if said.is_about_trust() => statements.push(signed),
                _ => {}
            }
        }
        // spec: MWIR#stealth-secret-statements
        let whole = !statements.is_empty() && (number == 0 || signed_secret.is_some());
        whole.then_some(Self {
            mesh,
            number,
            secret,
            signed_secret,
            statements,
        })
    }

    /// What the node was admitted as.
    pub(super) fn node_type(&self) -> Option<NodeType> {
        approval_in(self.statements.first()?).map(|said| said.node_type)
    }

    /// The signers that the node which was admitted is to trust from here on:
    /// the one that admitted it, the one that admitted that, and so on.
    // spec: MTRU#trust-roots
    pub(super) fn line(&self, admitter: NodeId) -> BTreeMap<NodeId, NodeType> {
        let mut line = BTreeMap::new();
        let mut next = Some(admitter);
        while let Some(node) = next.filter(|node| !line.contains_key(node)) {
            // The one by the signer that let it in says who that was. Others
            // repeat it.
            let mut said: Vec<_> = self
                .statements
                .iter()
                .filter_map(|signed| Some((signed.statement.signer(), approval_in(signed)?)))
                .filter(|(_, said)| said.node == node && said.node_type.signer)
                .collect();
            said.sort_by_key(|(signer, said)| *signer != said.admitted_by);
            let Some((_, said)) = said.first() else { break };
            line.insert(node, said.node_type);
            next = Some(said.admitted_by);
        }
        line
    }
}

fn approval_in(signed: &Signed) -> Option<Approval> {
    match signed.statement.understood()? {
        Content::Approval(said) => Some(*said),
        _ => None,
    }
}

fn approves(signed: &Signed, mesh: MeshId, by: NodeId, of: NodeId) -> bool {
    signed.statement.mesh() == mesh
        && signed.statement.signer() == by
        && approval_in(signed).is_some_and(|said| said.node == of && said.node_type.host)
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: MWIR#admission-request
    #[test]
    fn a_request_and_each_answer_read_back() {
        let request = Request {
            token: vec![7; 32],
            nodes: 3,
            is_host_signer: true,
        };
        let read = Request::decode(&request.encode()).unwrap();
        assert_eq!(read.token, request.token);
        assert_eq!((read.nodes, read.is_host_signer), (3, true));

        let refused = Refusal::NUMBERED.into_iter().map(Answer::Refused);
        for answer in [Answer::Admitted, Answer::Joins].into_iter().chain(refused) {
            assert_eq!(Answer::decode(&answer.encode()), Ok(answer));
        }
        assert_eq!(hex::encode(Answer::Joins.encode()), "a10102");
        let merge = Answer::Refused(Refusal::BothHaveSeveral);
        assert_eq!(hex::encode(merge.encode()), "a201030202");
    }

    // spec: MWIR#admission-request
    // spec: MWIR#unknown-fields
    #[test]
    fn what_a_later_version_says_is_a_refusal_unless_it_can_be_ignored() {
        let decode = |text| Answer::decode(&hex::decode(text).unwrap());
        let unexplained = Ok(Answer::Refused(Refusal::Unexplained));
        assert_eq!(decode("a10109"), unexplained, "a verdict not known here");
        assert_eq!(decode("a201030209"), unexplained, "a reason not known here");
        assert_eq!(decode("a10103"), unexplained, "no reason");
        assert_eq!(decode("a201010700"), Ok(Answer::Admitted), "a field more");
        assert!(decode("a201012000").is_err(), "a limit not known here");
        assert!(decode("a0").is_err());
    }
}
