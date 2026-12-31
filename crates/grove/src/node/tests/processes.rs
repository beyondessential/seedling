//! One node run by several processes, over state that they share.

use super::*;
use crate::{
    port::{Port, StandingBy},
    state::Happening,
};

/// The host of the second process.
const SECOND: u8 = 102;

/// The node made from seed 2, run by two processes.
fn two_processes(mesh: &Mesh) -> [Running; 2] {
    let state = mesh.setup(2).state;
    [2, SECOND].map(|host| process(mesh, host, &[2], &state))
}

fn process(mesh: &Mesh, host: u8, seeds: &[u8], state: &Arc<MemoryState>) -> Running {
    let mut setup = mesh.setup(2);
    setup.seeds = seeds.to_vec();
    setup.host = host;
    setup.hosts = vec![2, SECOND];
    setup.state = state.clone();
    mesh.start(setup)
}

/// The second process, with its port open and the node only standing by there.
fn stands_by(mesh: &Mesh) -> (Port, StandingBy) {
    let port = Port::open(mesh.network.socket(address(SECOND))).unwrap();
    let watching = again(&port);
    (port, watching)
}

fn again(port: &Port) -> StandingBy {
    let patience = Duration::from_millis(2_900);
    port.stand_by(vec![id(2)], vec![first_secret()], patience)
        .unwrap()
}

/// Have the state unable to say what is new since any revision so far.
fn forgets(state: &MemoryState) {
    for _ in 0..300 {
        state.save(&[], None).unwrap();
    }
}

fn is_shared(event: &Event) -> bool {
    matches!(event, Event::IdentityShared(_))
}

impl Running {
    fn saved_counter(&self) -> u64 {
        self.state.snapshot().counters[&self.id()]
    }

    fn times_told(&self, is_it: impl Fn(&Happening) -> bool) -> usize {
        let happened = self.state.snapshot().happened;
        happened.iter().filter(|(what, _)| is_it(what)).count()
    }
}

// spec: MIDN#counters
// spec: MIDN#shared-identities
#[tokio::test(start_paused = true)]
async fn each_process_signs_under_the_counter_that_another_has_raised() {
    let mesh = Mesh::new(&[HOST_SIGNER; 2]);
    let mut one = mesh.node(1);
    let mut processes = two_processes(&mesh);
    for renews in [0, 1, 0, 0, 1, 1, 0] {
        let (renewing, other) = (&processes[renews], &processes[1 - renews]);
        renewing.node.inner.renew_mesh_keys().unwrap();
        renewing.reach(&one).await.unwrap();
        let saved = renewing.saved_counter();

        // The peer refuses the one that hasn't heard of it, which finds out why.
        assert!(other.counter() < saved);
        other.reach(&one).await.unwrap();
        assert_eq!(other.counter(), saved);
        assert_eq!(other.saved_counter(), saved, "nothing was raised");
        settle().await;
    }
    for connection in one.node.connections() {
        connection.close();
    }
    // Long enough for both to have replaced their mesh keys.
    tokio::time::sleep(46 * DAY).await;
    for at in [2, SECOND] {
        // One of them may have been connected to already.
        let _ = one.node.connect(Some(id(2)), &[address(at)]).await;
    }
    assert!(!one.node.connections().is_empty());
    for node in processes.iter_mut().chain([&mut one]) {
        assert!(!node.told().iter().any(is_shared));
    }
}

// spec: MWIR#connections-over-several-paths
#[tokio::test(start_paused = true)]
async fn a_process_keeps_its_connection_when_another_raises_the_counter() {
    let mesh = Mesh::new(&[HOST_SIGNER; 2]);
    // One that closes what it has no need of.
    let one = mesh.start(mesh.finder(1));
    let [first, second] = two_processes(&mesh);
    let kept = first.reach(&one).await.unwrap();
    second.node.inner.renew_mesh_keys().unwrap();
    let newer = second.reach(&one).await.unwrap();
    assert!(newer.counters() > kept.counters());
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    assert!(!kept.is_closed() && !newer.is_closed());
}

// spec: MTRU#trusted-nodes
// spec: MCON#rotation
#[tokio::test(start_paused = true)]
async fn what_one_process_takes_in_reaches_another() {
    for is_told_all in [false, true] {
        let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, DEVICE_SIGNER]);
        let three = mesh.node(3);
        let [first, second] = two_processes(&mesh);
        let connection = three.node.connect(Some(id(2)), &second.at()).await.unwrap();

        first.remove(3);
        let secret = first.node.rotate_secret(&Asker::NOBODY).unwrap();
        assert_eq!(
            second.node.standing(id(3)),
            Standing::Trusted(DEVICE_SIGNER)
        );
        if is_told_all {
            forgets(&first.state);
        }
        second.node.look_again().unwrap();
        assert_eq!(connection.closed().await, End::Refused);
        assert_eq!(second.node.standing(id(3)), Standing::Removed);
        assert_eq!(second.node.accepted_secrets()[0], secret);
        assert_eq!(
            second.node.accepted_secrets(),
            first.node.accepted_secrets()
        );
        let is_removal = |what: &Happening| matches!(what, Happening::NodeRemoved { .. });
        assert_eq!(first.times_told(is_removal), 1);

        // It passes on what the first one signed.
        let one = mesh.node(1);
        second.reach(&one).await.unwrap();
        settle().await;
        assert_eq!(one.node.standing(id(3)), Standing::Removed);
        assert_eq!(one.node.accepted_secrets()[0], secret);
    }
}

// spec: MIDN#counters
#[tokio::test(start_paused = true)]
async fn a_change_worked_out_from_what_was_there_before_is_worked_out_again() {
    let mesh = Mesh::new(&[HOST_SIGNER; 4]);
    let three = mesh.node(3);
    let [first, second] = two_processes(&mesh);
    let connection = three.node.connect(Some(id(2)), &second.at()).await.unwrap();

    first.remove(3);
    second.remove(4);
    let saved = second.state.snapshot();
    for removed in [3, 4] {
        assert_eq!(second.node.standing(id(removed)), Standing::Removed);
        let is_it = |what: &Happening| matches!(what, Happening::NodeRemoved { node, .. } if *node == id(removed));
        assert_eq!(second.times_told(is_it), 1);
    }
    let restarted = mesh.restored(2, saved);
    assert_eq!(restarted.node.standing(id(3)), Standing::Removed);
    // It came upon the other's removal without being told to look.
    assert_eq!(connection.closed().await, End::Refused);
}

// spec: MIDN#counters
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn processes_that_save_at_once_lose_nothing() {
    const EACH: u64 = 40;
    let mesh = Mesh::new(&[HOST_SIGNER; 2]);
    let processes = two_processes(&mesh);
    let changing = processes.each_ref().map(|process| {
        let node = process.node.clone();
        tokio::task::spawn_blocking(move || {
            for _ in 0..EACH {
                node.rotate_secret(&Asker::NOBODY).unwrap();
                node.inner.renew_mesh_keys().unwrap();
            }
        })
    });
    for changed in changing {
        changed.await.unwrap();
    }
    let [first, second] = &processes;
    for process in &processes {
        process.node.look_again().unwrap();
    }
    let is_rotation = |what: &Happening| matches!(what, Happening::SecretRotated);
    assert_eq!(first.times_told(is_rotation), 2 * EACH as usize);
    assert_eq!(first.state.snapshot().secrets[0].number, 2 * EACH);
    assert_eq!(
        first.node.accepted_secrets(),
        second.node.accepted_secrets()
    );
    assert_eq!(first.counter(), first.saved_counter());
    assert_eq!(second.counter(), first.saved_counter());
}

// spec: MIDN#shared-identities
#[tokio::test(start_paused = true)]
async fn an_identity_on_another_machine_is_told_from_one_in_another_process() {
    let mesh = Mesh::new(&[HOST_SIGNER; 2]);
    let one = mesh.node(1);
    let mut processes = two_processes(&mesh);
    let snapshot = processes[0].state.snapshot();
    let mut clone = process(&mesh, 103, &[2], &Arc::new(MemoryState::new(snapshot)));
    let mut told = [false; 2];
    for _ in 0..4 {
        clone.reach(&one).await.unwrap();
        settle().await;
        for process in &mut processes {
            process.reach(&one).await.unwrap();
            settle().await;
            told[0] |= process.told().iter().any(is_shared);
        }
        told[1] |= clone.told().iter().any(is_shared);
    }
    assert_eq!(told, [true, true]);
}

// spec: MIDN#counters
// spec: MIDN#shared-identities
#[tokio::test(start_paused = true)]
async fn a_counter_that_cannot_be_read_is_neither_raised_nor_told_of() {
    let mesh = Mesh::new(&[HOST_SIGNER; 2]);
    let mut two = mesh.node(2);
    let before = two.counter();
    let handed = |counter| {
        let content = Content::MeshKey(MeshKeyStatement {
            counter,
            key: MeshKey::generate(Algorithm::EcdsaP384).public,
            mesh_algorithms: vec![],
            identity_algorithms: vec![],
        });
        Statement::sign(&identity(2), content)
    };
    let state = two.made_to_fail();
    state.fails_to_read(true);
    for _ in 0..3 {
        let higher = handed(before + 1);
        let is_heeded = two.node.inner.hear_refusal(id(2), higher.encoded()).await;
        assert!(!is_heeded);
    }
    assert_eq!(two.counter(), before);

    state.fails_to_read(false);
    let higher = handed(before + 1);
    assert!(two.node.inner.hear_refusal(id(2), higher.encoded()).await);
    assert!(two.counter() > before + 1);
    assert!(!two.told().iter().any(is_shared), "that was the first time");
}

// spec: MCON#finding-peers
#[tokio::test(start_paused = true)]
async fn whichever_process_is_first_does_what_time_alone_calls_for() {
    let mesh = Mesh::new(&[HOST_SIGNER; 3]);
    let peers = [mesh.node(1), mesh.node(3)];
    let processes = two_processes(&mesh);
    let connects = async || {
        for (process, peer) in processes.iter().zip(&peers) {
            process.reach(peer).await.unwrap();
        }
    };
    let number = || {
        let snapshot = processes[0].state.snapshot();
        let announced = &snapshot.announcements[&id(2)].newest.statement;
        announced.announcement_number().unwrap()
    };
    connects().await;
    let before = number();
    for connection in peers.iter().flat_map(|peer| peer.node.connections()) {
        connection.close();
    }
    // Neither renews its mesh keys before then.
    tokio::time::sleep(7 * DAY - Duration::from_secs(60 * 60)).await;
    assert_eq!(number(), before);
    connects().await;
    tokio::time::sleep(Duration::from_secs(3 * 60 * 60)).await;
    let after = number();
    if after.counter == before.counter {
        assert_eq!(after.sequence, before.sequence + 1);
    }
    let ran = processes[0].state.snapshot().ran;
    assert!(ran < 8 * DAY, "{ran:?}");
}

// spec: MJN#leaving
#[tokio::test(start_paused = true)]
async fn a_mesh_that_one_process_leaves_is_left_by_every_other() {
    for is_told_all in [false, true] {
        let mesh = Mesh::new(&[HOST_SIGNER; 2]);
        let one = mesh.node(1);
        let [first, second] = two_processes(&mesh);
        let connection = second.reach(&one).await.unwrap();
        first
            .node
            .leave(id(20), false, &Asker::NOBODY)
            .await
            .unwrap();
        if is_told_all {
            forgets(&first.state);
        }
        second.node.look_again().unwrap();
        connection.closed().await;
        assert!(second.reach(&one).await.is_err());
        assert!(second.node.rotate_secret(&Asker::NOBODY).is_err());
        assert_eq!(second.state.snapshot().identities, [id(20)]);
    }
}

// spec: MIDN#several-identities
#[tokio::test(start_paused = true)]
async fn a_process_goes_by_a_change_of_identity_that_it_has_the_key_for() {
    let mesh = Mesh::new(&[HOST_SIGNER; 2]);
    let one = mesh.node(1);
    let [first, second] = two_processes(&mesh);
    first.node.admit_own(identity(5), &Asker::NOBODY).unwrap();
    second.node.look_again().unwrap();
    second.reach(&one).await.unwrap();
    settle().await;
    assert_eq!(one.node.standing(id(5)), Standing::Trusted(HOST_SIGNER));
    second.node.admit_own(identity(5), &Asker::NOBODY).unwrap();
    let told = |what: &Happening| matches!(what, Happening::NodeAdmitted { .. });
    assert_eq!(first.times_told(told), 1);

    first.node.make_primary(id(5), &Asker::NOBODY).unwrap();
    second.node.look_again().unwrap();
    settle().await;
    let connection = second.reach(&one).await.unwrap();
    assert_eq!(connection.local(), id(5));

    // One that started without the key can't go on, and says so.
    let state = Arc::new(MemoryState::new(mesh.setup(2).state.snapshot()));
    let [with, without] = [2, SECOND].map(|host| process(&mesh, host, &[2], &state));
    with.node.admit_own(identity(5), &Asker::NOBODY).unwrap();
    with.node.make_primary(id(5), &Asker::NOBODY).unwrap();
    without.node.look_again().unwrap_err();
    assert!(without.reach(&one).await.is_err());
}

// spec: MIDN#counters
#[tokio::test(start_paused = true)]
async fn what_another_process_saved_is_gone_on_from_once() {
    let mesh = Mesh::new(&[HOST_SIGNER]);
    let [first, second] = two_processes(&mesh);
    settle().await;
    let mut changes = second.node.changes();

    changes.mark_unchanged();
    second.node.look_again().unwrap();
    assert!(!changes.has_changed().unwrap(), "nothing was new");

    first.node.rotate_secret(&Asker::NOBODY).unwrap();
    second.node.look_again().unwrap();
    assert!(changes.has_changed().unwrap());
    changes.mark_unchanged();
    settle().await;
    assert!(!changes.has_changed().unwrap(), "gone on from again");
}

// spec: MIDN#several-identities
#[tokio::test(start_paused = true)]
async fn renewing_mesh_keys_saves_nothing_for_an_identity_given_up_meanwhile() {
    let mesh = Mesh::new(&[HOST_SIGNER]);
    let [first, second] = two_processes(&mesh);
    first.node.admit_own(identity(5), &Asker::NOBODY).unwrap();
    second.node.look_again().unwrap();
    second.node.admit_own(identity(5), &Asker::NOBODY).unwrap();
    first
        .node
        .give_up(id(5), false, &Asker::NOBODY)
        .await
        .unwrap();

    second.node.inner.renew_mesh_keys().unwrap();
    assert!(!second.state.snapshot().counters.contains_key(&id(5)));
    let changing = second.node.inner.changing.lock().unwrap();
    assert!(!changing.credentials.contains_key(&id(5)));
}

// spec: MIDN#several-identities
#[tokio::test(start_paused = true)]
async fn a_counter_handed_for_an_identity_given_up_meanwhile_is_not_raised() {
    let mesh = Mesh::new(&[HOST_SIGNER]);
    let [first, second] = two_processes(&mesh);
    first.node.admit_own(identity(5), &Asker::NOBODY).unwrap();
    second.node.look_again().unwrap();
    second.node.admit_own(identity(5), &Asker::NOBODY).unwrap();
    let content = Content::MeshKey(MeshKeyStatement {
        counter: second.state.snapshot().counters[&id(5)] + 1,
        key: MeshKey::generate(Algorithm::EcdsaP384).public,
        mesh_algorithms: vec![],
        identity_algorithms: vec![],
    });
    let higher = Statement::sign(&identity(5), content);
    first
        .node
        .give_up(id(5), false, &Asker::NOBODY)
        .await
        .unwrap();

    let inner = &second.node.inner;
    assert!(inner.hear_refusal(id(5), higher.encoded()).await);
    assert!(!second.state.snapshot().counters.contains_key(&id(5)));
}

// spec: MIDN#several-identities
#[tokio::test(start_paused = true)]
async fn a_process_with_no_key_for_any_identity_of_the_node_is_closed() {
    let mesh = Mesh::new(&[HOST_SIGNER]);
    let state = mesh.setup(2).state;
    let [with, without] = [2, SECOND].map(|host| process(&mesh, host, &[2], &state));
    with.node.admit_own(identity(5), &Asker::NOBODY).unwrap();
    with.node.make_primary(id(5), &Asker::NOBODY).unwrap();
    with.node
        .give_up(id(2), false, &Asker::NOBODY)
        .await
        .unwrap();
    without.node.look_again().unwrap_err();
    assert!(without.node.rotate_secret(&Asker::NOBODY).is_err());
    without.node.inner.transport.closed().await;
}

// spec: MIDN#several-identities
#[tokio::test(start_paused = true)]
async fn a_process_left_without_the_key_is_closed_however_it_comes_to_know() {
    for is_handed_a_counter in [false, true] {
        let mesh = Mesh::new(&[HOST_SIGNER]);
        let state = mesh.setup(2).state;
        let [with, without] = [2, SECOND].map(|host| process(&mesh, host, &[2], &state));
        with.node.admit_own(identity(5), &Asker::NOBODY).unwrap();
        with.node.make_primary(id(5), &Asker::NOBODY).unwrap();
        if is_handed_a_counter {
            let content = Content::MeshKey(MeshKeyStatement {
                counter: without.counter() + 1,
                key: MeshKey::generate(Algorithm::EcdsaP384).public,
                mesh_algorithms: vec![],
                identity_algorithms: vec![],
            });
            let higher = Statement::sign(&identity(2), content);
            let inner = &without.node.inner;
            assert!(!inner.hear_refusal(id(2), higher.encoded()).await);
        } else {
            tokio::time::sleep(Duration::from_secs(60 * 60)).await;
        }
        let closed = without.node.inner.transport.closed();
        let closed = tokio::time::timeout(Duration::from_secs(60), closed);
        assert!(closed.await.is_ok(), "{is_handed_a_counter}");
    }
}

// spec: MCON#hiding
#[tokio::test(start_paused = true)]
async fn a_process_standing_by_is_silent_until_the_home_does_not_answer() {
    let mesh = Mesh::new(&[HOST_SIGNER; 2]);
    let one = mesh.node(1);
    let mut setup = mesh.setup(2);
    setup.hosts = vec![2, SECOND];
    let state = setup.state.clone();
    let home = mesh.start(setup);
    let (port, mut watching) = stands_by(&mesh);
    let both = [address(2), address(SECOND)];

    let connection = one.node.connect(Some(id(2)), &both).await.unwrap();
    assert_eq!(connection.remote_address(), Some(address(2)));
    settle().await;
    assert_eq!(mesh.network.sent_by(address(SECOND)), []);
    let is_wanted = tokio::time::timeout(Duration::from_secs(60), watching.wanted());
    assert!(is_wanted.await.is_err());

    home.node.close().await;
    settle().await;
    let begun = Instant::now();
    let (connection, taken_over) = tokio::join!(one.node.connect(Some(id(2)), &both), async {
        assert!(watching.wanted().await);
        assert_eq!(mesh.network.sent_by(address(SECOND)), []);
        let mut setup = mesh.setup(2);
        setup.host = SECOND;
        setup.hosts = vec![2, SECOND];
        setup.state = state.clone();
        let started = mesh.start_with(setup, |config, _| port.add(config));
        started.unwrap()
    });
    let connection = connection.unwrap();
    assert_eq!(connection.remote_address(), Some(address(SECOND)));
    assert!(begun.elapsed() < Duration::from_secs(10));
    assert!(!watching.wanted().await, "the node is here now");
    let refused = port.stand_by(vec![id(2)], vec![], Duration::ZERO).err();
    assert!(matches!(refused, Some(NodeError::IdentityTaken { .. })));

    // The home is back, so the peers are sent there.
    let home = process(&mesh, 2, &[2], &state);
    taken_over.node.close().await;
    let _watching = again(&port);
    assert_eq!(connection.closed().await, End::Again);
    settle().await;
    mesh.network.forget();
    one.node.connect(Some(id(2)), &both).await.unwrap();
    settle().await;
    assert_eq!(mesh.network.sent_by(address(SECOND)), []);
    assert!(!home.node.connections().is_empty());
}

// spec: MCON#hiding
#[tokio::test(start_paused = true)]
async fn a_node_started_here_is_not_wanted_for_what_was_noticed_before() {
    let mesh = Mesh::new(&[HOST_SIGNER; 3]);
    let openers = [mesh.node(1), mesh.node(3)];
    let (port, mut watching) = stands_by(&mesh);
    let there = [address(SECOND)];
    let _ = tokio::join!(
        openers[0].node.connect(Some(id(2)), &there),
        async {
            settle().await;
            openers[1].node.connect(Some(id(2)), &there).await
        },
        async {
            assert!(watching.wanted().await);
            // The second starts after that was seen, and runs out of patience
            // with nobody waiting to hear of it.
            settle().await;
            settle().await;
            let mut setup = mesh.setup(2);
            setup.host = SECOND;
            let started = mesh.start_with(setup, |config, _| port.add(config));
            let _started = started.unwrap();
            assert!(!watching.wanted().await);
        },
    );
}

// spec: MCON#stealth-secrets
#[tokio::test(start_paused = true)]
async fn a_node_standing_by_goes_by_the_secrets_it_is_given() {
    let mesh = Mesh::new(&[HOST_SIGNER; 2]);
    let one = mesh.node(1);
    let (port, mut watching) = stands_by(&mesh);
    let mut is_wanted = async |other: Vec<StealthSecret>| {
        watching.accept(vec![id(2)], other);
        let there = [address(SECOND)];
        tokio::select! {
            wanted = watching.wanted() => wanted,
            tried = one.node.connect(Some(id(2)), &there) => {
                assert!(matches!(tried, Err(ConnectError::NoAnswer)));
                false
            }
        }
    };
    assert!(!is_wanted(vec![StealthSecret::generate()]).await);
    assert!(is_wanted(vec![StealthSecret::generate(), first_secret()]).await);
    port.close().await;
    assert!(!watching.wanted().await);
}
