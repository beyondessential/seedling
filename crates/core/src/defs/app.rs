use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rhai::{AST, CustomType, Dynamic, Engine, EvalAltResult, FnPtr, Map, Position, TypeBuilder};
use seedling_protocol::names::{ActionName, AppName, GateName, ParamName, ShellName};

use seedling_bundle::Bundle;

use super::{
    Holder,
    action::{ActionDef, ShellDef},
    backup::{Backup, BackupDef},
    collection::Collection,
    gate::GateDef,
    param_def::ParamDef,
    resource::{Resource, ResourceId, ResourceKind},
};

mod action;
mod backup;
mod collection;
mod deployment;
mod file;
mod gate;
mod job;
mod param;
mod postgres;
mod service;
mod shell;
mod volume;

// ---------------------------------------------------------------------------
// Thread-local closure capture buffer
// ---------------------------------------------------------------------------

/// Closures registered by the BSL script during a single re-run in
/// `run_operation`. Never stored persistently — activated on demand, consumed
/// immediately after the re-run, then discarded.
#[derive(Default)]
pub(crate) struct ClosureCapture {
    pub actions: BTreeMap<ActionName, FnPtr>,
    pub shells: BTreeMap<ShellName, FnPtr>,
    /// Each declared gate's body, or `None` for a gate declared with none.
    pub gates: BTreeMap<GateName, Option<FnPtr>>,
}

thread_local! {
    static CLOSURE_CAPTURE: RefCell<Option<ClosureCapture>> = const { RefCell::new(None) };
}

/// Activate the closure capture buffer on this thread. While active, every
/// `on_action` and `on_shell` call will push its `FnPtr` into the buffer in addition to writing metadata
/// into `AppDef`. Has no effect (and causes no allocation) when not active.
pub(crate) fn begin_closure_capture() {
    CLOSURE_CAPTURE.with(|c| *c.borrow_mut() = Some(ClosureCapture::default()));
}

/// Deactivate the buffer and return whatever was captured. Must be called
/// exactly once after `begin_closure_capture`, even if the script run fails.
pub(crate) fn end_closure_capture() -> ClosureCapture {
    CLOSURE_CAPTURE.with(|c| c.borrow_mut().take().unwrap_or_default())
}

/// Evaluate `app`'s script again to recover the closures it registered, which
/// the definition does not keep.
///
/// The evaluation sees `app`'s name and stored parameter values, and is
/// discarded once the closures are taken from it.
pub(crate) fn capture_closures(
    engine: &Engine,
    script_ast: &AST,
    app: &App,
) -> Result<ClosureCapture, Box<EvalAltResult>> {
    let (mut scope, fresh_app) = super::scope(Arc::clone(&app.bundle));
    let _evaluation = fresh_app.guard_evaluation();
    let _seed = app
        .seed
        .as_ref()
        .map(crate::runtime::seeds::AppSeedFrame::enter);
    // spec: PGDB#connection-details
    // spec: SVC#assigned-ports
    let _allocations = app.allocations.as_ref().map(|held| held.install());
    let app_name = app.def.load().name.clone();
    fresh_app.def.rcu(|d| {
        let mut d = (**d).clone();
        d.name = app_name.clone();
        d
    });
    // spec: PRM#parameter-storage
    *fresh_app.stored.lock() = app.stored.lock().clone();
    begin_closure_capture();
    let run_result = engine.run_ast_with_scope(&mut scope, script_ast);
    let captured = end_closure_capture();
    run_result?;
    super::gate::resolve_exclusive_selections(&fresh_app)
        .map_err(|e| Box::new(EvalAltResult::ErrorRuntime(e.into(), Position::NONE)))?;
    check_idempotent(&fresh_app.def.load(), &app.def.load());
    Ok(captured)
}

/// Compare a freshly-evaluated AppDef against the stored one and warn if they
/// differ. A mismatch means the BSL script produces different structure on
/// re-run, which indicates a non-idempotent script and may cause the closure's
/// captured variables to be inconsistent with the stored resource state.
// spec: SUSP#replay
fn check_idempotent(fresh: &AppDef, stored: &AppDef) {
    let mut diffs: Vec<&str> = Vec::new();

    if fresh.actions.keys().ne(stored.actions.keys()) {
        diffs.push("actions");
    }
    if fresh.shells.keys().ne(stored.shells.keys()) {
        diffs.push("shells");
    }
    if fresh.resources.keys().ne(stored.resources.keys()) {
        diffs.push("resources");
    }
    if fresh.params != stored.params {
        diffs.push("params");
    }
    if fresh.gates != stored.gates {
        diffs.push("gates");
    }

    if !diffs.is_empty() {
        tracing::warn!(
            fields = diffs.join(", "),
            "BSL script produced a different AppDef on re-run; \
             script may not be idempotent"
        );
    }
}

fn capture_action(name: ActionName, fnptr: FnPtr) {
    CLOSURE_CAPTURE.with(|c| {
        if let Some(ref mut store) = *c.borrow_mut() {
            store.actions.insert(name, fnptr);
        }
    });
}

pub(crate) fn capture_gate(name: GateName, body: Option<FnPtr>) {
    CLOSURE_CAPTURE.with(|c| {
        if let Some(ref mut store) = *c.borrow_mut() {
            match body {
                Some(body) => {
                    store.gates.insert(name, Some(body));
                }
                None => {
                    store.gates.entry(name).or_insert(None);
                }
            }
        }
    });
}

fn capture_shell(name: ShellName, fnptr: FnPtr) {
    CLOSURE_CAPTURE.with(|c| {
        if let Some(ref mut store) = *c.borrow_mut() {
            store.shells.insert(name, fnptr);
        }
    });
}

// ---------------------------------------------------------------------------
// Thread-local validator capture
// ---------------------------------------------------------------------------

thread_local! {
    static VALIDATOR_CAPTURE: RefCell<Option<BTreeMap<ParamName, FnPtr>>> = const { RefCell::new(None) };
    static IN_VALIDATOR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Start collecting `param.validate` closures on this thread. Evaluations
/// that will not run validators leave the buffer inactive, and the closures
/// are dropped.
pub(crate) fn begin_validator_capture() {
    VALIDATOR_CAPTURE.with(|c| *c.borrow_mut() = Some(BTreeMap::new()));
}

/// Stop collecting and return what was captured. Must be called once after
/// `begin_validator_capture`, whether or not the script run succeeded.
pub(crate) fn end_validator_capture() -> BTreeMap<ParamName, FnPtr> {
    VALIDATOR_CAPTURE.with(|c| c.borrow_mut().take().unwrap_or_default())
}

pub(crate) fn capture_validator(name: ParamName, fnptr: FnPtr) {
    VALIDATOR_CAPTURE.with(|c| {
        if let Some(ref mut store) = *c.borrow_mut() {
            store.insert(name, fnptr);
        }
    });
}

/// Marks the thread as running a validator for as long as the guard lives,
/// so that resource definitions throw.
// spec: PARAM#validators
pub(crate) struct ValidatorFrame(());

impl ValidatorFrame {
    pub fn enter() -> Self {
        IN_VALIDATOR.with(|v| v.set(true));
        Self(())
    }
}

impl Drop for ValidatorFrame {
    fn drop(&mut self) {
        IN_VALIDATOR.with(|v| v.set(false));
    }
}

/// Refuse a change to the app or any of its resources made from within a
/// validator.
// spec: PARAM#validators
// spec: APP#validator-immutability
pub(crate) fn ensure_not_validating() -> Result<(), Box<rhai::EvalAltResult>> {
    if IN_VALIDATOR.with(|v| v.get()) {
        return Err("a validator must not change the app or its resources".into());
    }
    Ok(())
}

/// Refuse a declaration made from within an action closure, where the
/// definition is already fixed.
// spec: APP#action-context
pub(crate) fn ensure_not_in_action_closure(what: &str) -> Result<(), Box<rhai::EvalAltResult>> {
    if crate::runtime::barrier::runtime::is_in_action_closure() {
        return Err(format!("{what} cannot be called from within an action closure").into());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Static resource references
// ---------------------------------------------------------------------------

/// A resource type that `app.<kind>(name)` hands back as a frozen reference in
/// the action context.
///
/// One implementation per named resource type, so [`static_ref`] can do the
/// lookup for all of them rather than each method repeating it.
pub(crate) trait StaticResource: Clone {
    /// The kind this type is filed under in [`AppDef::resources`].
    const KIND: ResourceKind;

    /// The resource as this type, when the entry holds this variant.
    fn from_resource(resource: &Resource) -> Option<&Self>;

    /// Mark the handle frozen, which every static reference in the action
    /// context is.
    // spec: APP#static-resource-immutability
    fn freeze(&mut self);
}

/// The static resource `name` of type `T` in `app`, as a frozen reference.
///
/// Every named-resource method resolves the same way in the action context, so
/// the lookup lives here rather than in each of them: one diagnosis for a name
/// that is not there, and nothing for the next resource type to copy. It reads
/// the definition of the `App` it was called on, so an `App` rebuilt from
/// another generation answers from that generation rather than the current
/// one.
// spec: APP#named-resources
pub(crate) fn static_ref<T: StaticResource>(
    app: &App,
    name: &str,
) -> Result<T, Box<rhai::EvalAltResult>> {
    let def = app.def.load();
    let id = ResourceId {
        kind: T::KIND,
        name: Arc::new(name.to_owned()),
    };
    let Some(resource) = def.resources.get(&id) else {
        return Err(no_static_resource(&def, T::KIND, name));
    };
    let mut handle = T::from_resource(resource)
        .ok_or_else(|| -> Box<rhai::EvalAltResult> {
            format!(
                "internal: '{name}' is filed as {} but holds a {}",
                noun(T::KIND),
                noun(resource.kind())
            )
            .into()
        })?
        .clone();
    handle.freeze();
    Ok(handle)
}

/// The error for a name that is not a static resource of `kind`.
///
/// `resources` is keyed by kind and name together, so a name declared as
/// another kind misses the lookup exactly as one never declared does. Saying
/// which kind holds it is the difference between a one-line fix and a hunt for
/// a typo that was never made.
fn no_static_resource(def: &AppDef, kind: ResourceKind, name: &str) -> Box<rhai::EvalAltResult> {
    let held_by = def
        .resources
        .keys()
        .find(|id| id.name.as_str() == name)
        .map(|id| id.kind);
    match held_by {
        Some(other) => format!(
            "no static {} named '{name}': it is a {}",
            noun(kind),
            noun(other)
        ),
        None => format!("no static {} named '{name}'", noun(kind)),
    }
    .into()
}

/// How a resource kind is named to a script author.
///
/// Separate from the kind slugs the runtime persists and parses, which are
/// written for machines and must not change under them.
fn noun(kind: ResourceKind) -> &'static str {
    match kind {
        ResourceKind::Parameter => "parameter",
        ResourceKind::Service => "service",
        ResourceKind::Ingress => "ingress",
        ResourceKind::Deployment => "deployment",
        ResourceKind::Job => "job",
        ResourceKind::Volume => "volume",
        ResourceKind::ExternalVolume => "external volume",
        ResourceKind::ExternalService => "external service",
        ResourceKind::PostgresDatabase => "Postgres database",
        ResourceKind::Action => "action",
    }
}

// ---------------------------------------------------------------------------
// Thread-local action-call table
// ---------------------------------------------------------------------------

// spec: ACN#action-handles
// spec: ACN#action-invocation
// spec: OPS#action-composition
/// Per-operation lookup table for `Action.call`. Populated by `replay.rs`
/// around the call to `engine.eval_ast_with_scope(...)` so that
/// `app.action(name)` and `Action.call(...)` can find the captured FnPtrs
/// for actions defined in the script. The stack supports the no-recursion
/// guarantee: each `.call()` pushes its action name on entry and pops on
/// exit (via [`SubActionFrame`] for exception safety), so a cycle is
/// rejected before the closure runs.
pub(crate) struct ActionCallTable {
    pub actions: BTreeMap<ActionName, FnPtr>,
    pub stack: Vec<ActionName>,
}

thread_local! {
    static ACTION_CALL_TABLE: RefCell<Option<ActionCallTable>> = const { RefCell::new(None) };
}

/// Install an `ActionCallTable` for the duration of the closure passed to
/// `f`. An outer action's name seeds the call stack so `.call(<self>)`
/// inside it is rejected as recursion; a gate's body, which no action can
/// call, seeds none.
pub(crate) fn with_action_call_table<R>(
    actions: BTreeMap<ActionName, FnPtr>,
    outer: Option<ActionName>,
    f: impl FnOnce() -> R,
) -> R {
    let table = ActionCallTable {
        actions,
        stack: outer.into_iter().collect(),
    };
    ACTION_CALL_TABLE.with(|t| *t.borrow_mut() = Some(table));
    let result = f();
    ACTION_CALL_TABLE.with(|t| t.borrow_mut().take());
    result
}

/// Look up the FnPtr for `name` in the active call table. Returns
/// `Ok(None)` when no table is active (which is itself a script error
/// that the caller surfaces as "must be called inside an action").
pub(crate) fn action_call_lookup(name: &ActionName) -> Result<Option<FnPtr>, &'static str> {
    ACTION_CALL_TABLE.with(|t| match t.borrow().as_ref() {
        None => Err("no active action call table"),
        Some(table) => Ok(table.actions.get(name).cloned()),
    })
}

/// Snapshot the active call stack for cycle reporting.
pub(crate) fn action_call_stack() -> Option<Vec<ActionName>> {
    ACTION_CALL_TABLE.with(|t| t.borrow().as_ref().map(|table| table.stack.clone()))
}

/// RAII guard that pushes an action name on the active call stack and
/// pops it when dropped, even if the body panics or the closure
/// propagates an exception. Returns an error if the table is not
/// active (caller must already have rejected this case).
pub(crate) struct SubActionFrame {
    name: ActionName,
}

impl SubActionFrame {
    pub fn enter(name: ActionName) -> Self {
        ACTION_CALL_TABLE.with(|t| {
            if let Some(table) = t.borrow_mut().as_mut() {
                table.stack.push(name.clone());
            }
        });
        Self { name }
    }
}

impl Drop for SubActionFrame {
    fn drop(&mut self) {
        ACTION_CALL_TABLE.with(|t| {
            if let Some(table) = t.borrow_mut().as_mut() {
                if let Some(top) = table.stack.last() {
                    debug_assert_eq!(
                        top, &self.name,
                        "action call stack imbalance: expected {:?} on top, found {:?}",
                        self.name, top
                    );
                }
                table.stack.pop();
            }
        });
    }
}

thread_local! {
    static APPDEF_HOLDER: RefCell<Option<Arc<arc_swap::ArcSwap<AppDef>>>> = const { RefCell::new(None) };
}

pub(crate) fn set_appdef_holder(holder: &Arc<arc_swap::ArcSwap<AppDef>>) {
    APPDEF_HOLDER.with(|h| *h.borrow_mut() = Some(holder.clone()));
}

pub(crate) fn clear_appdef_holder() {
    APPDEF_HOLDER.with(|h| *h.borrow_mut() = None);
}

// spec: ACN#scheduled-actions
pub(crate) fn append_action_schedule(action_name: &ActionName, expr: &str) {
    APPDEF_HOLDER.with(|h| {
        if let Some(ref holder) = *h.borrow() {
            holder.rcu(|d| {
                let mut d = (**d).clone();
                if let Some(action_def) = d.actions.get_mut(action_name.as_str()) {
                    action_def.schedules.push(expr.to_owned());
                }
                d
            });
        }
    });
}

// ---------------------------------------------------------------------------
// AppDef — Send, shared with the Reconciler
// ---------------------------------------------------------------------------

// spec: APP#named-resources
#[derive(Debug, Default, Clone)]
pub struct AppDef {
    pub name: AppName,
    /// Free-form description of the application, set via `app.description()`.
    // spec: APP#app-description
    pub description: Option<String>,
    /// Canopy application type, set via `app.canopy_type()`.
    pub canopy_type: Option<String>,
    /// Parameters declared by the BSL script via `app.param()`, with optional schema metadata.
    pub params: BTreeMap<ParamName, ParamDef>,
    pub resources: BTreeMap<ResourceId, Resource>,
    /// Action metadata (name, description). No FnPtrs — closures are
    /// recovered on demand via the thread-local capture buffer.
    pub actions: BTreeMap<ActionName, ActionDef>,
    pub shells: BTreeMap<ShellName, ShellDef>,
    /// Names of parameters that have a validator attached.
    // spec: PARAM#validators
    pub validators: BTreeSet<ParamName>,
    /// Gates declared by the BSL script via `app.gate()`, with what they
    /// declare. Their bodies are recovered from the capture buffer.
    // spec: GATE#declaration
    pub gates: BTreeMap<GateName, GateDef>,
    /// Backups declared by the BSL script via `app.backup()`, by backup type.
    pub backups: BTreeMap<String, Backup>,
    /// Values the evaluation derived from the app seed, withheld wherever
    /// secret parameter values are.
    pub derived: crate::runtime::redact::SensitiveValues,
}

/// The Canopy applications an app is reported as, and which of its resources
/// belong to one other than its own.
// spec: CNR#canopy-applications-of-an-app
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanopyApplications {
    /// The app's own Canopy application type.
    pub own: String,
    /// The type of each resource that belongs to another application. A
    /// resource not listed belongs to the app's own application.
    pub others: BTreeMap<ResourceId, String>,
}

impl CanopyApplications {
    /// The application types, the app's own first and the rest in ascending
    /// order.
    pub fn types(&self) -> Vec<&str> {
        let rest: BTreeSet<&str> = self.others.values().map(String::as_str).collect();
        std::iter::once(self.own.as_str()).chain(rest).collect()
    }
}

impl AppDef {
    /// The Canopy applications the definition declares, or `None` where the
    /// app declares no Canopy type and so relies on none.
    // spec: CNR#canopy-applications-of-an-app
    // spec: APP#resource-canopy-types
    pub fn canopy_applications(&self) -> Option<CanopyApplications> {
        let own = self.canopy_type.clone()?;
        let others = self
            .resources
            .iter()
            .filter_map(|(id, resource)| {
                let declared = resource.canopy_type()?;
                (declared != own).then(|| (id.clone(), declared))
            })
            .collect();
        Some(CanopyApplications { own, others })
    }

    /// What each backup the definition declares covers, by backup type.
    // spec: BKD#declaration
    pub fn declared_backups(&self) -> BTreeMap<String, BackupDef> {
        self.backups
            .iter()
            .map(|(backup_type, backup)| (backup_type.clone(), backup.def.lock().clone()))
            .collect()
    }

    // spec: SEC#matching
    /// The sensitive values of an app with this definition and `stored`
    /// parameter values: the stored and default values of the parameters it
    /// marks secret, the default values of its actions' and shells' secret
    /// params, and the values its evaluation derived.
    pub fn sensitive(
        &self,
        stored: &BTreeMap<String, String>,
    ) -> crate::runtime::redact::SensitiveValues {
        let mut values = self.derived.clone();
        for (name, schema) in self.params.iter().filter(|(_, p)| p.is_secret()) {
            if let Some(value) = stored.get(name.as_str()) {
                values.insert(value);
            }
            if let Some(default) = &schema.default_value {
                values.insert(default.canonical());
            }
        }
        let schemas = self
            .actions
            .values()
            .map(|a| &a.params)
            .chain(self.shells.values().map(|s| &s.params));
        for schema in schemas.flat_map(|params| params.values()) {
            if schema.is_secret()
                && let Some(default) = &schema.default_value
            {
                values.insert(default.canonical());
            }
        }
        values
    }
}

fn extract_description(options: &Map) -> Result<Option<String>, Box<rhai::EvalAltResult>> {
    options
        .get("description")
        .cloned()
        .map(|v| crate::defs::take::take_string("description", v))
        .transpose()
}

/// Whether `value` is a type Canopy accepts, of an application or a backup:
/// lowercase letters and digits in hyphen-separated segments, beginning with a
/// letter.
pub(crate) fn is_valid_canopy_type(value: &str) -> bool {
    value.split('-').all(|segment| {
        !segment.is_empty()
            && segment
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    }) && value.starts_with(|c: char| c.is_ascii_lowercase())
}

/// The Canopy type the runtime reports its own account of itself under, which
/// no app declares.
pub(crate) const RESERVED_CANOPY_TYPE: &str = "seedling";

/// Why `value` is not a Canopy type an app or resource may declare, or `None`
/// where it is one.
// spec: APP#canopy-type
pub(crate) fn canopy_type_refusal(value: &str) -> Option<String> {
    if value == RESERVED_CANOPY_TYPE {
        return Some(format!(
            "canopy_type {value:?} is reserved for the runtime's own account of itself"
        ));
    }
    (!is_valid_canopy_type(value)).then(|| {
        format!(
            "canopy_type {value:?} must be lowercase letters and digits in hyphen-separated \
             segments, beginning with a letter"
        )
    })
}

/// The Canopy type a script's argument names, or the throw for one the rules
/// refuse. Shared by every call that declares one.
// spec: APP#canopy-type
// spec: APP#resource-canopy-types
pub(crate) fn take_canopy_type(value: Dynamic) -> Result<String, Box<rhai::EvalAltResult>> {
    let canopy_type = crate::defs::take::take_string("canopy_type", value)?;
    match canopy_type_refusal(&canopy_type) {
        Some(why) => Err(why.into()),
        None => Ok(canopy_type),
    }
}

thread_local! {
    static GATE_SELECTIONS: RefCell<BTreeMap<(EvaluationId, GateName), Collection>> =
        const { RefCell::new(BTreeMap::new()) };
    /// The error value each evaluation's last awaiting read threw, held on
    /// the evaluating thread since the value is not `Send`.
    // spec: PARAM#awaiting-a-parameter
    static AWAITING_THROWS: RefCell<BTreeMap<EvaluationId, rhai::ImmutableString>> =
        const { RefCell::new(BTreeMap::new()) };
}

/// One evaluation of a script, never shared with another, so that what an
/// evaluation leaves on its thread cannot be taken up by a later one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct EvaluationId(u64);

impl EvaluationId {
    fn fresh() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// Releases the gate selections an evaluation holds when it is dropped,
/// whether the evaluation completed, failed, or unwound.
#[must_use = "the selections are released when the guard is dropped"]
pub(crate) struct EvaluationGuard {
    evaluation: EvaluationId,
    _thread: PhantomData<Rc<()>>,
}

impl Drop for EvaluationGuard {
    fn drop(&mut self) {
        drop(take_gate_selections(self.evaluation));
        AWAITING_THROWS.with(|t| t.borrow_mut().remove(&self.evaluation));
    }
}

fn take_gate_selections(evaluation: EvaluationId) -> BTreeMap<GateName, Collection> {
    GATE_SELECTIONS.with(|s| {
        let mut held = s.borrow_mut();
        let mine: Vec<_> = held
            .keys()
            .filter(|(e, _)| *e == evaluation)
            .cloned()
            .collect();
        mine.into_iter()
            .filter_map(|key| held.remove(&key).map(|c| (key.1, c)))
            .collect()
    })
}

/// The error a script raised, looking through the calls and modules it was
/// raised inside.
pub(crate) fn innermost_error(e: &EvalAltResult) -> &EvalAltResult {
    match e {
        EvalAltResult::ErrorInFunctionCall(_, _, inner, _)
        | EvalAltResult::ErrorInModule(_, inner, _) => innermost_error(inner),
        _ => e,
    }
}

// ---------------------------------------------------------------------------
// App — the BSL-facing handle; !Send (Rc inside), stays on the BSL thread
// ---------------------------------------------------------------------------

// spec: APP#the-app-variable
#[derive(Clone)]
pub struct App {
    pub def: Arc<arc_swap::ArcSwap<AppDef>>,
    /// Operator-provided parameter values, pre-populated from the database before
    /// script evaluation. Not BSL-driven — the script cannot modify this directly.
    pub stored: Holder<BTreeMap<String, String>>,
    /// The definition bundle this app was evaluated from, read by
    /// `app.file` and `app.dir`.
    // spec: BND#bundle-files
    pub bundle: Arc<Bundle>,
    /// The seed this app was evaluated against, which evaluating its script
    /// again derives from too, so that a closure captures the values the
    /// app's resources were declared with.
    // spec: RND#seeds
    pub(crate) seed: Option<crate::runtime::seeds::AppSeed>,
    /// What the evaluation held of the app's allocations, which evaluating its
    /// script again is given too, and which the commit adopting it records the
    /// proposals of.
    // spec: PGDA#allocation
    // spec: SVC#assigned-ports
    pub(crate) allocations: Option<crate::runtime::allocations::Held>,
    /// The evaluation this app is declared by, which holds the selections
    /// its script gives its gates.
    evaluation: EvaluationId,
    /// What the script has read of its parameters.
    pub(crate) reads: super::Holder<ParamReads>,
}

/// What an evaluation's script has read of its parameters.
#[derive(Debug, Default)]
pub(crate) struct ParamReads {
    /// The parameters whose value the script has asked for.
    pub(crate) read: BTreeSet<ParamName>,
    /// The required parameter whose read last threw for want of a value.
    // spec: PARAM#awaiting-a-parameter
    pub(crate) awaiting: Option<ParamName>,
}

impl App {
    /// The port of each service the evaluation assigned one to, those it
    /// proposes included.
    // spec: SVC#assigned-ports
    pub(crate) fn assigned_ports(&self) -> std::collections::BTreeMap<String, u16> {
        self.allocations
            .as_ref()
            .map(|held| held.ports.all())
            .unwrap_or_default()
    }

    pub fn with_bundle(bundle: Arc<Bundle>) -> Self {
        Self {
            def: Arc::new(arc_swap::ArcSwap::new(Arc::new(AppDef::default()))),
            stored: Arc::new(parking_lot::Mutex::new(BTreeMap::new())),
            bundle,
            seed: None,
            allocations: None,
            evaluation: EvaluationId::fresh(),
            reads: Arc::default(),
        }
    }

    /// The required parameter the evaluation awaits, where the error that
    /// ended it is the very value a read of that parameter threw.
    // spec: PARAM#awaiting-a-parameter
    pub(crate) fn awaited_by(&self, ended_by: &EvalAltResult) -> Option<ParamName> {
        let param = self.reads.lock().awaiting.clone()?;
        let EvalAltResult::ErrorRuntime(value, _) = innermost_error(ended_by) else {
            return None;
        };
        let value = value.clone().into_immutable_string().ok()?;
        // The value is told apart by identity, so a script throwing an equal
        // message of its own does not pass for the read's.
        AWAITING_THROWS
            .with(|t| {
                t.borrow()
                    .get(&self.evaluation)
                    .is_some_and(|v| v.ptr_eq(&value))
            })
            .then_some(param)
    }

    /// Record that a read of the required parameter `param` threw `thrown`
    /// for want of a value.
    // spec: PARAM#awaiting-a-parameter
    pub(crate) fn hold_awaiting_throw(&self, param: ParamName, thrown: rhai::ImmutableString) {
        self.reads.lock().awaiting = Some(param);
        AWAITING_THROWS.with(|t| t.borrow_mut().insert(self.evaluation, thrown));
    }

    /// Hold the selection the script gave gate `name`, to be resolved once its
    /// evaluation completes, replacing any it gave before.
    ///
    /// A selection is not `Send`, so it stays on the evaluating thread rather
    /// than in the definition, until it is taken or the evaluation's
    /// [`EvaluationGuard`] is dropped.
    // spec: GATE#exclusive-selection
    pub(crate) fn hold_gate_selection(&self, name: GateName, selection: Collection) {
        let key = (self.evaluation, name);
        GATE_SELECTIONS.with(|s| s.borrow_mut().insert(key, selection));
    }

    /// Take the selections the script gave this app's gates, leaving none.
    pub(crate) fn take_gate_selections(&self) -> BTreeMap<GateName, Collection> {
        take_gate_selections(self.evaluation)
    }

    // spec: SEC#matching
    /// The app's own sensitive values: the stored values of the parameters
    /// its definition marks secret, and the values its evaluation derived.
    pub fn sensitive(&self) -> crate::runtime::redact::SensitiveValues {
        self.def.load().sensitive(&self.stored.lock())
    }

    /// Guard the evaluation this app is declared by, releasing the
    /// selections it holds when the guard is dropped.
    pub(crate) fn guard_evaluation(&self) -> EvaluationGuard {
        EvaluationGuard {
            evaluation: self.evaluation,
            _thread: PhantomData,
        }
    }
}

impl Default for App {
    fn default() -> Self {
        Self::with_bundle(Arc::new(Bundle::empty()))
    }
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App")
            .field("def", &self.def)
            .field("stored", &self.stored)
            .field("bundle", &self.bundle.hash())
            .finish_non_exhaustive()
    }
}

// spec: APP#the-app-variable
impl CustomType for App {
    fn build(mut builder: TypeBuilder<Self>) {
        builder.with_name("App");

        // spec: APP#app-description
        builder.with_fn(
            "description",
            |this: &mut App, desc: &str| -> Result<App, Box<rhai::EvalAltResult>> {
                ensure_not_validating()?;
                ensure_not_in_action_closure("description")?;
                let desc_owned = desc.to_owned();
                this.def.rcu(|d| {
                    let mut d = (**d).clone();
                    d.description = Some(desc_owned.clone());
                    d
                });
                Ok(this.clone())
            },
        );

        // spec: APP#canopy-type
        builder.with_fn(
            "canopy_type",
            |this: &mut App, canopy_type: Dynamic| -> Result<App, Box<rhai::EvalAltResult>> {
                ensure_not_validating()?;
                if crate::runtime::barrier::runtime::is_in_action_closure() {
                    return Err("canopy_type cannot be called from within an action closure".into());
                }
                let canopy_type = take_canopy_type(canopy_type)?;
                this.def.rcu(|d| {
                    let mut d = (**d).clone();
                    d.canopy_type = Some(canopy_type.clone());
                    d
                });
                Ok(this.clone())
            },
        );

        param::on_app(&mut builder);
        file::on_app(&mut builder);
        service::on_app(&mut builder);
        deployment::on_app(&mut builder);
        job::on_app(&mut builder);
        volume::on_app(&mut builder);
        postgres::on_app(&mut builder);
        backup::on_app(&mut builder);
        collection::on_app(&mut builder);
        action::on_app(&mut builder);
        shell::on_app(&mut builder);
        gate::on_app(&mut builder);
    }
}
