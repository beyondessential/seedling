# Round 1 bug fixes

An auto-committer in this worktree sweeps uncommitted edits into "K9: update ..." commits, so a fix can span more than one commit.

- B4: fixed. Test `oi::server::connection_tests::a_volume_shell_refuses_to_start_while_a_user_namespace_facility_is_missing`. Commits 22b0502f (spec and fix, swept), d84d6eaa (test, swept with another agent's edit), 6db83e9e (formatting, under the fix message). The determination is `System::user_namespace_facilities`, shared by the reconciler (files and clears the faults) and both shell kinds (make it themselves before allocating a range).
- B6: fixed. Test `oi::server::connection_tests::a_volume_shell_is_registered_before_its_range_is_published` (stub `StubUserDatabase::on_publish` hook). Commit b312659d.
- B1: fixed. Test `system::reconcile::tests::a_failed_unpublish_does_not_fail_a_pods_stop` (stub `StubUserDatabase::refuse_unpublish`). Commit 69e2f15d.
- B2: fixed. Test `system::reconcile::tests::a_pods_range_is_released_once_nothing_of_it_remains_and_it_is_not_to_run`. Commits 010e9bee (spec sentence and test, swept), 27fcd83e (fix). `release_ended_session_ranges` is now `release_ended_ranges(running_pods)`; the pod part runs after the apps snapshot, only with no app dropped, and shares `Actuator::pod_holder_gone` with the stop.
