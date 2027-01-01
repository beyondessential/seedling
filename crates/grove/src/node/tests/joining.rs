//! How two nodes come to be in one mesh by a ticket.

use std::{collections::BTreeSet, time::SystemTime};

use super::{
    excluding::{TAILNET, Table, tailnet, without_tailnet},
    versions::of_another_algorithm,
    *,
};
use crate::{
    address::Place,
    key::SignerKey,
    node::{Allowance, Offer},
    state::Happening,
    statement::{Admission, Environment, Removal, encode_passed, sign_body},
    ticket::Ticket,
    transport::{Closing, Endpoint, Transport},
};

const OPERATOR: Asker = Asker::NOBODY;

fn offer(node_type: NodeType) -> Offer {
    Offer {
        node_type,
        lasts: DAY,
        places: vec![],
    }
}

impl Mesh {
    /// Deliver this many more datagrams, and then none.
    fn cuts_off_after(&self, mut passed: u32) {
        self.network.rule(move |_| match passed {
            0 => Fate::Drop,
            _ => {
                passed -= 1;
                Fate::Deliver
            }
        });
    }
}

/// A host in a mesh of one that nobody has heard of.
fn alone(network: &Mesh, seed: u8) -> Running {
    let state = Arc::new(MemoryState::default());
    begin(&*state, id(seed)).unwrap();
    let mut setup = network.setup(seed);
    setup.state = state;
    network.start(setup)
}

/// The host made from `first` or `second`, which have admitted each other under
/// a secret of their own.
fn elsewhere(network: &Mesh, seed: u8, [first, second]: [u8; 2], secret: u8) -> Running {
    let other = if seed == first { second } else { first };
    let mut saved = Saved::default();
    for change in [
        Change::Identities(vec![id(seed)]),
        Change::Secret(HeldSecret {
            number: 0,
            secret: StealthSecret::from_bytes([secret; 32]),
            signed: None,
        }),
        Change::Statement(admission(seed, other, HOST_SIGNER)),
        Change::Statement(admission(other, seed, HOST_SIGNER)),
    ] {
        saved.apply(&change);
    }
    network.restored(seed, saved)
}

impl Running {
    fn ticket(&self) -> Ticket {
        self.ticket_for(HOST_SIGNER)
    }

    fn ticket_for(&self, node_type: NodeType) -> Ticket {
        self.node
            .issue_ticket(offer(node_type), &OPERATOR)
            .unwrap()
            .1
    }

    async fn redeem(&self, ticket: &Ticket) -> Result<Redeemed, JoinError> {
        self.redeem_knowing(ticket, &[]).await
    }

    /// Redeem a ticket, with an operator having agreed to these hosts.
    async fn redeem_knowing(&self, ticket: &Ticket, seeds: &[u8]) -> Result<Redeemed, JoinError> {
        let confirmed: BTreeSet<_> = seeds.iter().copied().map(id).collect();
        self.node.redeem(ticket, &confirmed, &OPERATOR).await
    }

    /// The same node, started again from what it has saved.
    fn again(self, network: &Mesh) -> Self {
        let mut setup = network.setup(self.host);
        setup.seeds = (1..=30)
            .filter(|seed| self.state.snapshot().identities.contains(&id(*seed)))
            .collect();
        setup.state = self.state.clone();
        drop(self);
        network.start(setup)
    }

    fn trusts(&self, other: &Self) -> bool {
        self.node.standing(other.id()).trusted().is_some()
    }

    fn is_with(&self, other: &Self) -> bool {
        let current = |node: &Self| node.node.accepted_secrets()[0];
        self.trusts(other) && other.trusts(self) && current(self) == current(other)
    }
}

fn refused(joined: Result<Redeemed, JoinError>) -> Refusal {
    match joined {
        Err(JoinError::RefusedByPeer { refusal }) => refusal,
        other => panic!("expected a refusal, not {other:?}"),
    }
}

fn refused_here(joined: Result<Redeemed, JoinError>) -> Refusal {
    match joined {
        Err(JoinError::RefusedHere { refusal }) => refusal,
        other => panic!("expected a refusal, not {other:?}"),
    }
}

fn hosts(redeemed: &Redeemed) -> BTreeSet<NodeId> {
    redeemed.hosts.iter().map(|host| host.node).collect()
}

fn ids(seeds: &[u8]) -> BTreeSet<NodeId> {
    seeds.iter().copied().map(id).collect()
}

// spec: MJN#joining-two-hosts
// spec: MWIR#admission-grants
#[tokio::test(start_paused = true)]
async fn a_host_on_its_own_joins_another_on_its_own() {
    let network = Mesh::new(&[]);
    let (issuer, joiner) = (alone(&network, 1), alone(&network, 2));
    assert!(issuer.node.is_alone() && joiner.node.is_alone());
    let secret = issuer.node.accepted_secrets();

    let joined = joiner.redeem(&issuer.ticket()).await.unwrap();
    assert_eq!(
        joined,
        Redeemed {
            outcome: Outcome::Joined,
            node: id(1),
            hosts: vec![],
            devices: 0,
            removed: vec![],
        }
    );
    settle().await;

    // spec: MJN#stealth-secrets-of-two-meshes
    assert_eq!(issuer.node.accepted_secrets(), secret);
    assert_eq!(joiner.node.accepted_secrets(), secret);
    assert!(joiner.is_with(&issuer));
    assert_eq!(joiner.node.standing(id(1)), Standing::Trusted(HOST_SIGNER));
    // spec: MWIR#admission-grants
    assert!(!issuer.node.connections().is_empty());
    // spec: MJN#invites
    assert_eq!(issuer.node.invites(), []);

    let happened = joiner.state.snapshot().happened;
    assert!(happened.iter().any(|(what, _)| *what
        == Happening::Joined {
            node: id(1),
            node_type: HOST_SIGNER,
        }));
    let happened = issuer.state.snapshot().happened;
    let admitted = happened.iter().filter(|(what, _)| {
        matches!(what, Happening::NodeAdmitted { node, invite: Some(_), .. } if *node == id(2))
    });
    assert_eq!(admitted.count(), 1);
}

// spec: MJN#joining-two-hosts
#[tokio::test(start_paused = true)]
async fn a_host_on_its_own_joins_a_mesh_of_several() {
    let network = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_MEMBER]);
    let (one, issuer) = (network.node(1), network.node(2));
    let kept = issuer.reach(&one).await.unwrap();
    let joiner = alone(&network, 9);
    let joined = joiner
        .redeem(&issuer.ticket_for(HOST_MEMBER))
        .await
        .unwrap();
    assert_eq!(joined.outcome, Outcome::Joined);
    assert_eq!(hosts(&joined), ids(&[1, 3]));

    let standing = |seed| joiner.node.standing(id(seed));
    assert_eq!(standing(9), Standing::Trusted(HOST_MEMBER));
    assert_eq!(standing(1), Standing::Trusted(HOST_SIGNER));
    assert_eq!(standing(3), Standing::Trusted(HOST_MEMBER));
    assert_eq!(joiner.node.accepted_secrets(), [first_secret().id()]);
    // Those already in the mesh hear of it with nobody doing anything.
    settle().await;
    assert_eq!(one.node.standing(id(9)), Standing::Trusted(HOST_MEMBER));
    assert!(!kept.is_closed());
}

// spec: MJN#joining-two-hosts
#[tokio::test(start_paused = true)]
async fn it_does_not_matter_which_side_issues_the_ticket() {
    let network = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let issuer = alone(&network, 9);
    let redeemer = network.node(2);
    let joined = redeemer.redeem(&issuer.ticket()).await.unwrap();
    assert_eq!((joined.outcome, joined.node), (Outcome::Joined, id(9)));
    assert_eq!(hosts(&joined), ids(&[]));
    settle().await;
    assert!(issuer.is_with(&redeemer));
    // The secret it had as a mesh of one is gone, and the mesh keeps its own.
    assert_eq!(issuer.node.accepted_secrets(), [first_secret().id()]);
    assert_eq!(issuer.node.standing(id(1)), Standing::Trusted(HOST_SIGNER));
    assert_eq!(issuer.node.invites(), []);
}

// spec: MJN#joining-two-hosts
// spec: MWIR#admission-request
#[tokio::test(start_paused = true)]
async fn what_a_redeemer_refuses_changes_nothing() {
    let network = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_MEMBER]);
    let issuer = alone(&network, 9);
    let (signer, member) = (network.node(2), network.node(3));
    let held = |node: &Running| node.state.snapshot().statements.len();
    let before = [&issuer, &signer, &member].map(held);

    let joined = member.redeem(&issuer.ticket()).await;
    assert_eq!(refused_here(joined), Refusal::HostMember);
    let joined = signer.redeem(&issuer.ticket_for(HOST_MEMBER)).await;
    assert_eq!(refused_here(joined), Refusal::ForHostMember);

    assert_eq!([&issuer, &signer, &member].map(held), before);
    assert!(issuer.node.is_alone());
}

// spec: MJN#joining-two-hosts
// spec: MJN#stealth-secrets-of-two-meshes
#[tokio::test(start_paused = true)]
async fn two_meshes_become_one_once_an_operator_agrees() {
    // Either side's secret can be the one that goes ahead.
    for (other_secret, theirs_goes_ahead) in [(1, true), (7, false)] {
        let network = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, DEVICE_MEMBER]);
        let (one, redeemer) = (network.node(1), network.node(2));
        redeemer.reach(&one).await.unwrap();
        let start = |seed| elsewhere(&network, seed, [20, 21], other_secret);
        let (issuer, far) = (start(20), start(21));
        far.reach(&issuer).await.unwrap();
        settle().await;

        let ticket = issuer.ticket();
        let asked = redeemer.redeem(&ticket).await.unwrap();
        assert_eq!(asked.outcome, Outcome::Unconfirmed);
        assert_eq!(hosts(&asked), ids(&[21]));
        assert!(!issuer.trusts(&redeemer) && !redeemer.trusts(&issuer));
        // Agreeing to some other host is not agreeing to this one.
        let asked = redeemer.redeem_knowing(&ticket, &[20]).await.unwrap();
        assert_eq!(asked.outcome, Outcome::Unconfirmed);

        let joined = redeemer.redeem_knowing(&ticket, &[21]).await.unwrap();
        assert_eq!(joined.outcome, Outcome::Joined);
        settle().await;
        let ahead = match theirs_goes_ahead {
            true => StealthSecret::from_bytes([other_secret; 32]).id(),
            false => first_secret().id(),
        };
        for node in [&one, &redeemer, &issuer, &far] {
            assert_eq!(node.node.accepted_secrets()[0], ahead);
            for seed in [1, 2, 20, 21] {
                let standing = node.node.standing(id(seed));
                assert_eq!(standing, Standing::Trusted(HOST_SIGNER));
            }
            assert!(node.node.standing(id(3)).trusted().is_some());
        }
        assert!(far.reach(&one).await.is_ok());
    }
}

fn of_environment(node: Running, seed: u8, name: &[u8]) -> Running {
    let said = Membership {
        environment: Environment::from_bytes(name),
        ..Membership::default()
    };
    let signed = Signed::by(&identity(seed), Content::Membership(said));
    node.takes_in(signed);
    node
}

// spec: MJN#joining-two-hosts
// spec: MWIR#admission-request
#[tokio::test(start_paused = true)]
async fn meshes_of_different_environments_are_never_joined() {
    let network = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    // 1 is a Canopy node of the redeemer's mesh, and 21 of the issuer's.
    let redeemer = of_environment(network.node(2), 1, b"production");
    let issuer = elsewhere(&network, 20, [20, 21], 7);
    let issuer = of_environment(issuer, 21, b"test");
    let joined = redeemer.redeem_knowing(&issuer.ticket(), &[21]).await;
    assert_eq!(refused(joined), Refusal::OtherEnvironment);
    assert!(!issuer.trusts(&redeemer) && !redeemer.trusts(&issuer));

    // One that is of none joins either.
    let newcomer = alone(&network, 9);
    assert!(newcomer.redeem(&issuer.ticket()).await.is_ok());
    // spec: MSHM#joining
    let joined = redeemer.redeem_knowing(&newcomer.ticket(), &[20, 21]).await;
    assert_eq!(refused(joined), Refusal::OtherEnvironment);
}

// spec: MJN#joining-two-hosts
#[tokio::test(start_paused = true)]
async fn a_host_on_its_own_removes_whatever_hosts_the_other_has_removed() {
    for issuer_is_alone in [false, true] {
        let network = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER, DEVICE_MEMBER]);
        let one = network.node(1);
        one.remove(3);
        one.remove(4);
        let newcomer = alone(&network, 9);
        let removed = match issuer_is_alone {
            true => one.redeem(&newcomer.ticket()).await.unwrap().removed,
            false => newcomer.redeem(&one.ticket()).await.unwrap().removed,
        };
        settle().await;
        // What it goes by of the device is the other host's word, as ever.
        assert_eq!(removed, if issuer_is_alone { vec![] } else { vec![id(3)] });
        assert_eq!(newcomer.node.standing(id(3)), Standing::Removed);
        assert_eq!(newcomer.node.standing(id(4)), Standing::Removed);
        let removals = newcomer.node.removals();
        let signers = |seed| {
            let held = removals.iter().find(|held| held.node == id(seed)).unwrap();
            assert_eq!(held.state, RemovalState::Removed);
            held.signers.iter().copied().collect::<BTreeSet<_>>()
        };
        assert!(signers(3).contains(&id(9)));
        assert_eq!(signers(4), ids(&[1]));
        let pending = |what: &Happening| matches!(what, Happening::RemovalPending { .. });
        let happened = newcomer.state.snapshot().happened;
        assert!(!happened.iter().any(|(what, _)| pending(what)));
    }
}

// spec: MJN#joining-two-hosts
// spec: MWIR#admission-grants
#[tokio::test(start_paused = true)]
async fn a_host_that_was_away_for_every_rotation_comes_back_by_a_ticket() {
    let network = Mesh::new(&[HOST_SIGNER, HOST_MEMBER]);
    let one = network.node(1);
    let away = network.node(2);
    one.node.rotate_secret(&OPERATOR).unwrap();
    one.node.rotate_secret(&OPERATOR).unwrap();
    one.node.end_former_secrets(&OPERATOR).unwrap();
    assert!(away.reach(&one).await.is_err());

    // The type the ticket is for doesn't matter.
    let renewed = away.redeem(&one.ticket_for(HOST_SIGNER)).await.unwrap();
    assert_eq!(renewed.outcome, Outcome::Renewed);
    assert_eq!(one.node.standing(id(2)), Standing::Trusted(HOST_MEMBER));
    assert_eq!(
        away.node.accepted_secrets()[0],
        one.node.accepted_secrets()[0]
    );
    settle().await;
    assert!(!away.node.connections().is_empty());
    assert_eq!(one.node.invites(), []);
}

// spec: MJN#admission
// spec: MWIR#admission-request
#[tokio::test(start_paused = true)]
async fn a_removed_node_is_not_let_back_in() {
    let network = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let one = network.node(1);
    one.remove(2);
    let ticket = one.ticket();
    let two = network.node(2);
    assert_eq!(refused(two.redeem(&ticket).await), Refusal::Removed);

    // Nor does it get in by having begun again under the same key.
    let two = alone(&network, 2);
    assert_eq!(refused(two.redeem(&ticket).await), Refusal::Removed);

    // The node that removed another doesn't go to it either.
    let joined = one.redeem(&two.ticket()).await;
    assert_eq!(refused_here(joined), Refusal::Removed);
}

// spec: MJN#invites
#[tokio::test(start_paused = true)]
async fn a_ticket_admits_one_node_while_it_lasts() {
    let network = Mesh::new(&[]);
    let issuer = alone(&network, 1);
    let ticket = issuer.ticket();
    let first = alone(&network, 2);
    first.redeem(&ticket).await.unwrap();
    // The first is kept from coming in under the mesh's own secret, so the
    // ticket is held for it.
    network
        .network
        .rule(|datagram| match datagram.from == address(2) {
            true => Fate::Drop,
            false => Fate::Deliver,
        });

    let second = alone(&network, 3);
    let held = issuer.node.invites();
    assert_eq!(held[0].held_for, Some(id(2)));
    settle().await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(refused(second.redeem(&ticket).await), Refusal::Ticket);

    network.network.rule(|_| Fate::Deliver);
    first.reach(&issuer).await.unwrap();
    settle().await;
    let used = second.redeem(&ticket).await;
    assert!(matches!(used, Err(JoinError::NoAnswer { .. })), "{used:?}");

    let ticket = issuer.ticket();
    let [invite] = &issuer.node.invites()[..] else {
        panic!("expected one invite");
    };
    assert!(issuer.node.cancel_invite(invite.id, &OPERATOR).unwrap());
    assert!(!issuer.node.cancel_invite(invite.id, &OPERATOR).unwrap());
    let cancelled = second.redeem(&ticket).await;
    assert!(matches!(cancelled, Err(JoinError::NoAnswer { .. })));
}

// spec: MJN#invites
// spec: MCON#hiding
#[tokio::test(start_paused = true)]
async fn an_expired_ticket_gets_no_answer_at_all() {
    let network = Mesh::new(&[]);
    let issuer = alone(&network, 1);
    let ticket = issuer.ticket();
    {
        // The clock moves on under a node that is running, with nothing to have
        // it look at its invites.
        let mut changing = issuer.node.inner.changing.lock().unwrap();
        let mut invite = changing.book.invites().next().unwrap().clone();
        invite.expires_at = SystemTime::now() - Duration::from_secs(1);
        let held = changing.save(|changing| changing.book.hold_invite(invite.clone(), &OPERATOR));
        held.unwrap();
    }
    network.network.forget();
    let late = alone(&network, 2).redeem(&ticket).await;
    assert!(matches!(late, Err(JoinError::NoAnswer { .. })), "{late:?}");
    assert_eq!(network.network.sent_by(address(1)), []);
    assert_eq!(issuer.state.snapshot().invites.len(), 0);
}

// spec: MJN#invites
#[tokio::test(start_paused = true)]
async fn a_ticket_can_only_be_issued_by_and_for_the_right_nodes() {
    let network = Mesh::new(&[HOST_SIGNER, HOST_MEMBER]);
    let (one, two) = (network.node(1), network.node(2));
    let issue = |node: &Running, offer| node.node.issue_ticket(offer, &OPERATOR).err();
    assert!(matches!(
        issue(&two, offer(HOST_MEMBER)),
        Some(InviteError::NotAllowed)
    ));
    assert!(matches!(
        issue(&one, offer(DEVICE_MEMBER)),
        Some(InviteError::NotAllowed)
    ));
    let lasting = |days| Offer {
        lasts: DAY * days,
        ..offer(HOST_MEMBER)
    };
    assert!(matches!(issue(&one, lasting(0)), Some(InviteError::Lasts)));
    assert!(matches!(issue(&one, lasting(31)), Some(InviteError::Lasts)));
    assert!(issue(&one, lasting(30)).is_none());
    let held = one.node.invites();
    let lasts = held[0].expires_at.duration_since(held[0].issued_at);
    assert_eq!(lasts.unwrap(), DAY * 30);

    one.node.announce(Announces::default()).unwrap();
    assert!(matches!(
        issue(&one, offer(HOST_MEMBER)),
        Some(InviteError::NowhereToGo)
    ));
    let given = Offer {
        places: vec![Place::Address(address(200))],
        ..offer(HOST_MEMBER)
    };
    let (_, ticket) = one.node.issue_ticket(given, &OPERATOR).unwrap();
    assert_eq!(ticket.addresses, [address(200)]);
    let own = one.redeem(&ticket).await;
    assert!(matches!(own, Err(JoinError::Own)), "{own:?}");
}

// spec: MCON#finding-peers
// spec: MWIR#tickets
#[tokio::test(start_paused = true)]
async fn a_ticket_can_be_redeemed_by_a_name_alone() {
    let network = Mesh::new(&[]);
    let issuer = alone(&network, 1);
    let mut ticket = issuer.ticket();
    ticket.addresses.clear();
    ticket.names.push(name("central.example.org"));

    let state = Arc::new(MemoryState::default());
    begin(&*state, id(2)).unwrap();
    let loopback = "127.0.0.1:6374".parse().unwrap();
    let names = Names::default();
    names.point("central.example.org", [loopback, address(77), address(1)]);
    let config = Config {
        identities: vec![identity(2)],
        announces: Announces::default(),
        state,
        resolver: Arc::new(names),
        networks: vec![],
        excluded: Excluded::default(),
        routes: Arc::new(AnyRoute),
        finds_hosts: false,
        relaying: RelaySettings::default(),
        limits: Limits::default(),
    };
    let socket = network.network.socket(address(2));
    let (joiner, _events) = Node::start(socket, config).unwrap();
    let joined = joiner.redeem(&ticket, &BTreeSet::new(), &OPERATOR).await;
    assert_eq!(joined.unwrap().outcome, Outcome::Joined);
    let sent = network.network.sent_by(address(2));
    assert!(sent.iter().all(|datagram| datagram.to != loopback));
}

/// A host in a mesh of one, and another that leaves out the tailnet that the
/// first can be reached over too.
fn keeping_off_beside_another(names: Names) -> (Mesh, Running, Running) {
    let network = Mesh::new(&[]);
    network.network.also_at(address(1), tailnet(1));
    let (issuer, joiner) = (alone(&network, 1), alone(&network, 2));
    let state = joiner.state.clone();
    drop(joiner);
    let joiner = network.start(Setup {
        state,
        resolver: Arc::new(names),
        routes: Arc::new(Table::default()),
        excluded: Excluded {
            addresses: BTreeSet::from([tailnet(2).ip()]),
            ..without_tailnet()
        },
        ..network.setup(2)
    });
    (network, issuer, joiner)
}

// spec: MCON#finding-peers
// spec: MWIR#tickets
// spec: MSHM#joining
#[tokio::test(start_paused = true)]
async fn a_ticket_that_leads_only_by_an_excluded_interface_reaches_nobody() {
    let names = Names::default();
    names.point("tailnet.example.org", [tailnet(1)]);
    names.point("both.example.org", [tailnet(1), address(77)]);
    let (network, issuer, joiner) = keeping_off_beside_another(names);
    let mut ticket = issuer.ticket();
    ticket.addresses = vec![tailnet(1)];
    ticket.names = vec![name("tailnet.example.org")];
    let nobody_at = async |ticket: &Ticket| match joiner.redeem(ticket).await {
        Err(JoinError::NoAnswer { sought }) => sought,
        other => panic!("{other:?}"),
    };
    let only_left_out = Sought {
        tried: vec![],
        left_out: BTreeMap::from([(tailnet(1), TAILNET)]),
    };
    assert_eq!(nobody_at(&ticket).await, only_left_out);

    // One of the addresses a name led to was tried, and another led nowhere.
    let tried = [name("both.example.org"), name("nowhere.example.org")];
    ticket.names.extend(tried.clone());
    let tried = Sought {
        tried: tried.map(Place::Name).to_vec(),
        ..only_left_out
    };
    assert_eq!(nobody_at(&ticket).await, tried);
    let sent = network.network.sent_by(address(2));
    assert!(sent.iter().all(|datagram| datagram.to != tailnet(1)));
}

// spec: MCON#finding-peers
#[tokio::test(start_paused = true)]
async fn a_ticket_from_a_peer_is_redeemed_wherever_that_peer_was_given_to_be() {
    let names = Names::default();
    names.point("one.example.org", [tailnet(1)]);
    let (_network, issuer, joiner) = keeping_off_beside_another(names);
    joiner.redeem(&issuer.ticket()).await.unwrap();

    let address = Place::Address(tailnet(1));
    let other_port = Place::Address(SocketAddr::new(tailnet(1).ip(), 7000));
    let named = Place::Name(name("one.example.org"));
    for (told, given, is_redeemed) in [
        (&address, None, false),
        (&address, Some((1, &address)), true),
        (&address, Some((1, &other_port)), true),
        (&address, Some((3, &address)), false),
        (&named, Some((1, &address)), false),
        (&named, Some((1, &named)), true),
        // The name leads there too.
        (&address, Some((1, &named)), true),
    ] {
        let given = given.map(|(node, place)| (id(node), vec![place.clone()]));
        joiner.node.try_also(given.into_iter().collect());
        let mut ticket = issuer.ticket();
        (ticket.addresses, ticket.names) = Place::split([told.clone()]);
        let redeemed = joiner.redeem(&ticket).await;
        match is_redeemed {
            true => assert_eq!(redeemed.unwrap().outcome, Outcome::Renewed, "{told:?}"),
            false => assert!(
                matches!(redeemed, Err(JoinError::NoAnswer { .. })),
                "{told:?}: {redeemed:?}"
            ),
        }
    }
}

// spec: MSHM#joining
#[tokio::test(start_paused = true)]
async fn an_exchange_that_is_cut_off_says_what_was_tried_and_what_was_left_out() {
    let mut cuts = 0;
    for passed in 0.. {
        let (network, issuer, joiner) = keeping_off_beside_another(Names::default());
        let mut ticket = issuer.ticket();
        ticket.addresses = vec![address(1), tailnet(1)];
        network.cuts_off_after(passed);
        let sought = match joiner.redeem(&ticket).await {
            Ok(_) => break,
            Err(JoinError::CutOff { sought }) => {
                cuts += 1;
                sought
            }
            Err(JoinError::NoAnswer { sought }) => sought,
            Err(other) => panic!("cut off after {passed}: {other:?}"),
        };
        assert_eq!(
            sought,
            Sought {
                tried: vec![Place::Address(address(1))],
                left_out: BTreeMap::from([(tailnet(1), TAILNET)]),
            },
            "cut off after {passed}"
        );
    }
    assert!(cuts > 0);
}

// spec: MWIR#tickets
// spec: MPRC#excluded-interfaces
#[tokio::test(start_paused = true)]
async fn a_ticket_says_nothing_of_an_excluded_address() {
    let network = Mesh::new(&[]);
    let issuer = alone(&network, 1);
    let announced = Announces {
        addresses: vec![address(1), tailnet(1)],
        ..Announces::default()
    };
    issuer.node.announce(announced).unwrap();
    issuer.node.exclude(without_tailnet()).unwrap();
    assert_eq!(issuer.ticket().addresses, [address(1)]);

    let only = Announces {
        addresses: vec![tailnet(1)],
        ..Announces::default()
    };
    issuer.node.announce(only).unwrap();
    let issued = issuer.node.issue_ticket(offer(HOST_SIGNER), &OPERATOR);
    assert!(matches!(issued, Err(InviteError::NowhereToGo)));
}

// spec: MJN#joining-two-hosts
// spec: MWIR#admission-request
#[tokio::test(start_paused = true)]
async fn two_hosts_that_redeem_each_others_tickets_at_once_both_refuse() {
    let network = Mesh::new(&[]);
    let (one, two) = (alone(&network, 1), alone(&network, 2));
    let (of_one, of_two) = (one.ticket(), two.ticket());
    let (first, second) = tokio::join!(one.redeem(&of_two), two.redeem(&of_one));
    assert_eq!(refused(first), Refusal::Busy);
    assert_eq!(refused(second), Refusal::Busy);
    assert!(one.redeem(&of_two).await.is_ok());
    settle().await;
    assert!(one.is_with(&two));
}

/// Which of the two ends of an admission trust others, from the start.
#[derive(Clone, Copy)]
enum HasOthers {
    Issuer,
    Redeemer,
    Both,
    Neither,
}

/// Cut an admission off after each number of datagrams, and see that trying
/// again finishes it.
// spec: MJN#invites
// spec: MWIR#admission
async fn cut_off_everywhere(ends: HasOthers, restarts: bool) {
    let mut cuts = 0;
    for passed in 0.. {
        let network = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
        let (issuer, redeemer) = match ends {
            HasOthers::Issuer => (network.node(1), alone(&network, 9)),
            HasOthers::Redeemer => (alone(&network, 9), network.node(1)),
            HasOthers::Both => (elsewhere(&network, 9, [9, 10], 7), network.node(1)),
            HasOthers::Neither => (alone(&network, 9), alone(&network, 1)),
        };
        let ticket = issuer.ticket();
        network.cuts_off_after(passed);
        let done = redeemer.redeem_knowing(&ticket, &[10]).await.is_ok();
        tokio::time::sleep(Duration::from_secs(120)).await;
        network.network.rule(|_| Fate::Deliver);
        cuts += u32::from(!done);

        let go_on = |node: Running| match restarts {
            true => node.again(&network),
            false => node,
        };
        let (issuer, redeemer) = (go_on(issuer), go_on(redeemer));
        let context = format!("cut off after {passed}");
        if !issuer.is_with(&redeemer) {
            assert!(!done, "{context}");
            let again = redeemer.redeem_knowing(&ticket, &[2, 10]).await;
            again.expect(&context);
        }
        let (issuer, redeemer) = (go_on(issuer), go_on(redeemer));
        assert!(issuer.is_with(&redeemer), "{context}");
        if !matches!(ends, HasOthers::Neither) {
            // Whichever side it is, the others keep the secret they had.
            let current = issuer.node.accepted_secrets()[0];
            assert_eq!(current, first_secret().id(), "{context}");
        }
        settle().await;
        issuer.reach(&redeemer).await.expect(&context);
        settle().await;
        assert_eq!(issuer.node.invites(), [], "{context}");
        if done {
            break;
        }
    }
    assert!(cuts > 5, "only {cuts} places to be cut off at");
}

#[tokio::test(start_paused = true)]
async fn joining_a_mesh_can_be_cut_off_at_any_point() {
    cut_off_everywhere(HasOthers::Issuer, false).await;
    cut_off_everywhere(HasOthers::Issuer, true).await;
}

#[tokio::test(start_paused = true)]
async fn a_mesh_joining_a_host_on_its_own_can_be_cut_off_at_any_point() {
    cut_off_everywhere(HasOthers::Redeemer, false).await;
    cut_off_everywhere(HasOthers::Redeemer, true).await;
}

#[tokio::test(start_paused = true)]
async fn two_meshes_joining_can_be_cut_off_at_any_point() {
    cut_off_everywhere(HasOthers::Both, false).await;
    cut_off_everywhere(HasOthers::Both, true).await;
}

#[tokio::test(start_paused = true)]
async fn two_hosts_on_their_own_joining_can_be_cut_off_at_any_point() {
    cut_off_everywhere(HasOthers::Neither, false).await;
    cut_off_everywhere(HasOthers::Neither, true).await;
}

// spec: MIDN#several-identities
#[tokio::test(start_paused = true)]
async fn a_host_member_has_a_further_identity_admitted_by_a_ticket() {
    let network = Mesh::new(&[HOST_SIGNER, HOST_MEMBER]);
    let (one, two) = (network.node(1), network.node(2));
    let kept = two.reach(&one).await.unwrap();
    let ticket = one.ticket();
    let added = two.node.redeem_for(identity(12), &ticket, &OPERATOR).await;
    assert_eq!(added.unwrap().outcome, Outcome::Renewed);
    assert_eq!(two.node.identities(), [id(2), id(12)]);
    assert!(!kept.is_closed());
    let further = one.node.connect(Some(id(12)), &two.at()).await.unwrap();
    assert_eq!(further.peer_type(), HOST_SIGNER);
    settle().await;
    assert_eq!(one.node.invites(), []);

    // It signs as a signer only once that identity is primary.
    let issue = || two.node.issue_ticket(offer(HOST_MEMBER), &OPERATOR);
    assert!(matches!(issue(), Err(InviteError::NotAllowed)));
    two.node.make_primary(id(12), &OPERATOR).unwrap();
    assert_eq!(issue().unwrap().1.node, id(12));
    // spec: MTRU#trusted-nodes
    assert_eq!(two.node.standing(id(12)), Standing::Trusted(HOST_SIGNER));
    assert_eq!(two.node.standing(id(1)), Standing::Trusted(HOST_SIGNER));

    let two = two.again(&network);
    assert_eq!(two.node.identities(), [id(12), id(2)]);
}

// spec: MSHM#identities
#[tokio::test(start_paused = true)]
async fn a_further_identity_is_not_admitted_to_another_mesh() {
    let network = Mesh::new(&[HOST_SIGNER, HOST_MEMBER]);
    let two = network.node(2);
    let elsewhere = alone(&network, 9);
    let ticket = elsewhere.ticket();
    let added = two.node.redeem_for(identity(12), &ticket, &OPERATOR).await;
    assert_eq!(refused_here(added), Refusal::NotInMesh);
    assert_eq!(two.node.identities(), [id(2)]);
    assert!(elsewhere.node.is_alone());
}

// spec: MIDN#several-identities
#[tokio::test(start_paused = true)]
async fn a_host_signer_admits_a_further_identity_of_its_own() {
    let network = Mesh::new(&[HOST_SIGNER, HOST_MEMBER]);
    let (one, two) = (network.node(1), network.node(2));
    let kept = two.reach(&one).await.unwrap();
    one.node.admit_own(identity(12), &OPERATOR).unwrap();
    assert!(matches!(
        two.node.admit_own(identity(13), &OPERATOR),
        Err(ChangeError::NotHostSigner)
    ));
    settle().await;
    assert_eq!(two.node.standing(id(12)), Standing::Trusted(HOST_SIGNER));
    let further = two.node.connect(Some(id(12)), &one.at()).await.unwrap();
    assert_eq!(further.peer(), id(12));
    assert!(!kept.is_closed());

    one.node.make_primary(id(12), &OPERATOR).unwrap();
    one.node.give_up(id(1), true, &OPERATOR).await.unwrap();
    settle().await;
    assert_eq!(two.node.standing(id(1)), Standing::Departed);
    assert_eq!(two.node.standing(id(12)), Standing::Trusted(HOST_SIGNER));
    assert_eq!(one.node.standing(id(2)), Standing::Trusted(HOST_MEMBER));
}

// spec: MSHM#listing-invites
#[tokio::test(start_paused = true)]
async fn an_invite_goes_with_the_identity_it_names() {
    let network = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let one = network.node(1);
    let ticket = one.ticket();
    one.node.admit_own(identity(12), &OPERATOR).unwrap();
    assert_eq!(one.node.invites().len(), 1);
    one.node.make_primary(id(12), &OPERATOR).unwrap();
    assert_eq!(one.node.invites(), []);
    let happened = one.state.snapshot().happened;
    let cancelled = |what: &Happening| matches!(what, Happening::InviteCancelled { .. });
    assert_eq!(
        happened.iter().filter(|(what, _)| cancelled(what)).count(),
        1
    );
    let late = alone(&network, 9).redeem(&ticket).await;
    assert!(matches!(late, Err(JoinError::NoAnswer { .. })), "{late:?}");
}

/// A connection under a ticket's secret that says whatever a test has it say.
async fn say(node: &Running, ticket: &Ticket, said: &[u8]) -> (noq::Connection, Vec<u8>) {
    let inner = &node.node.inner;
    let (address, secret) = (ticket.addresses[0], ticket.secret.clone());
    let shaken = inner.call(address, secret, node.id(), Some(ticket.node));
    let quic = shaken.await.ok().unwrap().quic;
    let (mut send, mut receive) = quic.open_bi().await.unwrap();
    send.write_all(said).await.unwrap();
    let _ = send.finish();
    let answer = receive.read_to_end(1000).await.unwrap_or_default();
    (quic, answer)
}

// spec: MWIR#admission
// spec: MJN#admission
#[tokio::test(start_paused = true)]
async fn only_an_admission_with_the_right_token_does_anything_under_a_tickets_secret() {
    let network = Mesh::new(&[]);
    let (issuer, other) = (alone(&network, 1), alone(&network, 2));
    let ticket = issuer.ticket();
    let request = |token: u8| {
        let mut said = vec![5, 0xa4, 1, 0x58, 32];
        said.extend([token; 32]);
        said.extend([2, 0x80, 3, 0, 4, 0x80]);
        said
    };
    let (quic, answer) = say(&other, &ticket, &request(0)).await;
    assert_eq!(hex::encode(answer), "a201020601");
    drop(quic);
    for said in [&[2][..], &[5, 0xa0], &[5, 0xff], &[]] {
        let (quic, answer) = say(&other, &ticket, said).await;
        assert!(answer.is_empty());
        let closed = End::of(&quic.closed().await);
        assert_eq!(closed, End::Refused);
    }
    assert!(issuer.node.is_alone());
    assert!(issuer.node.connections().is_empty());
    other.redeem(&ticket).await.unwrap();
}

// spec: MWIR#admission-request
// spec: MWIR#unknown-fields
#[tokio::test(start_paused = true)]
async fn a_request_with_something_not_known_here_is_refused_and_leaves_the_ticket() {
    let network = Mesh::new(&[]);
    let (issuer, other) = (alone(&network, 1), alone(&network, 2));
    let ticket = issuer.ticket();
    let token = hex::encode(ticket.token.as_bytes());
    for said in [
        format!("a5015820{token}0280030004802000"),
        format!("a4015820{token}0281a003000480"),
        format!("a4015820{token}02800300048105"),
    ] {
        let said = [&[5][..], &hex::decode(said).unwrap()].concat();
        let (_, answer) = say(&other, &ticket, &said).await;
        assert_eq!(hex::encode(answer), "a201020606");
    }
    assert!(issuer.node.is_alone());
    other.redeem(&ticket).await.unwrap();
}

// spec: MWIR#admission
// spec: MWIR#closing-connections
#[tokio::test(start_paused = true)]
async fn a_grant_with_something_not_known_here_ends_the_admission_as_of_another_version() {
    let network = Mesh::new(&[]);
    let (issuer, other) = (alone(&network, 1), alone(&network, 2));
    let ticket = issuer.ticket();
    let mut said = hex::decode("05a4015820").unwrap();
    said.extend(ticket.token.as_bytes());
    said.extend([2, 0x80, 3, 0, 4, 0x80]);
    // The grant, with a field whose key is -1.
    said.extend([0xa1, 0x20, 0]);
    let (quic, _) = say(&other, &ticket, &said).await;
    assert_eq!(End::of(&quic.closed().await), End::Incompatible);
    assert!(issuer.node.is_alone());
}

/// Redeem a ticket where its issuer is played by a test, which answers with
/// this or closes with a code, with an operator having agreed to these hosts.
/// Gives how the connection ended for the issuer too, where the redeemer ended
/// it.
async fn played_issuer(
    network: &Mesh,
    [issuer, other]: [&Running; 2],
    confirmed: &[u8],
    answer: Result<&[u8], Closing>,
) -> (JoinError, End) {
    let mut ticket = issuer.ticket();
    ticket.addresses = vec![address(9)];
    let endpoint = Endpoint::new(network.network.socket(address(9)), None).unwrap();
    let allowance = Allowance {
        streams: 10_u32.into(),
        stream_waiting: 1_000_000_u32.into(),
        waiting: 1_000_000_u32.into(),
    };
    let nodes = vec![issuer.id()];
    let played = Transport::new(Arc::new(endpoint), nodes.clone(), true, allowance, 10).unwrap();
    played.accept_secrets(nodes, vec![ticket.secret.clone()]);
    let plays = async {
        let handshake = issuer.node.inner.handshake(issuer.id(), None);
        let arrival = played.next().await.unwrap();
        let quic = arrival.accept(handshake.server()).unwrap().await.unwrap();
        let (mut send, _receive) = quic.accept_bi().await.unwrap();
        match answer {
            Ok(answer) => {
                send.write_all(answer).await.unwrap();
                let _ = send.finish();
            }
            Err(closing) => quic.close(closing.code(), b""),
        }
        End::of(&quic.closed().await)
    };
    let (joined, end) = tokio::join!(other.redeem_knowing(&ticket, confirmed), plays);
    (joined.unwrap_err(), end)
}

async fn answered_with(answer: Result<&str, Closing>) -> (JoinError, End) {
    let network = Mesh::new(&[]);
    let (issuer, other) = (alone(&network, 1), alone(&network, 2));
    let answer = answer.map(|answer| hex::decode(answer).unwrap());
    let answer = answer.as_deref().map_err(|closing| *closing);
    played_issuer(&network, [&issuer, &other], &[], answer).await
}

/// What is wrong with the statement of the secret in a grant.
#[derive(Clone, Copy, Debug)]
enum Misstated {
    /// It has a field with a negative key, and its signer is the other end.
    Limited,
    /// It is by a signer that the receiving end trusts, whose key is of an
    /// algorithm not known here.
    OtherAlgorithm,
    /// It has a field with a negative key, and nobody trusts its signer.
    Untrusted,
}

const MISSTATED: [Misstated; 3] = [
    Misstated::Limited,
    Misstated::OtherAlgorithm,
    Misstated::Untrusted,
];

/// A grant of a secret that goes ahead of any a test begins with, as `sender`
/// would give it to `receiver`, after these statements.
fn misstating(
    misstated: Misstated,
    sender: u8,
    (receiver, own): (&Running, u8),
    mut grant: Vec<u8>,
) -> Vec<u8> {
    let secret = [8; 32];
    let (key, signer) = match misstated {
        Misstated::Limited => (identity(sender).public().encoded().to_vec(), sender),
        Misstated::OtherAlgorithm => (of_another_algorithm(identity(5).public().encoded()), 5),
        Misstated::Untrusted => (identity(6).public().encoded().to_vec(), 6),
    };
    let signer_id = SignerKey::decode(&key).unwrap().node_id();
    if matches!(misstated, Misstated::OtherAlgorithm) {
        let said = Membership {
            admits: vec![Admission::new(signer_id, HOST_SIGNER)],
            ..Membership::default()
        };
        receiver.takes_in(Signed::by(&identity(own), Content::Membership(said)));
    }
    let limited = !matches!(misstated, Misstated::OtherAlgorithm);
    let body = cbor::encode(|out| {
        out.map(4 + u64::from(limited))?;
        out.u8(1)?.u8(2)?.u8(3)?.bytes(signer_id.as_bytes())?;
        out.u8(4)?.u16(1000)?.u8(5)?.bytes(&secret)?;
        if limited {
            out.i8(-9)?.u8(0)?;
        }
        Ok(())
    });
    let head = cbor::encode(|out| {
        out.map(2)?.u8(1)?.u16(1000)?.u8(2)?.bytes(&secret)?;
        Ok(())
    });
    let statement = sign_body(&identity(signer), &body);
    grant.splice(0..0, head.iter().copied());
    grant.extend(encode_passed(Some(&key), &statement).iter());
    grant
}

// spec: MWIR#admission
// spec: MWIR#admission-grants
#[tokio::test(start_paused = true)]
async fn an_opener_s_secret_statement_that_cannot_be_read_is_of_another_version() {
    for misstated in MISSTATED {
        let network = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
        let (issuer, other) = (network.node(1), alone(&network, 3));
        let ticket = issuer.ticket();
        let mut said = vec![5, 0xa4, 1, 0x58, 32];
        said.extend(ticket.token.as_bytes());
        said.extend([2, 0x81, 0xa1, 1, 0x58, 32]);
        said.extend(id(4).as_bytes());
        said.extend([3, 0, 4, 0x80]);
        said.extend(misstating(misstated, 3, (&issuer, 1), Vec::new()));
        let (quic, _) = say(&other, &ticket, &said).await;
        let expected = match misstated {
            Misstated::Untrusted => End::Refused,
            _ => End::Incompatible,
        };
        assert_eq!(End::of(&quic.closed().await), expected, "{misstated:?}");
        assert!(!issuer.trusts(&other), "{misstated:?}");
    }
}

// spec: MWIR#admission
// spec: MWIR#admission-grants
// spec: MWIR#versions-that-do-not-work-together
#[tokio::test(start_paused = true)]
async fn an_acceptor_s_secret_statement_that_cannot_be_read_is_of_another_version() {
    for misstated in MISSTATED {
        let network = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
        let (issuer, other) = (alone(&network, 3), network.node(1));
        // Accepted as a host signer, by a mesh with one other host.
        let mut answer = vec![0xa5, 1, 1, 2, 0x81, 0xa1, 1, 0x58, 32];
        answer.extend(id(4).as_bytes());
        answer.extend([3, 0, 4, 0x80, 5, 1]);
        let admits = admission(3, 1, HOST_SIGNER);
        let admits = encode_passed(Some(admits.key.encoded()), admits.statement.encoded());
        answer.extend(misstating(misstated, 3, (&other, 1), admits));
        let (error, end) = played_issuer(&network, [&issuer, &other], &[3, 4], Ok(&answer)).await;
        match misstated {
            Misstated::Untrusted => {
                assert!(matches!(error, JoinError::Unacceptable { .. }), "{error:?}");
                assert_eq!(end, End::Refused);
            }
            _ => {
                assert!(
                    matches!(error, JoinError::Incompatible),
                    "{misstated:?}: {error:?}"
                );
                assert_eq!(end, End::Incompatible, "{misstated:?}");
            }
        }
        assert!(!other.trusts(&issuer), "{misstated:?}");
    }
}

// spec: MWIR#admission
// spec: MWIR#versions-that-do-not-work-together
// spec: MSHM#joining
#[tokio::test(start_paused = true)]
async fn a_redeemer_says_when_the_issuer_runs_a_version_it_does_not_work_with() {
    for limited in ["a60101028003000480050120f6", "a50101028105030004800501"] {
        let (error, end) = answered_with(Ok(limited)).await;
        assert!(matches!(error, JoinError::Incompatible), "{error:?}");
        assert_eq!(end, End::Incompatible);
    }
    let (error, _) = answered_with(Err(Closing::Incompatible)).await;
    assert!(matches!(error, JoinError::Incompatible), "{error:?}");
    let (error, _) = answered_with(Err(Closing::Refused)).await;
    assert!(matches!(error, JoinError::CutOff { .. }), "{error:?}");
    let (error, _) = answered_with(Ok("a50101028003000480050a")).await;
    let refusal = Refusal::TooOld;
    assert!(
        matches!(error, JoinError::RefusedByPeer { refusal: of } if of == refusal),
        "{error:?}"
    );

    // The two can also fail to get as far as the admission.
    let network = Mesh::new(&[]);
    let other = alone(&network, 2);
    let mut setup = network.setup(1);
    setup.accepted = only_weaker();
    setup.state = Arc::new(MemoryState::default());
    begin(&*setup.state, id(1)).unwrap();
    let issuer = network.start(setup);
    let error = other.redeem(&issuer.ticket()).await.unwrap_err();
    assert!(matches!(error, JoinError::Incompatible), "{error:?}");
}

// spec: MWIR#admission-grants
#[tokio::test(start_paused = true)]
async fn a_mesh_larger_than_a_stranger_may_have_waiting_is_joined_by_ticket() {
    let mesh = Mesh::new(&[]);
    let (one, two) = (alone(&mesh, 1), alone(&mesh, 2));
    for by in [1].into_iter().chain(10..40) {
        for of in (10..40).filter(|of| *of != by) {
            one.takes_in(admission(by, of, HOST_SIGNER));
        }
    }
    let held = one.state.snapshot().statements;
    let bytes = held.values().map(|(_, signed)| signed.encode().len());
    assert!(bytes.sum::<usize>() > 2 << 20);

    let ticket = one.ticket();
    let mut hosts: Vec<_> = (10..40).collect();
    hosts.push(1);
    two.redeem_knowing(&ticket, &hosts).await.unwrap();
    settle().await;
    let taken = two.state.snapshot().statements;
    assert!(held.keys().all(|id| taken.contains_key(id)));
}

// spec: MWIR#admission-grants
// spec: MTRU#removing-a-host-node
#[tokio::test(start_paused = true)]
async fn a_removal_by_a_host_not_joined_yet_is_no_bar_to_joining_it() {
    // 20 removed 2 of the redeemer's mesh, before it had anything to do with it.
    let network = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let removes = Membership {
        removes: vec![Removal {
            reason: Some(Reason::Revoked),
            ..Removal::new(id(2), HOST_SIGNER)
        }],
        ..Membership::default()
    };
    let removes = Signed::by(&identity(20), Content::Membership(removes));
    let issuer = elsewhere(&network, 20, [20, 21], 7);
    let mut saved = issuer.state.snapshot();
    drop(issuer);
    saved.apply(&Change::Statement(removes));
    let issuer = network.restored(20, saved);
    let redeemer = network.node(1);
    let joined = redeemer.redeem_knowing(&issuer.ticket(), &[21]).await;
    assert_eq!(joined.unwrap().outcome, Outcome::Joined);
    // Its own operator is asked, since both sides had others.
    let [removal] = &redeemer.node.removals()[..] else {
        panic!("expected one removal");
    };
    assert_eq!(
        (removal.node, removal.state),
        (id(2), RemovalState::Pending)
    );
}
