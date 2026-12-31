//! What becomes of a change that can't be saved, and of a statement that can't be
//! read.

use super::{
    services::{joined, sync},
    *,
};

// spec: MPRC#mesh-directory-contents
#[tokio::test(start_paused = true)]
async fn a_change_that_cannot_be_saved_changes_nothing() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let kept = two.reach(&one).await.unwrap();
    let state = one.made_to_fail();
    state.fails_to_save(true);
    let (counter, revision) = (one.counter(), *one.node.inner.revision.borrow());

    let choices = Choices {
        reason: Some(Reason::Revoked),
        ..Choices::default()
    };
    let removed = (one.node).remove(id(2), &choices, &Asker::NOBODY, |_| true);
    assert!(removed.is_err());
    assert!(one.node.rotate_secret(&Asker::NOBODY).is_err());
    assert!(one.node.inner.renew_mesh_keys().is_err());
    assert_eq!(one.node.standing(id(2)), Standing::Trusted(HOST_SIGNER));
    assert_eq!((one.counter(), one.holds()), (counter, 1));
    settle().await;
    assert_eq!(*one.node.inner.revision.borrow(), revision);
    assert!(!kept.is_closed());

    state.fails_to_save(false);
    one.remove(2);
    assert_eq!(kept.closed().await, End::Refused);
}

// spec: MWIR#statement-streams
#[tokio::test(start_paused = true)]
async fn nothing_is_sent_past_a_statement_that_cannot_be_read() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let (mut one, two) = (mesh.node(1), mesh.node(2));
    let kept = two.reach(&one).await.unwrap();
    settle().await;
    one.node.offer(vec![sync()]);
    let (mut client, mut target, _) = joined(&two, &mut one).await;
    let state = one.made_to_fail();
    state.fails_to_read(true);
    let (first, second) = (
        admission(1, 30, DEVICE_MEMBER),
        admission(1, 31, HOST_SIGNER),
    );
    for signed in [&first, &second] {
        one.takes_in(signed.clone());
        one.node.inner.judged();
        settle().await;
    }
    let holds = |signed: &Signed| {
        let changing = two.node.inner.changing.lock().unwrap();
        changing.book.holds(signed.id())
    };
    // A failure that goes on is tried again, and holds up nothing else.
    tokio::time::sleep(Duration::from_secs(60 * 60)).await;
    assert!(!holds(&first) && !holds(&second));
    assert!(!kept.is_closed());
    client.says(b"still here", &mut target).await;
    target.says(b"so am I", &mut client).await;

    state.fails_to_read(false);
    tokio::time::sleep(Duration::from_secs(5 * 60)).await;
    assert!(holds(&first) && holds(&second));
}

// spec: MWIR#statement-streams
#[tokio::test(start_paused = true)]
async fn a_statement_dropped_before_it_is_read_is_passed_over() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let (gone, sent) = (admission(1, 30, HOST_SIGNER), admission(1, 31, HOST_SIGNER));
    one.takes_in(gone.clone());
    one.takes_in(sent.clone());
    let state = one.made_to_fail();
    state.dropped.lock().unwrap().push(gone.id());
    let kept = two.reach(&one).await.unwrap();
    settle().await;
    let changing = two.node.inner.changing.lock().unwrap();
    assert!(!changing.book.holds(gone.id()));
    assert!(changing.book.holds(sent.id()));
    assert!(!kept.is_closed());
}

// spec: MWIR#counter-refusals
#[tokio::test(start_paused = true)]
async fn a_counter_cannot_be_refused_while_its_statement_cannot_be_read() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let one = mesh.node(1);
    let two = mesh.node(2);
    let before = two.state.snapshot();
    drop(two.reach(&one).await.unwrap());
    // Further on than being started once from the snapshot can bring it.
    let passed = two.counter() + 65_536;
    while two.counter() <= passed {
        two.node.inner.renew_mesh_keys().unwrap();
    }
    drop(two.reach(&one).await.unwrap());
    settle().await;
    drop(two);

    let state = one.made_to_fail();
    state.fails_to_read(true);
    let behind = mesh.restored(2, before);
    let counter = behind.counter();
    behind.reach(&one).await.unwrap_err();
    assert_eq!(behind.counter(), counter, "it was told nothing");
    state.fails_to_read(false);
    behind.reach(&one).await.unwrap();
    assert!(behind.counter() > counter);
}
