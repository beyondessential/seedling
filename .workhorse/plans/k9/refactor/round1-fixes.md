# Round 1 bug fixes

An auto-committer in this worktree sweeps uncommitted edits into "K9: update ..." commits, so a fix can span more than one commit.

- B4: fixed. Test `oi::server::connection_tests::a_volume_shell_refuses_to_start_while_a_user_namespace_facility_is_missing`. Commits 22b0502f (spec and fix, swept), d84d6eaa (test, swept with another agent's edit), 6db83e9e (formatting, under the fix message). The determination is `System::user_namespace_facilities`, shared by the reconciler (files and clears the faults) and both shell kinds (make it themselves before allocating a range).
- B6: fixed. Test `oi::server::connection_tests::a_volume_shell_is_registered_before_its_range_is_published` (stub `StubUserDatabase::on_publish` hook). Commit b312659d.
- B1: fixed. Test `system::reconcile::tests::a_failed_unpublish_does_not_fail_a_pods_stop` (stub `StubUserDatabase::refuse_unpublish`). Commit 69e2f15d.
- B2: fixed. Test `system::reconcile::tests::a_pods_range_is_released_once_nothing_of_it_remains_and_it_is_not_to_run`. Commits 010e9bee (spec sentence and test, swept), 27fcd83e (fix). `release_ended_session_ranges` is now `release_ended_ranges(running_pods)`; the pod part runs after the apps snapshot, only with no app dropped, and shares `Actuator::pod_holder_gone` with the stop.
- B3: fixed. Test `oi::server::connection_tests::an_app_shell_refuses_a_volume_on_an_unmappable_filesystem`. Commit 622de2e2. `check_mounts_mappable` is now a free function in `actuator/pod.rs` shared by pods and app shells; the volume shell keeps its own (display-name messages), left for L22.
- B5: fixed. Test `system::reconcile::pods::update_tests::a_jobs_staleness_is_not_known_while_its_unmapped_hash_cannot_be_looked_up`. Commits 56d5d159 (swept), 9a4fd1b7 (fix message; also moves `starts_held_by_stale_instances`'s doc comment back onto it). The staleness decision is the pure `spec_stale`; a failed unmapped-hash lookup fails the instance's observation.
