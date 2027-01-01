//! What two nodes make of each other where their versions don't work together.

use super::*;
use crate::{
    certificate,
    key::MeshKey,
    node::{
        connection::{End, Failure},
        dial::{ConnectError, Lead},
    },
    testing::Link,
};

/// Whether the node takes itself and another to run versions that don't work
/// together.
fn is_apart(from: &Running, other: &Running) -> bool {
    let mut peers = from.node.peers().into_iter();
    let peer = peers.find(|peer| peer.node == other.id());
    peer.expect("a peer").incompatible
}

/// A mesh key statement of a node, for a key it holds, that says this besides or
/// instead.
fn mesh_key_said(seed: u8, counter: u64, key: &[u8], limited: bool) -> Vec<u8> {
    let body = cbor::encode(|out| {
        out.map(7 + u64::from(limited))?;
        out.u8(1)?.u8(1)?.u8(3)?.bytes(id(seed).as_bytes())?;
        out.u8(4)?.u64(counter)?.u8(5)?.bytes(key)?;
        out.u8(6)?.array(1)?.str("x")?.u8(7)?.array(1)?.str("x")?;
        out.u8(99)?.u8(0)?;
        if limited {
            out.i8(-9)?.u8(0)?;
        }
        Ok(())
    });
    sign_body(&identity(seed), &body)
}

/// Have a node present a certificate that holds this key and statement.
fn presents(node: &Running, holding: impl Fn(&MeshKey) -> (Vec<u8>, Vec<u8>)) {
    let mut changing = node.node.inner.changing.lock().unwrap();
    for credentials in changing.credentials.values_mut() {
        for ((_, key), shown) in credentials.keys.iter().zip(&mut credentials.shown) {
            let (identity, statement) = holding(key);
            let made = certificate::holding(key, encode_passed(Some(&identity), &statement));
            let signing = shown.certified.key.clone();
            shown.certified = Arc::new(CertifiedKey::new(vec![made], signing));
        }
    }
}

/// The key made from `seed`, as though of an algorithm that no version here has.
pub(super) fn of_another_algorithm(encoded: &[u8]) -> Vec<u8> {
    let oid = [0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03];
    let at = encoded.windows(oid.len()).position(|at| at == oid);
    let mut encoded = encoded.to_vec();
    encoded[at.expect("it names ML-DSA") + oid.len()] = 0x7f;
    encoded
}

/// A public key of elliptic curve P-521.
fn on_another_curve() -> Vec<u8> {
    let mut key = vec![0x30, 0x81, 0x9b, 0x30, 0x10];
    key.extend([0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]);
    key.extend([0x06, 0x05, 0x2b, 0x81, 0x04, 0x00, 0x23]);
    key.extend([0x03, 0x81, 0x86, 0x00, 0x04]);
    key.extend([7; 132]);
    key
}

type Alter = fn(&Running);

/// Each way for the second node to be of a version that the first can't work
/// with.
fn mismatches() -> [(&'static str, Accepted, Alter); 3] {
    [
        ("no mesh key algorithm in common", only_weaker(), |_| {}),
        ("a limited statement", Accepted::default(), |two| {
            presents(two, |key| {
                let said = mesh_key_said(2, 9, key.public.encoded(), true);
                (identity(2).public().encoded().to_vec(), said)
            });
        }),
        (
            "a mesh key of an unknown algorithm",
            Accepted::default(),
            |two| {
                presents(two, |_| {
                    let said = mesh_key_said(2, 9, &on_another_curve(), false);
                    (identity(2).public().encoded().to_vec(), said)
                });
            },
        ),
    ]
}

// spec: MWIR#versions-that-do-not-work-together
#[tokio::test(start_paused = true)]
async fn nodes_of_versions_that_do_not_work_together_say_so() {
    for (what, accepted, alter) in mismatches() {
        for first_calls in [true, false] {
            let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
            let one = mesh.node(1);
            let two = {
                let mut setup = mesh.setup(2);
                setup.accepted = accepted.clone();
                mesh.start(setup)
            };
            alter(&two);
            let (from, to) = match first_calls {
                true => (&one, &two),
                false => (&two, &one),
            };
            let failed = from.reach(to).await.unwrap_err();
            assert!(
                matches!(failed, ConnectError::Incompatible),
                "{what}, {first_calls}: {failed}"
            );
            settle().await;
            assert!(is_apart(from, to), "{what}, {first_calls}");
            assert!(!is_apart(to, from), "{what}: it wasn't trying to reach it");

            // It is over once the other end takes a connection.
            drop(two);
            let again = mesh.node(2);
            let from = match first_calls {
                true => &one,
                false => continue,
            };
            from.reach(&again).await.unwrap();
            settle().await;
            assert!(!is_apart(from, &again), "{what}");
        }
    }
}

// spec: MWIR#versions-that-do-not-work-together
#[tokio::test(start_paused = true)]
async fn an_identity_key_of_an_unknown_algorithm_is_of_another_version() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    presents(&two, |key| {
        let said = mesh_key_said(2, 9, key.public.encoded(), false);
        (of_another_algorithm(identity(2).public().encoded()), said)
    });
    let failed = two.reach(&one).await.unwrap_err();
    assert!(matches!(failed, ConnectError::Incompatible), "{failed}");
    assert!(is_apart(&two, &one));
    // Whoever has such a key is another node than any known here.
    let failed = one.node.connect(None, &two.at()).await.unwrap_err();
    assert!(matches!(failed, ConnectError::Incompatible), "{failed}");
    let failed = one.reach(&two).await.unwrap_err();
    assert!(matches!(failed, ConnectError::Refused { .. }), "{failed}");
    assert!(!is_apart(&one, &two));
}

// spec: MIDN#counters
#[tokio::test(start_paused = true)]
async fn a_counter_seen_with_a_mesh_key_it_cannot_use_still_counts() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let two = mesh.node(2);
    let before = two.counter();
    let said = mesh_key_said(2, before + (1 << 20), &on_another_curve(), false);
    let key = identity(2).public().encoded().to_vec();
    let seen = Signed::decode_seen(&encode_passed(Some(&key), &said)).unwrap();
    let mut saved = mesh.setup(1).state.snapshot();
    saved.apply(&Change::Seen(seen));
    let one = mesh.restored(1, saved);
    let highest = || one.state.snapshot().seen[&id(2)].clone();

    // It is refused for its counter, goes past the one it is handed, and
    // connects again.
    two.reach(&one).await.unwrap();
    settle().await;
    assert!(two.counter() > before + (1 << 32));
    assert!(highest().statement.understood().is_some());
}

// spec: MWIR#counter-refusals
// spec: MIDN#counters
#[tokio::test(start_paused = true)]
async fn a_node_is_overtaken_by_a_statement_whose_key_it_cannot_use() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let one = mesh.node(1);
    let far = one.counter() + (1 << 20);
    for (key, limited) in [
        (on_another_curve(), false),
        (
            MeshKey::generate(Algorithm::EcdsaP384)
                .public
                .encoded()
                .to_vec(),
            true,
        ),
    ] {
        let counter = one.counter().max(far) + 1;
        let said = mesh_key_said(1, counter, &key, limited);
        assert!(one.node.inner.hear_refusal(id(1), &said).await);
        assert!(one.counter() > counter);
    }
}

// spec: MWIR#versions-that-do-not-work-together
#[tokio::test(start_paused = true)]
async fn another_node_at_the_address_says_nothing_of_versions() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let (one, three) = (mesh.node(1), mesh.node(3));
    let two = mesh.node(2);
    // The third is where the second was, whether or not the first could work
    // with it.
    for alter in [false, true] {
        if alter {
            presents(&three, |key| {
                let said = mesh_key_said(3, 9, key.public.encoded(), true);
                (identity(3).public().encoded().to_vec(), said)
            });
        }
        let failed = one.node.connect(Some(id(2)), &three.at()).await;
        let failed = failed.unwrap_err();
        assert!(matches!(failed, ConnectError::Refused { .. }), "{failed}");
        assert!(!is_apart(&one, &two));
    }
}

// spec: MWIR#versions-that-do-not-work-together
#[tokio::test(start_paused = true)]
async fn another_version_at_one_address_says_nothing_once_another_address_answers() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let _three = {
        let mut setup = mesh.setup(3);
        setup.accepted = only_weaker();
        mesh.start(setup)
    };
    let slow = Link {
        delay: Duration::from_secs(1),
        ..Link::default()
    };
    mesh.network.link(address(1), address(2), slow);
    let asking = tokio::spawn({
        let node = one.node.clone();
        async move { node.connect(Some(id(2)), &[address(3), address(2)]).await }
    });
    // Not even for as long as the other end takes to show that it has taken it.
    while !asking.is_finished() {
        assert!(!is_apart(&one, &two));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    asking.await.unwrap().unwrap();
    assert!(!is_apart(&one, &two));
}

// spec: MWIR#versions-that-do-not-work-together
#[tokio::test(start_paused = true)]
async fn a_connection_that_is_lost_says_nothing_of_versions() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let one = mesh.node(1);
    let met = |last: fn() -> Failure| {
        let inner = one.node.inner.clone();
        async move {
            let leads = [2, 3].map(|host| Lead::found(Place::Address(address(host))));
            let meets = move |at, _| async move {
                if at == address(2) {
                    return Err::<(), _>(Failure::Incompatible);
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
                Err(last())
            };
            let secrets = [first_secret()];
            let raced = inner.race(&secrets, Some(id(2)), &leads, meets);
            raced.await.is_incompatible
        }
    };
    let lost = || Failure::Lost {
        source: noq::ConnectionError::Reset,
    };
    assert_eq!(met(lost).await, Some(true));
    assert_eq!(met(|| Failure::NoAnswer).await, Some(true));
    // One whose counter was refused had finished its handshake.
    let behind = || Failure::CounterBehind { peer: id(2) };
    assert_eq!(met(behind).await, Some(false));
}

// spec: MWIR#versions-that-do-not-work-together
#[tokio::test(start_paused = true)]
async fn a_handshake_with_too_little_in_common_gives_an_alert_for_that_alone() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let classical = |handshake: &Arc<Handshake>| {
        handshake.client_with(Arc::new(rustls::crypto::CryptoProvider {
            kx_groups: vec![kx_group::X25519],
            ..rustls::crypto::aws_lc_rs::default_provider()
        }))
    };
    let later = |handshake: &Arc<Handshake>| {
        let mut tls = handshake.client();
        tls.alpn_protocols = vec![b"bes.grove/2".to_vec()];
        tls
    };
    let nameless = |handshake: &Arc<Handshake>| {
        let mut tls = handshake.client();
        tls.client_auth_cert_resolver = Arc::new(Nameless);
        tls
    };
    let end = |opened: Result<_, noq::ConnectionError>| {
        let error = opened.map(drop).unwrap_err();
        End::of(&error)
    };
    assert_eq!(
        end(open_with(&two, &one, classical).await),
        End::Incompatible
    );
    assert_eq!(end(open_with(&two, &one, later).await), End::Incompatible);
    assert_eq!(end(open_with(&two, &one, nameless).await), End::Lost);
}
