pub mod action_call;
pub mod cancel;
pub mod oracle;
pub mod replay;
pub mod runtime;
pub mod shell;

use crate::runtime::{LifecycleState, ResourceInstance};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::Arc;

pub use cancel::CancelToken;

// spec: OPS#operation
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct OperationId(pub String);

impl OperationId {
    pub fn new() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }
}

impl Default for OperationId {
    fn default() -> Self {
        Self::new()
    }
}

// spec: SUSP#barriers
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BarrierCondition {
    pub resources: Vec<ResourceInstance>,
    pub required_state: LifecycleState,
    /// `None` means the barrier has no deadline (waits indefinitely, resumed
    /// only when the condition is satisfied or the operation is cancelled).
    // spec: SUSP#deadlines
    #[serde(default)]
    pub deadline_secs: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallKind {
    Start,
    Stop,
    Query,
    /// `rt.warm_certs(...)` — pre-provision TLS certificates without routing
    /// traffic. Records intent without affecting the standard desired state.
    // spec: RT#certificate-warming
    WarmCerts,
    /// `rt.warm_images(...)` — pre-pull container images without running them,
    /// pinning the references for autonomous-GC exemption. The image refs are
    /// not stored on the log entry: pins persist directly to `image_pins`
    /// at call time, which is what the reconciler and barrier consult.
    // spec: IMG#image-warming
    WarmImages,
    /// `rt.signal(...)` — deliver a POSIX signal to one or more container
    /// instances. The signal name is stored separately on the entry; on
    /// replay, an already-committed signal is not re-sent.
    // spec: RT#signal-delivery
    Signal,
    /// `rt.write(...)` — write a file into a volume at action runtime. The
    /// target volume is recorded as the entry's single resource; the path is
    /// stored in `extra`. On replay, an already-committed write is not
    /// re-executed.
    // spec: RT#volume-writes
    Write,
    /// `rt.exec(...)` — run a command inside a running container at action
    /// runtime. The target container instance is recorded as the entry's
    /// single resource; the exit code is stored in `extra` (decimal). On
    /// replay, an already-committed exec is not re-executed; the recorded
    /// exit code is returned through the Executed handle.
    // spec: RT#command-execution
    Exec,
    /// `Action.call(params?)` — a sub-action invocation. The entry has no
    /// resources; `extra` carries a JSON payload `{"action": <name>,
    /// "params": <validated map>}` so replay can recover the called
    /// action's name and the post-validation params without re-running
    /// validation (whose result must be deterministic across replays per
    /// `OPS#sub-action-parameters`).
    // spec: OPS#action-composition
    // spec: HIST#action-calls
    SubAction,
    /// `rt.restart(deployment)` — restart a deployment's instances. The
    /// deployment's name is stored in `extra`. The entry is committed before
    /// the restart is requested, so a replay does not request it again.
    // spec: RT#deployment-restart
    Restart,
}

// spec: HIST#action-calls
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionLogEntry {
    pub call_index: usize,
    pub call_kind: CallKind,
    pub resources: Vec<ResourceInstance>,
    /// The barriers asserted on this call, each under its own
    /// [`BarrierRecord::seq`].
    ///
    /// A call carries as many as the closure asserts on it: `s.running()`
    /// then `s.ready()` are two, and a group a collection method narrowed
    /// is another. They were one record between them until each got its
    /// own, which meant whichever wrote last displaced the rest — so a
    /// barrier could take another's passing for its own, or lose the start
    /// its deadline was measured from.
    // spec: SUSP#barrier-anchoring
    #[serde(default, alias = "barrier", deserialize_with = "de_barriers")]
    pub barriers: Vec<BarrierRecord>,
    /// Per-call_kind metadata. For `CallKind::Signal` this carries the
    /// canonical signal name (e.g. `"SIGHUP"`). Other kinds leave it `None`.
    // spec: RT#signal-delivery
    #[serde(default)]
    pub extra: Option<String>,
    /// The call was begun and its completion has not been recorded: its
    /// effect on the host may have happened. Only `rt.signal`, `rt.write`
    /// and `rt.exec` entries are ever begun.
    // spec: SUSP#side-effecting-calls
    #[serde(default)]
    pub begun: bool,
}

impl ActionLogEntry {
    // spec: SUSP#barrier-anchoring
    /// The record of the `seq`th barrier on this call, if it has one.
    pub fn barrier(&self, seq: usize) -> Option<&BarrierRecord> {
        self.barriers.iter().find(|b| b.seq == seq)
    }

    /// Record `record` against the barrier it names, replacing any record
    /// that barrier already had and leaving the others alone.
    pub fn set_barrier(&mut self, record: BarrierRecord) {
        match self.barriers.iter_mut().find(|b| b.seq == record.seq) {
            Some(existing) => *existing = record,
            None => self.barriers.push(record),
        }
    }
}

/// Reads a `barriers` list, and also a lone `barrier` as written before
/// an entry could hold more than one.
fn de_barriers<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<BarrierRecord>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        Many(Vec<BarrierRecord>),
        One(Option<BarrierRecord>),
    }
    Ok(match OneOrMany::deserialize(d)? {
        OneOrMany::Many(v) => v,
        OneOrMany::One(Some(b)) => vec![b],
        OneOrMany::One(None) => Vec::new(),
    })
}

// spec: SUSP#deadlines
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BarrierRecord {
    /// Which barrier on the call this is: the position of the barrier
    /// among those the closure asserts on that call, counted from zero.
    ///
    /// The closure makes the same calls in the same order on every pass,
    /// so a barrier is at the same position on each, and this names it
    /// without depending on what it waits for. Its resources are not usable
    /// for that — a replica may come or go between passes and it is still
    /// the same barrier — and neither is its required state, since nothing
    /// stops a closure asserting the same state twice on one call.
    // spec: SUSP#barrier-anchoring
    #[serde(default)]
    pub seq: usize,
    pub required_state: LifecycleState,
    /// `None` means the barrier has no deadline.
    #[serde(default)]
    pub deadline_secs: Option<u64>,
    pub satisfied: bool,
    pub started_at_secs: Option<u64>,
}

// spec: SUSP#replay
/// The committed log does not describe the calls the closure is making.
///
/// Means the script changed between the crash and the replay, or the engine
/// took a different branch. Either way the recorded results cannot be
/// attributed to the calls now being made.
// spec: SUSP#positional-replay
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayMismatch {
    /// A different kind of call is being made at this position.
    Kind {
        call_index: usize,
        expected: CallKind,
        found: CallKind,
    },
    /// The right kind of call, but its recorded argument differs.
    ///
    /// Only for arguments that are stable across passes by construction. The
    /// resolved instance set is *not* one of those — a replica may be added
    /// or retired between passes and it is still the same call — but a
    /// literal like a signal name is: it comes from the script text, so a
    /// change means the script changed under the log.
    Extra {
        call_index: usize,
        kind: CallKind,
        expected: String,
        found: Option<String>,
    },
}

impl ReplayMismatch {
    pub fn call_index(&self) -> usize {
        match self {
            Self::Kind { call_index, .. } | Self::Extra { call_index, .. } => *call_index,
        }
    }
}

impl std::fmt::Display for ReplayMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Kind {
                call_index,
                expected,
                found,
            } => write!(
                f,
                "replay diverged at call {call_index}: the log records a {found:?} but the \
                 script is making a {expected:?}"
            ),
            // This message is the whole explanation an operator gets for why
            // an operation refused to resume, so it prints the recorded
            // argument itself rather than its `Option` wrapper.
            Self::Extra {
                call_index,
                kind,
                expected,
                found: Some(found),
            } => write!(
                f,
                "replay diverged at call {call_index}: the log records a {kind:?} of `{found}` \
                 but the script is making one of `{expected}`"
            ),
            Self::Extra {
                call_index,
                kind,
                expected,
                found: None,
            } => write!(
                f,
                "replay diverged at call {call_index}: the log records a {kind:?} with no \
                 recorded argument but the script is making one of `{expected}`"
            ),
        }
    }
}

pub struct ReplayContext {
    pub operation_id: OperationId,
    pub call_index: usize,
    pub committed: Vec<ActionLogEntry>,
    pub pending: Vec<ActionLogEntry>,
    /// How many barriers each call has had asserted on it so far this pass,
    /// which is where the next one's position comes from.
    // spec: SUSP#barrier-anchoring
    pub barrier_seq: std::collections::HashMap<usize, usize>,
    pub pending_barrier: Option<BarrierCondition>,
    pub now_secs: Arc<dyn Fn() -> u64 + Send + Sync>,
    pub world: Arc<dyn oracle::WorldStateOracle>,
    /// Cancellation signal for the current operation. Checked at the entry of
    /// every barrier / stop call so an in-flight cancel aborts cleanly instead
    /// of waiting for the next deadline.
    // spec: OPS#cancellation
    pub cancel_token: Arc<CancelToken>,
    /// Definitions of dynamic (anonymous) resources started during this pass.
    /// Populated by rt.start() calls in the action closure; read by the
    /// reconciler to compute desired state for resources not in the static AppDef.
    pub dynamic_defs: std::collections::HashMap<
        crate::runtime::ResourceInstance,
        crate::defs::resource::Resource,
    >,
    /// When set, the replay is running in _probe_ mode: all `rt.*` calls that
    /// would normally mutate state or wait on the world are short-circuited,
    /// and image references extracted from `rt.start` / `rt.warm_images`
    /// resources are appended to this set. The call site never needs to
    /// inspect it directly — it uses [`probe_mode`](Self::probe_mode) instead.
    // spec: IMG#image-discovery
    pub probe_images: Option<Arc<Mutex<std::collections::BTreeSet<String>>>>,
    /// Hook for `rt.signal()`. The runtime calls this synchronously to deliver
    /// a POSIX signal to a running container. `None` in test / stub contexts
    /// where no real container runtime is present.
    // spec: RT#signal-delivery
    pub container_signaler: Option<Arc<dyn ContainerSignaler>>,
    /// Hook for `rt.write()`. The runtime calls this synchronously to write a
    /// file into a volume during action execution. `None` in test / stub
    /// contexts where no real filesystem is involved.
    // spec: RT#volume-writes
    pub volume_writer: Option<Arc<dyn VolumeWriter>>,
    /// Hook for `rt.exec()`. The runtime calls this synchronously to run a
    /// command inside a running container during action execution. `None` in
    /// test / stub contexts where no real container runtime is present.
    // spec: RT#command-execution
    pub executor: Option<Arc<dyn Executor>>,
    /// Commits an entry to the action log at once, for the calls that must be
    /// on record before they act on the host.
    // spec: SUSP#side-effecting-calls
    pub early_commit: Option<replay::EarlyCommit>,
    /// Cipher protecting secret values the action execution log records.
    /// `None` in test / stub contexts, where a call that would record a
    /// secret value fails rather than recording it in the clear.
    // spec: SEC#storage
    pub cipher: Option<Arc<crate::runtime::secrets::Cipher>>,
    /// The closure is a shell session's rather than a lifecycle operation's.
    /// The dynamic resources it starts are recorded against the session, and
    /// its `rt.start` and `rt.stop` act on dynamic resources only.
    // spec: RT#starting-resources
    // spec: RT#stopping-resources
    pub is_shell: bool,
    /// What `rt.start` and `rt.stop` leave out on account of gates.
    // spec: RT#resources-a-gate-holds
    pub gate_exclusions: crate::runtime::gates::Exclusions,
}

/// Synchronous side-effect handle the BSL `rt.signal` call uses to actually
/// deliver a signal to a running container. Implemented in the operation
/// loop (`runtime/operations/adapters.rs`) on top of the system actuator;
/// stubbed out in language-only tests where no real runtime exists.
// spec: RT#signal-delivery
pub trait ContainerSignaler: Send + Sync {
    /// Deliver `signal` to the named container's PID 1.
    /// Returns `Ok(true)` when the signal was sent, `Ok(false)` when the
    /// container was already gone (no error condition for replay safety).
    fn signal(&self, container_name: &str, signal: &str) -> Result<bool, String>;
}

/// Identifies which volume a runtime-time `rt.write` should land in. Resolved
/// to a host path by the [`VolumeWriter`] impl in the operation loop.
// spec: RT#volume-writes
#[derive(Debug, Clone)]
pub enum VolumeWriteTarget {
    /// A named static volume scoped to the current app, with its declared
    /// file writes, which seed its storage if the write has to create it.
    NamedVolume {
        name: String,
        tmpfs: bool,
        writes: crate::system::volume_store::DeclaredWrites,
    },
    /// An anonymous volume created earlier in the action closure, with its
    /// owner.
    AnonymousVolume {
        anon_id: String,
        tmpfs: bool,
        owner: crate::system::volume_store::VolumeOwner,
    },
    /// An external volume that resolved to storage, through the operation's
    /// bindings (`ACN#volume-params`) or the host's mappings.
    ExternalBound { host_path: std::path::PathBuf },
}

impl VolumeWriteTarget {
    /// The owner a file `rt.write` writes into the target is given: the
    /// volume's, and user and group 0 for an external volume, which declares
    /// none.
    // spec: RT#volume-writes
    pub fn owner(&self) -> crate::system::volume_store::VolumeOwner {
        match self {
            Self::NamedVolume { writes, .. } => writes.owner,
            Self::AnonymousVolume { owner, .. } => *owner,
            Self::ExternalBound { .. } => crate::system::volume_store::VolumeOwner::default(),
        }
    }
}

/// Synchronous side-effect handle the BSL `rt.write` call uses to materialise
/// a file into a volume at action runtime. Implemented in the operation loop
/// on top of the system actuator's `safe_volume_write`; stubbed out in
/// language-only tests where no real filesystem is involved.
// spec: RT#volume-writes
pub trait VolumeWriter: Send + Sync {
    /// Resolve `target` to a host path and write `contents` to `path` within
    /// it. The implementation must enforce `openat2(RESOLVE_BENEATH)`-style
    /// path confinement so the write cannot escape the volume root.
    fn write(
        &self,
        app: &str,
        target: VolumeWriteTarget,
        path: &str,
        contents: &[u8],
    ) -> Result<(), String>;

    /// Where the external volume `name` resolves to through the host's external
    /// volume mappings for `app`: `None` if it resolves to nothing. An error
    /// is that the mappings could not be read, which is not the same answer.
    // spec: VOL#external-volumes
    fn resolve_external(
        &self,
        app: &str,
        name: &str,
    ) -> Result<Option<ResolvedExternalWrite>, String>;
}

/// Where an external volume's mapping puts it on the host.
// spec: RT#volume-writes
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedExternalWrite {
    pub host_path: std::path::PathBuf,
    pub read_only: bool,
}

/// Synchronous side-effect handle the BSL `rt.exec` call uses to run a
/// command inside a running container at action runtime. Implemented in the
/// operation loop on top of `ContainerRuntime::exec_command`; stubbed out in
/// language-only tests where no real container runtime is present.
// spec: RT#command-execution
pub trait Executor: Send + Sync {
    /// Whether `target` is a running container right now. Asked before the
    /// call is put on record, so a target that is not running leaves nothing
    /// behind to be mistaken, on replay, for a command that may have run.
    // spec: RT#command-execution
    fn check_running(&self, target: &ResourceInstance) -> Result<(), String> {
        let _ = target;
        Ok(())
    }

    /// Run `argv` inside the running container `name`, layering `extra_env`
    /// on top of the container's environment. Blocks until the command exits
    /// and returns the exit code.
    fn exec(
        &self,
        target: &ResourceInstance,
        argv: &[String],
        extra_env: &[(String, String)],
    ) -> Result<i32, String>;
}

impl fmt::Debug for ReplayContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReplayContext")
            .field("operation_id", &self.operation_id)
            .field("call_index", &self.call_index)
            .field("committed", &self.committed)
            .field("pending", &self.pending)
            .field("pending_barrier", &self.pending_barrier)
            .field(
                "dynamic_defs",
                &self.dynamic_defs.keys().collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

impl ReplayContext {
    pub fn new(
        operation_id: OperationId,
        committed: Vec<ActionLogEntry>,
        world: Arc<dyn oracle::WorldStateOracle>,
        cancel_token: Arc<CancelToken>,
    ) -> Self {
        Self {
            operation_id,
            call_index: 0,
            committed,
            pending: Vec::new(),
            barrier_seq: std::collections::HashMap::new(),
            pending_barrier: None,
            now_secs: Arc::new(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
            }),
            world,
            cancel_token,
            dynamic_defs: std::collections::HashMap::new(),
            probe_images: None,
            container_signaler: None,
            volume_writer: None,
            executor: None,
            early_commit: None,
            cipher: None,
            is_shell: false,
            gate_exclusions: Default::default(),
        }
    }

    /// Construct a `ReplayContext` configured for probe execution: no
    /// committed entries, no real oracle, and an image-capture buffer.
    // spec: IMG#image-discovery
    pub fn new_probe(
        operation_id: OperationId,
        world: Arc<dyn oracle::WorldStateOracle>,
        cancel_token: Arc<CancelToken>,
        probe_images: Arc<Mutex<std::collections::BTreeSet<String>>>,
    ) -> Self {
        let mut ctx = Self::new(operation_id, Vec::new(), world, cancel_token);
        ctx.probe_images = Some(probe_images);
        ctx
    }

    /// `true` when the replay is running in probe mode.
    pub fn probe_mode(&self) -> bool {
        self.probe_images.is_some()
    }

    pub fn is_replaying(&self) -> bool {
        self.call_index < self.committed.len()
    }

    // spec: SUSP#barrier-anchoring
    /// Hand out the position of the next barrier asserted on `call_index`.
    ///
    /// Counted afresh each pass, which is what makes it the same number for
    /// the same barrier every time: the closure is re-executed from the
    /// start and makes the same calls in the same order.
    pub fn next_barrier_seq(&mut self, call_index: usize) -> usize {
        let next = self.barrier_seq.entry(call_index).or_default();
        let seq = *next;
        *next += 1;
        seq
    }

    pub fn committed_entry(&self) -> Option<&ActionLogEntry> {
        self.committed.get(self.call_index)
    }

    /// Consume the committed entry for the call being made *at this position*,
    /// or `None` when this call is running for the first time.
    ///
    /// The action log is positional: `call_index` walks `committed` in the
    /// order the closure makes its calls. `do_exec` always understood that;
    /// `do_signal` did not, and scanned the whole log for any entry with the
    /// same resources and signal. Both halves of that are wrong. A second,
    /// identical `rt.signal` later in the same closure matched the first
    /// entry and was swallowed — the signal was never delivered. And when the
    /// resolved instance set changed between passes, no entry matched, so a
    /// signal already delivered before the crash was delivered again.
    ///
    /// Advancing the index is part of consuming the entry, so a caller cannot
    /// check without advancing or advance without checking.
    // spec: SUSP#positional-replay
    /// `expect_extra` is checked when the caller's argument is stable across
    /// passes by construction; pass `None` to skip the check. Positional
    /// matching alone would treat a script edit that changes the argument at
    /// this position — `SIGHUP` to `SIGTERM`, say — as already replayed, and
    /// silently never deliver the new one.
    pub fn replay_step(
        &mut self,
        expect: CallKind,
        expect_extra: Option<&str>,
    ) -> Result<Option<ActionLogEntry>, ReplayMismatch> {
        if !self.is_replaying() {
            return Ok(None);
        }
        let entry = self.committed[self.call_index].clone();
        if entry.call_kind != expect {
            return Err(ReplayMismatch::Kind {
                call_index: self.call_index,
                expected: expect,
                found: entry.call_kind,
            });
        }
        if let Some(expected) = expect_extra
            && entry.extra.as_deref() != Some(expected)
        {
            return Err(ReplayMismatch::Extra {
                call_index: self.call_index,
                kind: expect,
                expected: expected.to_owned(),
                found: entry.extra.clone(),
            });
        }
        self.call_index += 1;
        Ok(Some(entry))
    }

    /// Commit `entry` at once, with this pass's earlier entries, so that a
    /// log holding `entry` holds every call before it: a replay reads entries
    /// by position, and one at a position whose predecessors are missing
    /// would be read as another call's.
    ///
    /// The earlier entries stay pending, so their barriers can still be
    /// recorded against them. Returns `Ok(false)` when the log cannot commit
    /// mid-pass.
    // spec: SUSP#side-effecting-calls
    pub fn commit_through(&self, entry: &ActionLogEntry) -> Result<bool, String> {
        let Some(commit) = &self.early_commit else {
            return Ok(false);
        };
        let mut batch = self.pending.clone();
        batch.push(entry.clone());
        commit(&batch)?;
        Ok(true)
    }

    pub fn take_pending(&mut self) -> Vec<ActionLogEntry> {
        std::mem::take(&mut self.pending)
    }
}

pub type SharedContext = Arc<Mutex<ReplayContext>>;
