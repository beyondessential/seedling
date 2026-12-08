//! The checks pods report to the metadata endpoint, for the runtime to send to
//! Canopy under the apps' names.
//!
//! A pod reports its complete set of checks with `PUT /checks`. The runtime
//! keeps the latest report of each pod, and the checks of a report that has
//! expired are sent as `broken` rather than dropped, since a reporter that has
//! stopped is not evidence that what it checked recovered.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    error::Error as _,
    sync::Arc,
};

use axum::{
    Extension, Json,
    body::Body,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use bestool_canopy::schema::{CheckResult, HealthCheck, HealthCheckInstance};
use jiff::{Timestamp, ToSpan as _};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{
    callers::{AppCaller, Caller, PodKey, held_dynamic_pods, pod_declarations},
    problem::Problem,
};
use crate::{
    defs::resource::{ResourceId, ResourceKind},
    oi::shells::ShellRegistry,
    runtime::{
        apps::{AppEntry, AppRegistry},
        canopy::store as canopy_store,
        db::{Db, DbHandle},
        desired::{
            DynamicCreator, DynamicResourceRecord, list_dynamic_resources,
            list_dynamic_resources_for_app,
        },
    },
};

pub mod store;

/// The path a pod reports its checks at.
pub const CHECKS_PATH: &str = "/checks";

/// The most of a report's body the runtime accepts.
const MAX_BODY: usize = 1 << 20;

/// The most distinct sources the reports of one app may name together.
pub const MAX_SOURCES: usize = 16;

/// The most seconds a report may hold its checks for.
const MAX_VALID_FOR: u64 = 86_400;

const MAX_INSTANCES: usize = 1000;
const MAX_INSTANCE_KEY: usize = 256;
/// The most characters a reported check's source or bare name may have.
const MAX_NAME: usize = 256;

/// The sources no app speaks for: the runtime's own account of itself, and
/// the two Canopy keeps to itself.
const RESERVED_SOURCES: [&str; 3] = ["seedling", "canopy", "manual"];

/// One check a pod reported.
// spec: META#reported-checks
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportedCheck {
    /// The Canopy check source it is reported under.
    pub source: String,
    /// The check's qualified name, `<type>:<name>`.
    pub check: String,
    /// The check's result, for a check with a single result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<CheckResult>,
    /// The check's instances, for a check graded across instances.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instances: Option<BTreeMap<String, ReportedInstance>>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub detail: Map<String, Value>,
}

/// One instance of a reported check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportedInstance {
    pub result: CheckResult,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub detail: Map<String, Value>,
}

impl ReportedCheck {
    /// The Canopy application type the check is about.
    pub fn application_type(&self) -> &str {
        self.check
            .split_once(':')
            .map_or(self.check.as_str(), |(application, _)| application)
    }

    /// The check's bare name.
    pub fn bare_name(&self) -> &str {
        self.check
            .split_once(':')
            .map_or(self.check.as_str(), |(_, name)| name)
    }

    /// The check as it is sent to Canopy in its application, under its bare
    /// name. Where its report `expired`, it is `broken`, with its own detail
    /// and no instances, and a `reason` saying when the report was accepted.
    // spec: CNR#reported-checks
    pub fn to_health_check(&self, accepted_at: Timestamp, expired: bool) -> HealthCheck {
        if expired {
            let mut detail = self.detail.clone();
            detail.insert(
                "reason".to_owned(),
                Value::String(format!(
                    "the pod's report, accepted at {accepted_at}, has expired and has not been renewed"
                )),
            );
            return HealthCheck::builder()
                .check(self.bare_name().to_owned())
                .result(CheckResult::Broken)
                .detail(detail)
                .build();
        }
        let builder = HealthCheck::builder()
            .check(self.bare_name().to_owned())
            .detail(self.detail.clone());
        match &self.instances {
            Some(instances) => builder
                .instances(
                    instances
                        .iter()
                        .map(|(key, instance)| {
                            (
                                key.clone(),
                                HealthCheckInstance::builder()
                                    .result(instance.result)
                                    .detail(instance.detail.clone())
                                    .build(),
                            )
                        })
                        .collect(),
                )
                .build(),
            None => builder.maybe_result(self.result).build(),
        }
    }
}

/// A report as a pod made it.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub valid_for: u32,
    pub checks: Vec<ReportedCheck>,
}

/// The check a report names that the runtime set aside, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SetAside {
    pub source: String,
    pub check: String,
    pub reason: String,
}

fn invalid(what: impl std::fmt::Display) -> String {
    what.to_string()
}

fn object<'a>(value: &'a Value, what: &str) -> Result<&'a Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| invalid(format!("{what} must be a JSON object")))
}

fn only_members(map: &Map<String, Value>, allowed: &[&str], what: &str) -> Result<(), String> {
    match map.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => Err(invalid(format!(
            "{what} has the member {key:?}, which a report does not carry there"
        ))),
        None => Ok(()),
    }
}

fn result_of(value: &Value, what: &str, allow_broken: bool) -> Result<CheckResult, String> {
    let named = value
        .as_str()
        .ok_or_else(|| invalid(format!("{what} must be a string")))?;
    match named {
        "passed" => Ok(CheckResult::Passed),
        "warning" => Ok(CheckResult::Warning),
        "failed" => Ok(CheckResult::Failed),
        "skipped" => Ok(CheckResult::Skipped),
        "broken" if allow_broken => Ok(CheckResult::Broken),
        other => Err(invalid(format!(
            "{what} is {other:?}, which is not one of {}",
            if allow_broken {
                "passed, warning, failed, skipped or broken"
            } else {
                "passed, warning, failed or skipped"
            }
        ))),
    }
}

fn detail_of(map: &Map<String, Value>, what: &str) -> Result<Map<String, Value>, String> {
    match map.get("detail") {
        None => Ok(Map::new()),
        Some(value) => Ok(object(value, &format!("{what}'s detail"))?.clone()),
    }
}

/// The check at `index` in a report's `checks`, or the reason it is not a
/// reported check.
// spec: META#reported-checks
fn parse_check(index: usize, value: &Value) -> Result<ReportedCheck, String> {
    let at = format!("checks[{index}]");
    let map = object(value, &at)?;
    let named = map
        .get("check")
        .and_then(Value::as_str)
        .filter(|name| name.chars().count() <= MAX_NAME)
        .map(|name| format!("{at} ({name:?})"))
        .unwrap_or_else(|| at.clone());
    only_members(
        map,
        &["source", "check", "result", "instances", "detail"],
        &named,
    )?;

    let source = match map.get("source").and_then(Value::as_str) {
        Some(source) if !source.is_empty() => source.to_owned(),
        _ => {
            return Err(invalid(format!(
                "{named} must carry a source that is a non-empty string"
            )));
        }
    };
    if source.chars().count() > MAX_NAME {
        return Err(invalid(format!(
            "{named}: the source must be at most {MAX_NAME} characters long"
        )));
    }
    if source.chars().any(char::is_control) {
        return Err(invalid(format!(
            "{named}: the source must not contain a control character"
        )));
    }
    let check = map
        .get("check")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid(format!("{named} must carry a check name that is a string")))?;
    let bare = match check.split_once(':') {
        Some((application, name))
            if crate::defs::app::is_valid_canopy_type(application) && !name.is_empty() =>
        {
            name
        }
        _ => {
            return Err(invalid(format!(
                "{named}: the check name must be <type>:<name>, with a Canopy application type \
                 and a name that is not empty"
            )));
        }
    };
    if bare.chars().count() > MAX_NAME {
        return Err(invalid(format!(
            "{named}: the check's bare name must be at most {MAX_NAME} characters long"
        )));
    }
    if check.chars().any(char::is_control) {
        return Err(invalid(format!(
            "{named}: the check name must not contain a control character"
        )));
    }

    let detail = detail_of(map, &named)?;
    match (map.get("result"), map.get("instances")) {
        (Some(_), Some(_)) => Err(invalid(format!(
            "{named} carries both a result and instances; it carries one of them"
        ))),
        (None, None) => Err(invalid(format!(
            "{named} carries neither a result nor instances; it carries one of them"
        ))),
        (Some(result), None) => {
            let result = result_of(result, &format!("{named}'s result"), true)?;
            if result == CheckResult::Broken && !detail.get("reason").is_some_and(Value::is_string)
            {
                return Err(invalid(format!(
                    "{named} is broken, so it must carry a reason in its detail saying why"
                )));
            }
            Ok(ReportedCheck {
                source,
                check: check.to_owned(),
                result: Some(result),
                instances: None,
                detail,
            })
        }
        (None, Some(instances)) => {
            let instances = object(instances, &format!("{named}'s instances"))?;
            if instances.len() > MAX_INSTANCES {
                return Err(invalid(format!(
                    "{named} carries {} instances, more than the {MAX_INSTANCES} a check may",
                    instances.len()
                )));
            }
            let mut held = BTreeMap::new();
            for (key, instance) in instances {
                let length = key.chars().count();
                if !(1..=MAX_INSTANCE_KEY).contains(&length) {
                    return Err(invalid(format!(
                        "{named} has an instance key of {length} characters, and a key must be \
                         from 1 to {MAX_INSTANCE_KEY}"
                    )));
                }
                let at = format!("{named}'s instance {key:?}");
                let instance = object(instance, &at)?;
                only_members(instance, &["result", "detail"], &at)?;
                let result = result_of(
                    instance
                        .get("result")
                        .ok_or_else(|| invalid(format!("{at} must carry a result")))?,
                    &format!("{at}'s result"),
                    false,
                )?;
                held.insert(
                    key.clone(),
                    ReportedInstance {
                        result,
                        detail: detail_of(instance, &at)?,
                    },
                );
            }
            Ok(ReportedCheck {
                source,
                check: check.to_owned(),
                result: None,
                instances: Some(held),
                detail,
            })
        }
    }
}

/// The report in `body`, or what is wrong with it.
///
/// Nothing is corrected, defaulted or dropped: a report that is not as
/// [check reports](META#check-reports) describes is refused whole.
// spec: META#check-reports
// spec: META#check-report-refusals
pub fn parse_report(body: &[u8]) -> Result<Report, String> {
    let value: Value =
        serde_json::from_slice(body).map_err(|e| invalid(format!("the body is not JSON: {e}")))?;
    let report = object(&value, "the report")?;
    only_members(report, &["valid_for", "checks"], "the report")?;

    let valid_for = report
        .get("valid_for")
        .ok_or_else(|| invalid("the report must carry valid_for"))?
        .as_u64()
        .filter(|seconds| (1..=MAX_VALID_FOR).contains(seconds))
        .ok_or_else(|| {
            invalid(format!(
                "valid_for must be an integer number of seconds from 1 to {MAX_VALID_FOR}"
            ))
        })?;
    let checks = report
        .get("checks")
        .ok_or_else(|| invalid("the report must carry checks"))?
        .as_array()
        .ok_or_else(|| invalid("checks must be an array"))?;

    let mut named = HashSet::new();
    let mut parsed = Vec::with_capacity(checks.len());
    for (index, check) in checks.iter().enumerate() {
        let check = parse_check(index, check)?;
        if !named.insert((check.source.clone(), check.check.clone())) {
            return Err(invalid(format!(
                "the report names the check {:?} of source {:?} more than once",
                check.check, check.source
            )));
        }
        parsed.push(check);
    }
    Ok(Report {
        valid_for: u32::try_from(valid_for).expect("bounded by MAX_VALID_FOR"),
        checks: parsed,
    })
}

/// The checks of `report` the runtime keeps, and those it sets aside: the
/// checks of a source no app speaks for, and those about an application the
/// app does not declare.
// spec: META#checks-set-aside
pub fn set_aside(
    report: Vec<ReportedCheck>,
    applications: &BTreeSet<&str>,
) -> (Vec<ReportedCheck>, Vec<SetAside>) {
    let mut kept = Vec::new();
    let mut aside = Vec::new();
    for check in report {
        let reason = if RESERVED_SOURCES
            .iter()
            .any(|reserved| check.source.eq_ignore_ascii_case(reserved))
        {
            Some(format!(
                "the source {:?} is reserved, and no app reports under it",
                check.source
            ))
        } else if !applications.contains(check.application_type()) {
            Some(format!(
                "the app declares no Canopy application of type {:?}",
                check.application_type()
            ))
        } else {
            None
        };
        match reason {
            Some(reason) => aside.push(SetAside {
                source: check.source,
                check: check.check,
                reason,
            }),
            None => kept.push(check),
        }
    }
    (kept, aside)
}

/// What `PUT /checks` needs besides the caller.
#[derive(Clone)]
pub struct CheckReports {
    db: DbHandle,
    registry: Arc<RwLock<AppRegistry>>,
    shells: Arc<ShellRegistry>,
    clock: Arc<dyn Fn() -> Timestamp + Send + Sync>,
}

impl CheckReports {
    pub fn new(
        db: DbHandle,
        registry: Arc<RwLock<AppRegistry>>,
        shells: Arc<ShellRegistry>,
    ) -> Self {
        Self::with_clock(db, registry, shells, Arc::new(Timestamp::now))
    }

    pub fn with_clock(
        db: DbHandle,
        registry: Arc<RwLock<AppRegistry>>,
        shells: Arc<ShellRegistry>,
        clock: Arc<dyn Fn() -> Timestamp + Send + Sync>,
    ) -> Self {
        Self {
            db,
            registry,
            shells,
            clock,
        }
    }
}

/// Why a report was refused.
enum Refusal {
    Unreadable(String),
    NotDeclared,
    TooLarge,
    Invalid(String),
    Held(String),
    Unrecorded(String),
}

impl Refusal {
    fn into_problem(self) -> Problem {
        match self {
            Self::Unreadable(why) => {
                tracing::warn!("cannot read what a check report is checked against: {why}");
                Problem::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "/errors/check-reports-unreadable",
                    "Check reports unreadable",
                    "The runtime cannot read what it checks a report against. Try again shortly.",
                )
            }
            Self::NotDeclared => Problem::new(
                StatusCode::FORBIDDEN,
                "/errors/check-reports-not-declared",
                "Check reports not declared",
                "The calling pod does not declare check reports. Declare them on the pod in the \
                 app's definition with pod.reports_checks().",
            ),
            Self::TooLarge => Problem::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "/errors/check-report-too-large",
                "Check report too large",
                format!(
                    "The report is larger than the {MAX_BODY} bytes the runtime accepts. Report \
                     fewer checks or instances."
                ),
            ),
            Self::Invalid(detail) => Problem::new(
                StatusCode::BAD_REQUEST,
                "/errors/check-report-invalid",
                "Check report invalid",
                detail,
            ),
            Self::Held(detail) => Problem::new(
                StatusCode::CONFLICT,
                "/errors/check-held-elsewhere",
                "Check held elsewhere",
                detail,
            ),
            Self::Unrecorded(why) => {
                tracing::error!("cannot record a check report: {why}");
                Problem::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "/errors/check-report-unrecorded",
                    "Check report unrecorded",
                    "The runtime could not record the report, and holds the pod's earlier one. \
                     Try again shortly.",
                )
            }
        }
    }
}

/// `PUT /checks`.
// spec: META#check-reports
// spec: META#check-report-refusals
pub(super) async fn put_checks(
    State(reports): State<CheckReports>,
    Extension(caller): Extension<Caller>,
    body: Body,
) -> Response {
    match accept(&reports, caller, body).await {
        Ok(aside) => Json(serde_json::json!({ "set_aside": aside })).into_response(),
        Err(refusal) => refusal.into_problem().into_response(),
    }
}

/// Why a report's body could not be taken.
enum Unread {
    TooLarge,
    Failed(String),
}

async fn read_body(body: Body) -> Result<Vec<u8>, Unread> {
    match axum::body::to_bytes(body, MAX_BODY).await {
        Ok(bytes) => Ok(bytes.to_vec()),
        Err(e) => {
            let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(&e);
            while let Some(c) = cause {
                if c.is::<http_body_util::LengthLimitError>() {
                    return Err(Unread::TooLarge);
                }
                cause = c.source();
            }
            Err(Unread::Failed(e.to_string()))
        }
    }
}

async fn accept(
    reports: &CheckReports,
    caller: Caller,
    body: Body,
) -> Result<Vec<SetAside>, Refusal> {
    let Some(AppCaller {
        name: app,
        reports_checks,
        pod,
        ..
    }) = caller.app
    else {
        return Err(Refusal::NotDeclared);
    };
    let body = read_body(body).await;
    let declaring = reports
        .registry
        .read()
        .get(app.as_str())
        .map(|entry| Declaring::held(entry, &reports.shells))
        .unwrap_or_default();
    let now = (reports.clock)();

    reports
        .db
        .call(move |db| decide(db, &app, reports_checks, pod, body, declaring, now))
}

/// What an anonymous job declares of check reports, as far as it can be told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Anonymous {
    /// The job is live, and declares check reports or not.
    Live { reports_checks: bool },
    /// The job may be live, but what it declares is not held, as before an
    /// interrupted operation is replayed or while a stand-in tears it down.
    Undetermined,
}

/// What the runtime holds in memory of which pods of one app declare check
/// reports, read before the database is. It tells nothing until it is
/// completed with the app's recorded dynamic resources, since a job recorded
/// but not held may still be live.
#[derive(Debug, Default)]
pub(crate) struct HeldDeclarations {
    named: HashSet<ResourceId>,
    anonymous: HashMap<(ResourceKind, String), Anonymous>,
}

impl HeldDeclarations {
    /// Complete what is held with the dynamic resources recorded for `app`.
    pub(crate) fn read(
        mut self,
        db: &Db,
        app: &seedling_protocol::names::AppName,
    ) -> rusqlite::Result<Declaring> {
        for record in list_dynamic_resources_for_app(db, app)? {
            self.record(&record);
        }
        Ok(self.complete())
    }

    /// Take account of a recorded dynamic resource. One whose job is not
    /// held in memory may still be live, so what it declares is undetermined.
    fn record(&mut self, record: &DynamicResourceRecord) {
        let kind = match record.kind.as_str() {
            "Deployment" => ResourceKind::Deployment,
            "Job" => ResourceKind::Job,
            _ => return,
        };
        // A shell session's job reports under the session's id.
        let name = match record.creator {
            DynamicCreator::ShellSession => record.operation_id.clone(),
            DynamicCreator::Operation | DynamicCreator::GateCheck => record.display_name.clone(),
        };
        self.anonymous
            .entry((kind, name))
            .or_insert(Anonymous::Undetermined);
    }

    fn complete(self) -> Declaring {
        Declaring {
            named: self.named,
            anonymous: self.anonymous,
        }
    }
}

/// What the runtime holds in memory of which pods of every registered app
/// declare check reports, by app, read before the database is.
#[derive(Debug)]
pub(crate) struct HeldDeclarationsByApp(HashMap<String, HeldDeclarations>);

impl HeldDeclarationsByApp {
    /// Complete what is held with every recorded dynamic resource.
    pub(crate) fn read(mut self, db: &Db) -> rusqlite::Result<HashMap<String, Declaring>> {
        for record in list_dynamic_resources(db)? {
            self.0
                .entry(record.app.to_string())
                .or_default()
                .record(&record);
        }
        Ok(self
            .0
            .into_iter()
            .map(|(app, held)| (app, held.complete()))
            .collect())
    }
}

/// Which pods of one app declare check reports: those its current definition
/// declares them on, and the anonymous jobs live now that declared them.
// spec: META#governing-declaration
#[derive(Debug)]
pub(crate) struct Declaring {
    named: HashSet<ResourceId>,
    anonymous: HashMap<(ResourceKind, String), Anonymous>,
}

impl Declaring {
    /// What the runtime holds in memory of what the pods of `entry` declare:
    /// its current definition, the anonymous jobs its operations, shell
    /// sessions and gate checks hold, and its shell sessions' jobs.
    pub(crate) fn held(entry: &AppEntry, shells: &ShellRegistry) -> HeldDeclarations {
        let named = entry
            .app
            .def
            .load()
            .resources
            .iter()
            .filter(|(_, resource)| {
                pod_declarations(resource).is_some_and(|declared| declared.reports_checks)
            })
            .map(|(id, _)| id.clone())
            .collect();
        let mut anonymous = HashMap::new();
        held_dynamic_pods(entry, |instance, declarations| {
            let held = declarations.map_or(Anonymous::Undetermined, |declared| Anonymous::Live {
                reports_checks: declared.reports_checks,
            });
            anonymous.insert((instance.kind, instance.display_name.clone()), held);
        });
        for (session, declarations) in shells.job_declarations(entry.name.as_str()) {
            let reports_checks = declarations.is_some_and(|declared| declared.reports_checks);
            anonymous.insert(
                (ResourceKind::Job, session),
                Anonymous::Live { reports_checks },
            );
        }
        HeldDeclarations { named, anonymous }
    }

    /// What every registered app's pods declare, as [`Declaring::held`] reads
    /// it, by app.
    pub(crate) fn held_by_app(
        registry: &RwLock<AppRegistry>,
        shells: &ShellRegistry,
    ) -> HeldDeclarationsByApp {
        HeldDeclarationsByApp(
            registry
                .read()
                .iter()
                .map(|entry| (entry.name.to_string(), Self::held(entry, shells)))
                .collect(),
        )
    }

    /// The pods the app's current definition declares check reports on.
    pub(crate) fn named(&self) -> impl Iterator<Item = &ResourceId> {
        self.named.iter()
    }

    /// Whether `pod` declares check reports. An anonymous job declares them
    /// while it is live and the evaluation that created it declared them, and
    /// is taken to while what it declares cannot be told, so that a job that
    /// may still be reporting does not lose its report.
    // spec: META#governing-declaration
    pub(crate) fn declares(&self, pod: &PodKey) -> bool {
        if !pod.anonymous {
            return self.named.contains(&ResourceId {
                kind: pod.kind,
                name: Arc::new(pod.name.clone()),
            });
        }
        match self.anonymous.get(&(pod.kind, pod.name.clone())) {
            Some(Anonymous::Live { reports_checks }) => *reports_checks,
            Some(Anonymous::Undetermined) => true,
            None => false,
        }
    }
}

/// Check a report against what it is checked against, in order, and record it.
// spec: META#check-report-refusals
fn decide(
    db: &Db,
    app: &seedling_protocol::names::AppName,
    reports_checks: bool,
    pod: PodKey,
    body: Result<Vec<u8>, Unread>,
    declaring: HeldDeclarations,
    now: Timestamp,
) -> Result<Vec<SetAside>, Refusal> {
    let applications = canopy_store::applications_of(db, app.as_str())
        .map_err(|e| Refusal::Unreadable(e.to_string()))?;
    let held = store::list_reports(db, Some(app.as_str()))
        .map_err(|e| Refusal::Unreadable(e.to_string()))?;
    let declaring = declaring
        .read(db, app)
        .map_err(|e| Refusal::Unreadable(e.to_string()))?;

    if !reports_checks {
        return Err(Refusal::NotDeclared);
    }
    let body = body.map_err(|unread| match unread {
        Unread::TooLarge => Refusal::TooLarge,
        Unread::Failed(e) => Refusal::Invalid(format!("the body could not be read: {e}")),
    })?;
    let report = parse_report(&body).map_err(Refusal::Invalid)?;

    let types: BTreeSet<&str> = applications
        .as_ref()
        .map(|a| a.types().collect())
        .unwrap_or_default();
    let (kept, aside) = set_aside(report.checks, &types);

    let others: Vec<_> = held.iter().filter(|r| r.pod != pod).collect();
    let mut sources: BTreeSet<&str> = others
        .iter()
        .flat_map(|r| r.checks.iter().map(|c| c.source.as_str()))
        .collect();
    sources.extend(kept.iter().map(|c| c.source.as_str()));
    if sources.len() > MAX_SOURCES {
        return Err(Refusal::Invalid(format!(
            "the report would bring the sources the app's reports name to {}, and the runtime \
             accepts at most {MAX_SOURCES}",
            sources.len()
        )));
    }

    let holders: HashMap<(&str, &str), &PodKey> = others
        .iter()
        .filter(|other| !other.expired(now) && declaring.declares(&other.pod))
        .flat_map(|other| {
            other
                .checks
                .iter()
                .map(|theirs| ((theirs.source.as_str(), theirs.check.as_str()), &other.pod))
        })
        .collect();
    if let Some((check, holder)) = kept.iter().find_map(|mine| {
        holders
            .get(&(mine.source.as_str(), mine.check.as_str()))
            .map(|holder| (mine, holder))
    }) {
        return Err(Refusal::Held(format!(
            "the check {:?} of source {:?} is held by {} {:?}; only one pod of an app may \
             report a check",
            check.check,
            check.source,
            holder.kind.type_name(),
            holder.name,
        )));
    }

    let record = store::StoredReport {
        pod,
        accepted_at: now,
        valid_for: report.valid_for,
        checks: kept,
    };
    store::record(db, app.as_str(), &record).map_err(|e| Refusal::Unrecorded(e.to_string()))?;
    Ok(aside)
}

/// Discard the reports that have expired of pods that do not declare check
/// reports, as of `now`, given what the runtime holds in memory of what each
/// app's pods declare, read before `db` was, and give the reports kept.
// spec: META#report-lifetime
pub(crate) fn discard_expired_undeclared(
    db: &Db,
    declaring: HeldDeclarationsByApp,
    now: Timestamp,
) -> rusqlite::Result<Vec<(String, store::StoredReport)>> {
    let reports = store::list_all(db, None)?;
    if !reports.iter().any(|(_, report)| report.expired(now)) {
        return Ok(reports);
    }
    let declaring = declaring.read(db)?;
    let mut kept = Vec::with_capacity(reports.len());
    for (app, report) in reports {
        if report.expired(now)
            && !declaring
                .get(&app)
                .is_some_and(|declaring| declaring.declares(&report.pod))
        {
            store::delete_report(db, &app, &report.pod)?;
        } else {
            kept.push((app, report));
        }
    }
    Ok(kept)
}

impl store::StoredReport {
    /// When the report expires.
    pub fn expires_at(&self) -> Timestamp {
        self.accepted_at
            .checked_add(i64::from(self.valid_for).seconds())
            .unwrap_or(Timestamp::MAX)
    }

    /// Whether `valid_for` seconds have passed since the report was accepted.
    // spec: META#report-lifetime
    pub fn expired(&self, now: Timestamp) -> bool {
        now >= self.expires_at()
    }
}

#[cfg(test)]
mod tests;
