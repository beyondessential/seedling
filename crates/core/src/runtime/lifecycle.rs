use serde::{Deserialize, Serialize};

use crate::defs::resource::ResourceKind;

// spec: RT#barriers
// spec: LCY#lifecycle-states
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum LifecycleState {
    Pending,
    Scheduled,
    Running,
    Ready,
    Terminating,
    Terminated,
    Unscheduled,
}

impl LifecycleState {
    // spec: LCY#transitions
    pub fn can_transition_to(self, next: LifecycleState) -> bool {
        use LifecycleState::*;
        matches!(
            (self, next),
            // Normal forward
            (Pending, Scheduled) | (Scheduled, Running) | (Running, Ready) |
            (Ready, Terminating) | (Terminating, Terminated) | (Terminated, Unscheduled) |
            // Skips — forward within the active portion
            (Pending, Running) | (Pending, Ready) | (Pending, Terminated) |
            (Scheduled, Ready) | (Scheduled, Terminated) |
            (Running, Terminating) | (Running, Terminated) | (Ready, Terminated) |
            // Skips — any active state directly to Unscheduled (force-remove)
            (Pending, Unscheduled) | (Scheduled, Unscheduled) |
            (Running, Unscheduled) | (Ready, Unscheduled) |
            (Terminating, Unscheduled)
        )
    }

    // spec: LCY#derivation
    /// Returns true if self has reached or passed `required` in the lifecycle order.
    pub fn has_reached(self, required: LifecycleState) -> bool {
        fn ordinal(s: LifecycleState) -> u8 {
            match s {
                LifecycleState::Pending => 0,
                LifecycleState::Scheduled => 1,
                LifecycleState::Running => 2,
                LifecycleState::Ready => 3,
                LifecycleState::Terminating => 4,
                LifecycleState::Terminated => 5,
                LifecycleState::Unscheduled => 6,
            }
        }
        ordinal(self) >= ordinal(required)
    }

    /// Whether an instance of `kind` in this state satisfies a barrier
    /// waiting for `required`.
    // spec: RT#barriers
    pub fn satisfies_barrier(self, kind: ResourceKind, required: LifecycleState) -> bool {
        // A service or ingress stops only by being torn down, so one stopped
        // and started again reads as torn down until it is set up again.
        let torn_down = matches!(kind, ResourceKind::Service | ResourceKind::Ingress)
            && self.has_reached(LifecycleState::Terminating)
            && !required.has_reached(LifecycleState::Terminating);
        !torn_down && self.has_reached(required)
    }
}

#[cfg(test)]
mod tests {
    use super::LifecycleState::*;

    // spec: LCY#transitions
    #[test]
    fn valid_transitions() {
        assert!(Pending.can_transition_to(Scheduled));
        assert!(Scheduled.can_transition_to(Running));
        assert!(Running.can_transition_to(Ready));
        assert!(Ready.can_transition_to(Terminating));
        assert!(Terminating.can_transition_to(Terminated));
        assert!(Terminated.can_transition_to(Unscheduled));
    }

    // spec: LCY#transitions
    #[test]
    fn skip_transitions() {
        assert!(Running.can_transition_to(Terminated));
        assert!(Ready.can_transition_to(Terminated));
        assert!(Pending.can_transition_to(Terminated));
        assert!(Scheduled.can_transition_to(Terminated));
        assert!(Terminating.can_transition_to(Unscheduled));
    }

    // spec: LCY#transitions
    #[test]
    fn invalid_transitions() {
        assert!(!Unscheduled.can_transition_to(Running));
        assert!(!Terminated.can_transition_to(Running));
        assert!(!Terminated.can_transition_to(Pending));
        assert!(!Ready.can_transition_to(Pending));
        assert!(!Running.can_transition_to(Pending));
    }

    // spec: LCY#derivation
    // spec: LCY#lifecycle-states
    #[test]
    fn has_reached() {
        assert!(!Pending.has_reached(Running));
        assert!(!Scheduled.has_reached(Running));
        assert!(Running.has_reached(Running));
        assert!(Ready.has_reached(Running));
        assert!(Terminated.has_reached(Running));
        assert!(Terminated.has_reached(Terminated));
        assert!(!Pending.has_reached(Terminated));
        // Terminated has "passed through" Ready
        assert!(Terminated.has_reached(Ready));
    }

    // spec: RT#barriers
    #[test]
    fn a_torn_down_service_or_ingress_satisfies_only_a_wait_for_its_end() {
        use crate::defs::resource::ResourceKind;

        for kind in [ResourceKind::Service, ResourceKind::Ingress] {
            for state in [Terminating, Terminated, Unscheduled] {
                for required in [Scheduled, Running, Ready] {
                    assert!(
                        !state.satisfies_barrier(kind, required),
                        "{kind:?} {state:?} {required:?}"
                    );
                }
            }
            assert!(Terminated.satisfies_barrier(kind, Terminated));
            assert!(Unscheduled.satisfies_barrier(kind, Terminated));
            assert!(!Terminating.satisfies_barrier(kind, Terminated));
            assert!(Ready.satisfies_barrier(kind, Scheduled));
        }
        for kind in [ResourceKind::Deployment, ResourceKind::Job] {
            assert!(Terminated.satisfies_barrier(kind, Ready), "{kind:?}");
        }
    }
}
