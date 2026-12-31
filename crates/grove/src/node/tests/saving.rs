//! What becomes of a change that can't be saved.

use super::*;

/// Refuses to save anything.
struct Full;

impl State for Full {
    fn load(&self) -> Result<Saved, StateError> {
        unreachable!("the node has started already")
    }

    fn save(&self, _: &[Change]) -> Result<(), StateError> {
        Err(StateError::save("no space left"))
    }
}

// spec: MPRC#mesh-directory-contents
#[tokio::test(start_paused = true)]
async fn a_change_that_cannot_be_saved_changes_nothing() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let kept = two.reach(&one).await.unwrap();
    let state = {
        let mut changing = one.node.inner.changing.lock().unwrap();
        std::mem::replace(&mut changing.state, Arc::new(Full))
    };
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

    one.node.inner.changing.lock().unwrap().state = state;
    one.remove(2);
    assert_eq!(kept.closed().await, End::Refused);
}
