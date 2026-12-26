//! How two nodes come to be in one mesh by a ticket.

use std::time::SystemTime;

use super::*;
use crate::{address::Place, node::Offer, state::Happening, ticket::Ticket};

const OPERATOR: Asker = Asker::NOBODY;

fn offer(node_type: NodeType) -> Offer {
    Offer {
        node_type,
        lasts: DAY,
        places: vec![],
    }
}

/// A host in a mesh of one that nobody has heard of.
fn alone(network: &Mesh, seed: u8) -> Running {
    let state = Arc::new(MemoryState::default());
    begin(&*state, &identity(seed)).unwrap();
    let mut setup = network.setup(seed);
    setup.state = state;
    network.start(setup)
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
        self.node.redeem(ticket, HOST_MEMBER, &OPERATOR).await
    }

    fn has_moved(&mut self) -> bool {
        let mut told = self.told().into_iter();
        told.any(|event| matches!(event, Event::Moved(_)))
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
}

fn refused(joined: Result<Redeemed, JoinError>) -> Refusal {
    match joined {
        Err(JoinError::RefusedByPeer { refusal }) => refusal,
        other => panic!("expected a refusal, not {other:?}"),
    }
}

/// Several nodes that the node made from seed 1 began the mesh of, of which
/// `seed` is one.
fn one_of_several(network: &Mesh, seed: u8) -> Running {
    network.start(network.setup(seed))
}

// spec: MJN#joining-two-hosts
// spec: MWIR#admission-grants
#[tokio::test(start_paused = true)]
async fn a_host_on_its_own_joins_another_on_its_own() {
    let network = Mesh::new(&[]);
    let (issuer, mut joiner) = (alone(&network, 1), alone(&network, 2));
    let (mesh, former) = (issuer.node.mesh(), joiner.node.mesh());
    assert!(issuer.node.is_alone() && joiner.node.is_alone());

    let joined = joiner.redeem(&issuer.ticket()).await.unwrap();
    assert_eq!(
        joined,
        Redeemed {
            outcome: Outcome::Joined,
            mesh,
            node: id(1),
            node_type: HOST_SIGNER,
        }
    );
    assert!(joiner.has_moved());
    let joiner = joiner.again(&network);
    settle().await;

    assert_eq!(joiner.node.mesh(), mesh);
    assert_eq!(
        joiner.node.accepted_secrets(),
        issuer.node.accepted_secrets()
    );
    assert!(joiner.trusts(&issuer) && issuer.trusts(&joiner));
    // spec: MWIR#admission-grants
    assert_eq!(issuer.node.connections().len(), 1);
    // spec: MJN#invites
    assert_eq!(issuer.node.invites(), []);
    // spec: MTRU#trust-roots
    let roots = joiner.state.snapshot().roots;
    assert_eq!(roots.into_keys().collect::<Vec<_>>(), {
        let mut both = vec![id(1), id(2)];
        both.sort();
        both
    });

    let happened = joiner.state.snapshot().happened;
    assert!(happened.iter().any(|(what, _)| *what
        == Happening::Joined {
            mesh,
            previous: former,
            node: id(2),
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
    let issuer = one_of_several(&network, 2);
    let joiner = alone(&network, 9);
    let joined = joiner
        .redeem(&issuer.ticket_for(HOST_MEMBER))
        .await
        .unwrap();
    assert_eq!((joined.outcome, joined.mesh), (Outcome::Joined, MESH));

    let joiner = joiner.again(&network);
    let standing = |seed| joiner.node.standing(id(seed));
    assert_eq!(standing(9), Standing::Trusted(HOST_MEMBER));
    // The line above it goes up to the node that began the mesh.
    let roots: Vec<_> = joiner.state.snapshot().roots.into_keys().collect();
    assert_eq!(roots.len(), 3);
    assert!(!roots.contains(&id(3)));
    // spec: MTRU#passing-on-the-lists
    assert_eq!(standing(1), Standing::Trusted(HOST_SIGNER));
    assert_eq!(standing(3), Standing::Unknown, "a member keeps no other");
}

// spec: MJN#joining-two-hosts
#[tokio::test(start_paused = true)]
async fn a_host_on_its_own_goes_over_to_the_mesh_of_whoever_redeems_its_ticket() {
    let network = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let mut issuer = alone(&network, 9);
    let redeemer = one_of_several(&network, 2);
    let other = issuer.ticket();
    let joined = redeemer.redeem(&issuer.ticket()).await.unwrap();
    assert_eq!(
        joined,
        Redeemed {
            outcome: Outcome::Admitted,
            mesh: MESH,
            node: id(9),
            node_type: HOST_MEMBER,
        }
    );
    assert!(issuer.has_moved());
    let issuer = issuer.again(&network);
    settle().await;
    assert_eq!(issuer.node.mesh(), MESH);
    assert_eq!(
        redeemer.node.standing(id(9)),
        Standing::Trusted(HOST_MEMBER)
    );
    assert!(issuer.trusts(&redeemer));

    // spec: MSHM#listing-invites
    assert_eq!(issuer.node.invites(), []);
    let happened = issuer.state.snapshot().happened;
    let cancelled = happened
        .iter()
        .filter(|(what, _)| matches!(what, Happening::InviteCancelled { .. }));
    assert_eq!(cancelled.count(), 1, "the ticket that nobody redeemed");
    let late = alone(&network, 10);
    let late = late.redeem(&other).await;
    assert!(matches!(late, Err(JoinError::NoAnswer)), "{late:?}");
}

// spec: MJN#joining-two-hosts
// spec: MWIR#admission-request
#[tokio::test(start_paused = true)]
async fn what_the_table_of_joining_refuses_changes_nothing() {
    let network = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_MEMBER]);

    // One node, and several of which the redeemer is no host signer.
    let issuer = alone(&network, 9);
    let member = one_of_several(&network, 3);
    let ticket = issuer.ticket();
    let before = member.state.snapshot().statements.len();
    assert_eq!(
        refused(member.redeem(&ticket).await),
        Refusal::NotHostSigner
    );
    assert_eq!(member.state.snapshot().statements.len(), before);

    // Several and several.
    let issuer = {
        let mut setup = network.setup(20);
        let elsewhere = MeshId::from_bytes([6; 16]);
        let nodes = [(1, HOST_SIGNER), (20, HOST_SIGNER)];
        setup.state = Arc::new(MemoryState::new(admitted(&[20], elsewhere, &nodes)));
        network.start(setup)
    };
    let signer = one_of_several(&network, 2);
    let joined = signer.redeem(&issuer.ticket()).await;
    assert_eq!(refused(joined), Refusal::BothHaveSeveral);
    assert!(!issuer.trusts(&signer) && !signer.trusts(&issuer));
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
    assert_eq!((renewed.outcome, renewed.mesh), (Outcome::Renewed, MESH));
    assert_eq!(one.node.standing(id(2)), Standing::Trusted(HOST_MEMBER));
    assert_eq!(
        away.node.accepted_secrets()[0],
        one.node.accepted_secrets()[0]
    );
    away.reach(&one).await.unwrap();
    settle().await;
    assert_eq!(one.node.invites(), []);
}

// spec: MJN#admission
// spec: MWIR#admission-request
#[tokio::test(start_paused = true)]
async fn a_distrusted_node_is_not_let_back_in() {
    let network = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let one = network.node(1);
    one.distrust(2);
    let ticket = one.ticket();
    let two = network.node(2);
    assert_eq!(refused(two.redeem(&ticket).await), Refusal::Distrusted);

    // Nor does it get in by naming another mesh.
    let two = alone(&network, 2);
    assert_eq!(refused(two.redeem(&ticket).await), Refusal::Distrusted);
}

// spec: MJN#invites
#[tokio::test(start_paused = true)]
async fn a_ticket_admits_one_node_while_it_lasts() {
    let network = Mesh::new(&[]);
    let issuer = alone(&network, 1);
    let ticket = issuer.ticket();
    let first = alone(&network, 2);
    first.redeem(&ticket).await.unwrap();

    // The first hasn't come in under the mesh's own secret yet, so the ticket
    // is held for it.
    let second = alone(&network, 3);
    let held = issuer.node.invites();
    assert_eq!(held[0].held_for, Some(id(2)));
    assert_eq!(refused(second.redeem(&ticket).await), Refusal::Ticket);

    let _first = first.again(&network);
    settle().await;
    let used = second.redeem(&ticket).await;
    assert!(matches!(used, Err(JoinError::NoAnswer)), "{used:?}");

    let ticket = issuer.ticket();
    let [invite] = &issuer.node.invites()[..] else {
        panic!("expected one invite");
    };
    assert!(issuer.node.cancel_invite(invite.id, &OPERATOR).unwrap());
    assert!(!issuer.node.cancel_invite(invite.id, &OPERATOR).unwrap());
    let cancelled = second.redeem(&ticket).await;
    assert!(matches!(cancelled, Err(JoinError::NoAnswer)));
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
        let book = &mut issuer.node.inner.changing.lock().unwrap().book;
        let mut invite = book.invites().next().unwrap().clone();
        invite.expires_at = SystemTime::now() - Duration::from_secs(1);
        book.hold_invite(invite, None).unwrap();
    }
    network.network.forget();
    let late = alone(&network, 2).redeem(&ticket).await;
    assert!(matches!(late, Err(JoinError::NoAnswer)), "{late:?}");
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

struct Names(HashMap<String, Vec<SocketAddr>>);

impl Resolver for Names {
    fn look_up(&self, name: &crate::address::NamedPort) -> Looking {
        let found = self.0.get(name.name.as_str()).cloned().unwrap_or_default();
        Box::pin(async move { found })
    }
}

// spec: MCON#finding-peers
// spec: MWIR#tickets
#[tokio::test(start_paused = true)]
async fn a_ticket_can_be_redeemed_by_a_name_alone() {
    let network = Mesh::new(&[]);
    let issuer = alone(&network, 1);
    let mut ticket = issuer.ticket();
    ticket.addresses.clear();
    let Ok(Place::Name(name)) = "central.example.org".parse() else {
        unreachable!()
    };
    ticket.names.push(name);

    let state = Arc::new(MemoryState::default());
    begin(&*state, &identity(2)).unwrap();
    let loopback = "127.0.0.1:6374".parse().unwrap();
    let found = vec![loopback, address(77), address(1)];
    let config = Config {
        identities: vec![identity(2)],
        announces: Announces::default(),
        state,
        resolver: Arc::new(Names(HashMap::from([(
            "central.example.org".into(),
            found,
        )]))),
        networks: vec![],
        finds_hosts: false,
    };
    let socket = network.network.socket(address(2));
    let (joiner, _events) = Node::start(socket, config).unwrap();
    let joined = joiner.redeem(&ticket, HOST_MEMBER, &OPERATOR).await;
    assert_eq!(joined.unwrap().outcome, Outcome::Joined);
    let sent = network.network.sent_by(address(2));
    assert!(sent.iter().all(|datagram| datagram.to != loopback));
}

// spec: MJN#joining-two-hosts
#[tokio::test(start_paused = true)]
async fn two_hosts_that_redeem_each_others_tickets_at_once_do_not_swap_meshes() {
    let network = Mesh::new(&[]);
    let (one, two) = (alone(&network, 1), alone(&network, 2));
    let (of_one, of_two) = (one.ticket(), two.ticket());
    let (first, second) = tokio::join!(one.redeem(&of_two), two.redeem(&of_one));
    assert_eq!(refused(first), Refusal::Moving);
    assert_eq!(refused(second), Refusal::Moving);
    assert!(one.redeem(&of_two).await.is_ok());
}

// spec: MJN#joining-two-hosts
#[tokio::test(start_paused = true)]
async fn a_host_issues_nothing_while_it_is_changing_mesh() {
    let network = Mesh::new(&[]);
    let (one, two) = (alone(&network, 1), alone(&network, 2));
    let ticket = one.ticket();
    let joining = two.redeem(&ticket);
    tokio::pin!(joining);
    tokio::select! {
        biased;
        joined = &mut joining => panic!("finished too soon: {joined:?}"),
        () = tokio::task::yield_now() => {}
    }
    let issued = two.node.issue_ticket(offer(HOST_MEMBER), &OPERATOR);
    assert!(matches!(issued, Err(InviteError::Moving)));
    joining.await.unwrap();
}

/// Cut an admission off after each number of datagrams, and see that trying
/// again finishes it.
// spec: MJN#invites
// spec: MWIR#admission
async fn cut_off_everywhere(issuer_joins: bool, restarts: bool) {
    let mut cuts = 0;
    for passed in 0.. {
        let network = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
        let (issuer, redeemer) = match issuer_joins {
            false => (network.node(1), alone(&network, 9)),
            true => (alone(&network, 9), network.node(1)),
        };
        let ticket = issuer.ticket();
        let mut left = passed;
        network.network.rule(move |_| match left {
            0 => Fate::Drop,
            _ => {
                left -= 1;
                Fate::Deliver
            }
        });
        let done = redeemer.redeem(&ticket).await.is_ok();
        tokio::time::sleep(Duration::from_secs(120)).await;
        network.network.rule(|_| Fate::Deliver);
        cuts += u32::from(!done);

        let go_on = |mut node: Running| match node.has_moved() || restarts {
            true => node.again(&network),
            false => node,
        };
        let (issuer, redeemer) = (go_on(issuer), go_on(redeemer));
        let context = format!("cut off after {passed}");
        if !issuer.trusts(&redeemer) || issuer.node.mesh() != redeemer.node.mesh() {
            assert!(!done, "{context}");
            redeemer.redeem(&ticket).await.expect(&context);
        }
        let (issuer, redeemer) = (go_on(issuer), go_on(redeemer));
        assert_eq!(issuer.node.mesh(), MESH, "{context}");
        assert_eq!(redeemer.node.mesh(), MESH, "{context}");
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
async fn being_admitted_can_be_cut_off_at_any_point() {
    cut_off_everywhere(false, false).await;
}

#[tokio::test(start_paused = true)]
async fn being_admitted_can_be_cut_off_at_any_point_by_both_stopping() {
    cut_off_everywhere(false, true).await;
}

#[tokio::test(start_paused = true)]
async fn joining_whoever_redeems_a_ticket_can_be_cut_off_at_any_point() {
    cut_off_everywhere(true, false).await;
}

#[tokio::test(start_paused = true)]
async fn joining_whoever_redeems_a_ticket_can_be_cut_off_by_both_stopping() {
    cut_off_everywhere(true, true).await;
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
    assert!(matches!(added, Err(JoinError::OtherMesh)), "{added:?}");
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
}

/// A connection under a ticket's secret that says whatever a test has it say.
async fn say(node: &Running, ticket: &Ticket, said: &[u8]) -> (noq::Connection, Vec<u8>) {
    let inner = &node.node.inner;
    let (local, mesh) = (node.id(), node.node.mesh());
    let terms = inner.terms(local, mesh, ticket.secret.id(), None, Some(ticket.node));
    let secret = ticket.secret.clone();
    let connecting = inner.call(ticket.addresses[0], secret, Some(ticket.node), &terms);
    let shaken = inner.shake_hands(connecting.ok().unwrap(), terms).await;
    let quic = shaken.ok().unwrap().quic;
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
        let mut said = vec![5, 0xa3, 1, 0x58, 32];
        said.extend([token; 32]);
        said.extend([2, 1, 3, 0xf5]);
        said
    };
    let (quic, answer) = say(&other, &ticket, &request(0)).await;
    assert_eq!(hex::encode(answer), "a201030201");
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
