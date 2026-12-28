//! Reporting Seedling's own health, and the host's, to Canopy.
//!
//! Seedling reports itself as a source of its own, distinct from any other
//! agent on the host, so its checks and the issues Canopy derives from them are
//! scoped to it alone and neither source can close the other's issues. It
//! reports the host under bestool's daemon's source, so a Seedling host's
//! checks are graded as a host running that daemon is.
//!
//! Reports go out over the runtime's own [link](link) to Canopy, under the
//! registration it holds, and only while it holds one.

use std::{borrow::Cow, collections::HashMap, sync::Arc, time::Duration};

use bestool_canopy::{
    CanopyClient, CanopyTransport,
    schema::{CheckResult, HealthCheck, StatusPayload, StatusResponse, TargetReport},
};
use futures_util::StreamExt as _;
use jiff::Timestamp;
use seedling_protocol::{
    canopy::{LastReports, ReportOutcome},
    names::AppName,
};
use serde_json::{Map, Value, json};

use crate::{
    oi::state::OiState,
    runtime::{
        apps::{AppStatus, status},
        faults::{self, FaultKey, FaultMeta},
        host,
        metadata::check_reports::{Declaring, discard_expired_undeclared},
    },
    system::{host_report::Check, types::ContainerStatus},
};

mod applications;
pub(crate) mod budget;
pub mod certificates;
pub mod dns;
pub mod enrolment;
pub mod link;
pub mod not_enrolled;
pub(crate) mod problem;
pub mod registration;
pub(crate) mod reported;
pub mod store;
pub mod unreachable;

// spec: CNR#report-schedule
/// How often a report is sent.
///
/// Matches the cadence Canopy already receives from the other agent on a host,
/// so nothing about its staleness detection has to accommodate a new rate.
pub const REPORT_INTERVAL: Duration = Duration::from_secs(60);

// spec: HOST#host-checks
/// How long one run of a host check may take before it is graded `broken` for
/// the tick.
pub const HOST_CHECK_LIMIT: Duration = Duration::from_secs(20);

// spec: HOST#host-facts
/// How long determining one host fact may take before it is left out of the
/// tick.
pub const HOST_FACT_LIMIT: Duration = Duration::from_secs(10);

// spec: HOST#host-facts
/// How long looking up a public address may take before it is left to the
/// address last found. The lookup tries three services in turn, each bounded
/// at five seconds.
pub const PUBLIC_ADDRESS_LIMIT: Duration = Duration::from_secs(16);

/// The source name Seedling reports under.
// spec: CNR#seedling-report
const SOURCE: &str = "seedling";

/// The source name the host is reported under, bestool's daemon's.
// spec: CNR#host-report
const HOST_SOURCE: &str = "alertd";

/// One of the reports sent on each report tick.
// spec: CNR#report-schedule
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportKind {
    // spec: CNR#seedling-report
    Seedling,
    // spec: CNR#host-report
    Host,
    /// The report of a source other than `alertd` under which reported checks
    /// are sent.
    // spec: CNR#source-reports
    Source(String),
}

impl ReportKind {
    /// The reports sent on every tick, whatever the apps report.
    pub const ALL: [Self; 2] = [Self::Seedling, Self::Host];

    /// The subject a failure of this kind of report is filed under.
    // spec: FLT#reporting-faults
    pub fn subject(&self) -> Cow<'static, str> {
        match self {
            Self::Seedling => Cow::Borrowed("seedling"),
            Self::Host => Cow::Borrowed("host"),
            Self::Source(source) => Cow::Owned(format!("source/{source}")),
        }
    }

    /// The key of the fault a failure of this kind of report files.
    // spec: FLT#reporting-faults
    pub(crate) fn fault_key(self) -> FaultKey {
        FaultKey::new(&seedling_app(), REPORT_FAILED_FAULT, self.subject())
    }

    /// Hold `outcome` as the latest of this kind in `reports`.
    // spec: CNR#report-outcome
    pub fn record_in(&self, reports: &mut LastReports, outcome: ReportOutcome) {
        match self {
            Self::Seedling => reports.seedling = Some(outcome),
            Self::Host => reports.host = Some(outcome),
            Self::Source(source) => {
                reports.sources.insert(source.clone(), outcome);
            }
        }
    }
}

/// Fault kind filed when a report fails other than for want of contact.
// spec: FLT#reporting-faults
pub const REPORT_FAILED_FAULT: &str = "canopy_report_failed";

/// Fault kind held while the runtime cannot read the reported checks.
// spec: FLT#reporting-faults
pub const CHECK_REPORTS_UNREADABLE_FAULT: &str = "check_reports_unreadable";

/// The most of a reason from Canopy that is kept.
pub(crate) const REASON_LIMIT: usize = 500;

/// A reason as it is safe to put in a fault, a log line and the operator's view.
///
/// What Canopy says of an order, or what anything between the runtime and Canopy
/// says in its place, ends up interpolated into a log line and a fault description, so a
/// line feed or a terminal escape in it would forge log lines and garble the
/// operator's screen. Control characters become spaces rather than being dropped,
/// so nothing is silently joined into a different word, and the whole is bounded.
pub(crate) fn tidy(reason: impl AsRef<str>) -> String {
    let mut out: String = reason
        .as_ref()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(REASON_LIMIT)
        .collect();
    let trimmed = out.trim();
    if trimmed.len() != out.len() {
        out = trimmed.to_owned();
    }
    out
}

/// The app a host-wide fault is attributed to, as used elsewhere for
/// conditions that belong to the daemon rather than to a workload.
pub(crate) fn seedling_app() -> AppName {
    AppName::new_unchecked("seedling")
}

/// The faults that do not count towards `health/faults` and `activeFaults`.
///
/// Both are still active when the report that ends them is put together.
// spec: CNR#seedling-checks
const UNCOUNTED_FAULTS: [&str; 2] = [unreachable::FAULT_KIND, REPORT_FAILED_FAULT];

/// How one report of a tick went.
#[derive(Debug)]
enum Outcome {
    /// The host is not enrolled, or its registration cannot be read. Not a
    /// failure: there is nothing to report under.
    Skipped,
    /// Reported, with Canopy's answer.
    Reported(link::Session, Box<StatusResponse>),
    Failed {
        session: link::Session,
        error: String,
        /// Whether the failure was Canopy not being contacted at all, which
        /// the unreachable fault covers rather than the report fault.
        uncontacted: bool,
    },
}

impl Outcome {
    fn result(&self) -> Result<(), String> {
        match self {
            Self::Skipped | Self::Reported(..) => Ok(()),
            Self::Failed { error, .. } => Err(error.clone()),
        }
    }
}

/// How each report of one tick went, for tests: the loop leaves failures to
/// the fault surface and the log.
#[derive(Debug)]
pub(crate) struct TickReports {
    pub seedling: Result<(), String>,
    pub host: Result<(), String>,
    /// The source reports sent, by source.
    pub sources: std::collections::BTreeMap<String, Result<(), String>>,
}

// spec: CNR#report-schedule
/// Run the reporting loop until the process ends.
pub fn spawn(state: Arc<OiState>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(REPORT_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            let _ = report(&state).await;
        }
    })
}

/// The most source reports a tick has in flight at once.
const SOURCE_REPORTS_AT_ONCE: usize = 8;

// spec: CNR#report-schedule
/// One report tick: the Seedling and host checks, the Seedling and host
/// reports, the certificate work and name registrations the Seedling report
/// enables, and the enrolment faults brought into line.
///
/// Runs whether or not the host is enrolled, since the checks run on every
/// tick; only the reports wait on a registration.
pub(crate) async fn report(state: &Arc<OiState>) -> TickReports {
    let link = &state.canopy;
    link.reload_if_unreadable().await;
    link.renew_if_due().await;

    // spec: CNR#report-schedule
    // Both reports go out under the registration held as the tick starts, or
    // neither does.
    let session = link.session().ok();
    // spec: CNR#report-schedule
    // Neither report waits on the other, and one failing to be put together
    // or sent leaves the other to go out.
    // spec: CNR#reported-checks
    // Read once for the tick, so the host report and the source reports
    // describe the same reports.
    let reported = match &session {
        Some(_) => read_reported(state).await,
        None => {
            discard_expired_reports(state);
            None
        }
    };
    let seedling = async {
        // spec: CNR#seedling-checks
        let checks = run_seedling_checks(state).await;
        record_seedling_checks(state, checks.as_ref().ok());
        let outcome = send_report(state, session.clone(), &ReportKind::Seedling, async {
            build_payload(state, checks)
        })
        .await;
        // Whatever the outcome: these faults describe hostnames, and a
        // hostname's condition does not wait for Canopy. One that was filed
        // has to clear when its policy goes or its app gains a type, whether
        // or not a report got through. Run here rather than after the tick,
        // so certificate work does not wait on the host checks.
        match &outcome {
            // spec: CNR#report-response
            // The answer to the Seedling report carries what Canopy holds for
            // this server, which is what certificate requests are made
            // against.
            Outcome::Reported(session, response) => {
                let mut budget = budget::Budget::new();
                let tick = certificates::run(state, session, &response.names, &mut budget).await;
                certificates::sync_faults_after(state, tick);
                // spec: CDNS#schedule
                // After the certificate requests, on what they left of the
                // tick's budget, and only once the Seedling report succeeded.
                dns::run(state, session, &mut budget).await;
            }
            Outcome::Skipped | Outcome::Failed { .. } => certificates::sync_all_faults(state),
        }
        // spec: CDNS#failure-fault
        // Whatever the outcome: a name no longer wanted clears its fault
        // whether or not Canopy was reached.
        dns::sync_faults(state);
        outcome.result()
    };
    let host = async {
        // spec: HOST#host-checks
        // spec: HOST#host-facts
        let snapshot = host::run_tick(state, session.is_some()).await;
        // spec: CNR#host-report
        // Built from this tick's own checks, so it waits on every one of them
        // finishing or reaching its limit.
        let outcome = send_report(state, session.clone(), &ReportKind::Host, async {
            build_host_payload(&snapshot, reported.as_ref())
        })
        .await;
        // spec: CNR#report-response
        // spec: BKP#starting-a-run
        // The answer to the host report lists the backups to run now.
        if let Outcome::Reported(session, response) = &outcome {
            state
                .backups
                .host_reported(session, &response.backup_sources_now);
        }
        outcome.result()
    };
    // spec: CNR#source-reports
    let sources = async {
        let mut sent = std::collections::BTreeMap::new();
        let Some(reported) = &reported else {
            return sent;
        };
        let due = reported.source_reports();
        // Sent side by side, so a slow Canopy does not hold the tick for
        // every source in turn.
        let sends: Vec<_> = due
            .iter()
            .map(|(source, applications)| {
                let source = (*source).to_owned();
                let payload = build_source_payload(&source, applications.clone());
                let session = session.clone();
                async move {
                    let kind = ReportKind::Source(source.clone());
                    let outcome = send_report(state, session, &kind, async { Ok(payload) }).await;
                    (source, outcome)
                }
            })
            .collect();
        let outcomes: Vec<_> = futures_util::stream::iter(sends)
            .buffer_unordered(SOURCE_REPORTS_AT_ONCE)
            .collect()
            .await;
        for (source, outcome) in outcomes {
            if !matches!(outcome, Outcome::Skipped) {
                sent.insert(source, outcome.result());
            }
        }
        if let Some(session) = &session {
            // A source nothing is reported under any longer is no report's
            // to answer for: its outcome and its fault go.
            for gone in session
                .active()
                .last_reports()
                .sources
                .keys()
                .filter(|source| !due.contains_key(source.as_str()))
            {
                state.canopy.forget_source_report(session, gone);
                clear_report_fault(state, session, &ReportKind::Source(gone.clone()));
            }
        }
        sent
    };
    let (seedling, host, sources) = tokio::join!(seedling, host, sources);

    sync_enrolment_faults(state);
    // spec: CNPY#unreachable-fault
    // At the end of the tick, so every contact the tick made is durable by
    // the next.
    link.flush_contact();
    TickReports {
        seedling,
        host,
        sources,
    }
}

// spec: CNR#reported-checks
// spec: FLT#reporting-faults
/// The reported checks to send this tick, or `None` while they cannot be
/// read, which holds [`CHECK_REPORTS_UNREADABLE_FAULT`] until they next can.
async fn read_reported(state: &Arc<OiState>) -> Option<reported::Reported> {
    // Read before the database, so no lock on the apps is taken inside it.
    let declaring = Declaring::held_by_app(&state.registry, &state.shells);
    let now = Timestamp::now();
    let read = state.db.call(move |db| {
        let reports = discard_expired_undeclared(db, declaring, now)?;
        reported::gather(db, &reports, now)
    });
    let key = FaultKey::app_wide(&seedling_app(), CHECK_REPORTS_UNREADABLE_FAULT);
    match read {
        Ok(reported) => {
            state.db.call(move |db| {
                if let Err(e) = faults::clear_fault_by_key(db, &key) {
                    tracing::error!("cannot clear {CHECK_REPORTS_UNREADABLE_FAULT}: {e}");
                }
            });
            Some(reported)
        }
        Err(e) => {
            let why = format!("cannot read the checks the apps' pods reported: {e}");
            tracing::error!("{why}");
            state.db.call(move |db| {
                let filed = faults::file_once(db, &key, &FaultMeta::default(), &why)
                    .and_then(|_| faults::update_description(db, &key, &why));
                if let Err(e) = filed {
                    tracing::error!("cannot file {CHECK_REPORTS_UNREADABLE_FAULT}: {e}");
                }
            });
            None
        }
    }
}

// spec: META#report-lifetime
/// Discard the expired reports of pods that no longer declare check reports,
/// as a tick that reads the reports to send them does, while there is no
/// registration to send them under.
fn discard_expired_reports(state: &Arc<OiState>) {
    // Read before the database, so no lock on the apps is taken inside it.
    let declaring = Declaring::held_by_app(&state.registry, &state.shells);
    let now = Timestamp::now();
    // Unlike the read a report needs, this one holds no fault when it fails:
    // `check_reports_unreadable` stands for reports that cannot be sent, and
    // nothing is sent without a registration.
    if let Err(e) = state
        .db
        .call(move |db| discard_expired_undeclared(db, declaring, now))
    {
        tracing::error!("cannot discard the expired reports of the apps' pods: {e}");
    }
}

/// Send one report of `kind` under `session`, if there is one, then record
/// its outcome under its kind and bring its report fault into line.
async fn send_report(
    state: &Arc<OiState>,
    session: Option<link::Session>,
    kind: &ReportKind,
    build: impl Future<Output = Result<StatusPayload, String>>,
) -> Outcome {
    let attempted = Timestamp::now();
    let outcome = report_once(session, build).await;
    match &outcome {
        Outcome::Skipped => {}
        Outcome::Reported(session, _) => {
            // spec: CNR#report-outcome
            state.canopy.record_report(
                session,
                kind,
                ReportOutcome {
                    at: attempted,
                    ok: true,
                    error: None,
                },
            );
            clear_report_fault(state, session, kind);
        }
        Outcome::Failed {
            session,
            error,
            uncontacted,
        } => {
            // spec: CNR#report-outcome
            state.canopy.record_report(
                session,
                kind,
                ReportOutcome {
                    at: attempted,
                    ok: false,
                    error: Some(error.clone()),
                },
            );
            // spec: CNR#report-failure-fault
            tracing::error!("the Canopy {} report failed: {error}", kind.subject());
            if !uncontacted {
                file_report_fault(state, session, kind, error);
            }
        }
    }
    outcome
}

// spec: CNPY#not-enrolled-fault
// spec: CNPY#unreachable-fault
// spec: CNPY#unreadable-registration
/// Bring the faults that describe the host's standing with Canopy into line.
/// While the registration cannot be read, neither is touched.
fn sync_enrolment_faults(state: &Arc<OiState>) {
    let log = |kind: &str, e: rusqlite::Error| {
        tracing::error!("cannot bring the {kind} faults into line: {e}");
    };
    match state.canopy.standing() {
        link::Standing::Unreadable(_) => {}
        link::Standing::NotEnrolled => state.db.call(move |db| {
            // An enrolment may have committed since the standing was read, and
            // what is stored is what holds on this thread, where it commits.
            match registration::is_stored(db) {
                Ok(false) => {
                    if let Err(e) = not_enrolled::sync(db, false) {
                        log(not_enrolled::FAULT_KIND, e);
                    }
                }
                Ok(true) => {}
                Err(e) => log(not_enrolled::FAULT_KIND, e),
            }
        }),
        link::Standing::Enrolled(active) => {
            let quiet = state.canopy.quiet_of(&active);
            let token = active.token().clone();
            // A change discarding the registration brings these faults into
            // line itself.
            link::write_if_current(&state.db, token, move |db| {
                if let Err(e) = not_enrolled::sync(db, true) {
                    log(not_enrolled::FAULT_KIND, e);
                }
                if let Err(e) = unreachable::sync(db, &quiet, Timestamp::now()) {
                    log(unreachable::FAULT_KIND, e);
                }
            });
        }
    }
}

// spec: CNR#report-failure-fault
// spec: FLT#reporting-faults
/// File the report fault for `kind` with the latest failure, unless the
/// registration the report was made under has since been discarded, which
/// clears it.
fn file_report_fault(
    state: &Arc<OiState>,
    session: &link::Session,
    kind: &ReportKind,
    error: &str,
) {
    let token = session.active().token().clone();
    let message = error.to_owned();
    let kind = kind.clone();
    link::write_if_current(&state.db, token, move |db| {
        let key = kind.clone().fault_key();
        // Successive failures of the same condition are one fault, carrying
        // the latest failure.
        let filed = faults::file_once(db, &key, &FaultMeta::default(), &message)
            .and_then(|_| faults::update_description(db, &key, &message));
        if let Err(e) = filed {
            tracing::error!(
                "cannot file {REPORT_FAILED_FAULT} for the {} report: {e}",
                kind.subject()
            );
        }
    });
}

// spec: FLT#reporting-faults
/// Clear the report fault for `kind` alone, as a report of that kind has
/// succeeded.
fn clear_report_fault(state: &Arc<OiState>, session: &link::Session, kind: &ReportKind) {
    let token = session.active().token().clone();
    let kind = kind.clone();
    link::write_if_current(&state.db, token, move |db| {
        if let Err(e) = faults::clear_fault_by_key(db, &kind.clone().fault_key()) {
            tracing::error!(
                "cannot clear {REPORT_FAILED_FAULT} for the {} report: {e}",
                kind.subject()
            );
        }
    });
}

// spec: CNR#report-schedule
// spec: CNR#report-payload
/// Put together one report with `build` and send it under `session`. Nothing
/// is built or sent without a session.
async fn report_once(
    session: Option<link::Session>,
    build: impl Future<Output = Result<StatusPayload, String>>,
) -> Outcome {
    let Some(session) = session else {
        return Outcome::Skipped;
    };
    let payload = match build.await {
        Ok(payload) => payload,
        Err(error) => {
            return Outcome::Failed {
                session,
                error,
                uncontacted: false,
            };
        }
    };
    let client = CanopyClient::new(session.clone());
    match send(&client, session.server_id(), &payload).await {
        Ok(response) => Outcome::Reported(session, Box::new(response)),
        Err(SendFailure { error, uncontacted }) => Outcome::Failed {
            session,
            error,
            uncontacted,
        },
    }
}

/// Why a report was not answered.
#[derive(Debug)]
struct SendFailure {
    error: String,
    /// Whether Canopy was not contacted at all.
    uncontacted: bool,
}

async fn send<T: CanopyTransport>(
    client: &CanopyClient<T>,
    server_id: &str,
    payload: &StatusPayload,
) -> Result<StatusResponse, SendFailure> {
    // spec: CNR#report-payload
    client
        .status(server_id, payload)
        .await
        .map_err(|e| SendFailure {
            uncontacted: matches!(e, bestool_canopy::Error::Transport(_)),
            // The failure carries Canopy's own status and body, and it goes on
            // to a log line, the fault's description and the status, so it is
            // tidied first.
            error: tidy(e.to_string()),
        })
}

/// A check result as Canopy grades it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Result_ {
    Passed,
    Warning,
    Failed,
    /// The check does not apply, such as to an app that is not installed.
    /// Canopy closes the check's issue on this, so it is not a way to say
    /// nothing has changed.
    Skipped,
    /// The check itself could not be evaluated.
    Broken,
}

impl From<Result_> for CheckResult {
    fn from(result: Result_) -> Self {
        match result {
            Result_::Passed => Self::Passed,
            Result_::Warning => Self::Warning,
            Result_::Failed => Self::Failed,
            Result_::Skipped => Self::Skipped,
            Result_::Broken => Self::Broken,
        }
    }
}

impl Result_ {
    fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Warning => "warning",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Broken => "broken",
        }
    }
}

impl Result_ {
    /// A grade as stored, which is only ever one of the three Canopy opens or
    /// closes an issue on.
    fn from_stored(stored: &str) -> Option<Self> {
        match stored {
            "passed" => Some(Self::Passed),
            "warning" => Some(Self::Warning),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// The detail members a check or a report section carries, as the map they go
/// in.
///
/// Members are written as they would be in a `json!` object, and each goes
/// into the map on its own, so a detail is an object by construction.
macro_rules! detail {
    ($($name:literal: $value:expr),* $(,)?) => {
        ::serde_json::Map::from_iter([$(($name.to_owned(), ::serde_json::json!($value))),*])
    };
}
pub(super) use detail;

/// A check with a single result, holding its detail members, an object, in
/// `detail`.
// spec: CNR#report-payload
fn check(name: &str, result: Result_, detail: Map<String, Value>) -> HealthCheck {
    HealthCheck::builder()
        .check(name.to_owned())
        .result(result.into())
        .detail(detail)
        .build()
}

/// One tick's Seedling checks, with the app sweep the report also draws on.
struct SeedlingChecks {
    applications: Vec<(AppName, status::ApplicationStatuses)>,
    health: Vec<HealthCheck>,
    apps_total: usize,
    apps_by_status: HashMap<&'static str, usize>,
}

// spec: CNR#seedling-checks
/// Run the Seedling checks, failing when the apps' status cannot be read.
async fn run_seedling_checks(state: &Arc<OiState>) -> Result<SeedlingChecks, String> {
    // One sweep serves the health check, the totals and the applications.
    let standings = status::standings(&state.registry, &state.scheduler, &state.db, |_| ())
        .map_err(|e| format!("could not read the apps' status: {e}"))?;
    let mut statuses = Vec::with_capacity(standings.len());
    let mut applications = Vec::new();
    for (name, standing, ()) in standings {
        if let Some(standing) = standing.applications {
            applications.push((name.clone(), standing));
        }
        statuses.push((name, standing.status));
    }
    let (apps_check, apps_total, apps_by_status) = apps_check(&statuses);
    let faults_check = faults_check(state);
    let proxy = component_check(
        state,
        "health/proxy",
        &["seedling-caddy-blue", "seedling-caddy-green"],
    )
    .await;
    let resolver = component_check(
        state,
        "health/resolver",
        &["seedling-resolver-blue", "seedling-resolver-green"],
    )
    .await;
    Ok(SeedlingChecks {
        applications,
        health: vec![apps_check, faults_check, proxy, resolver],
        apps_total,
        apps_by_status,
    })
}

// spec: MTR#seedling-metrics
/// Keep this tick's Seedling check results for the metrics. Checks that could
/// not be run leave none, so the metric has no sample rather than the counts
/// of an earlier tick.
fn record_seedling_checks(state: &Arc<OiState>, checks: Option<&SeedlingChecks>) {
    *state.metrics.seedling_checks.write() = checks
        .map(|checks| {
            checks
                .health
                .iter()
                .filter_map(|c| {
                    c.result.as_ref().map(|result| {
                        crate::runtime::metrics::seedling::result_name(result).to_owned()
                    })
                })
                .collect()
        })
        .unwrap_or_default();
}

// spec: CNR#seedling-checks
// spec: CNR#seedling-detail
// spec: CNR#applications
fn build_payload(
    state: &Arc<OiState>,
    checks: Result<SeedlingChecks, String>,
) -> Result<StatusPayload, String> {
    let SeedlingChecks {
        applications: reported,
        health,
        apps_total,
        apps_by_status,
    } = checks?;
    let healthy = overall_healthy(&health);

    let active_faults = active_fault_count(state);

    // A report that cannot say which apps there are fails rather than going
    // out without them: an absent application reads to Canopy as unreachable.
    let applications = state
        .db
        .call(move |db| applications::report_applications(db, &reported))
        .map_err(|e| format!("cannot read the apps to report: {e}"))?;

    // spec: CNR#seedling-detail
    // What describes Seedling, and nothing that describes the host: the
    // hostname, the host's uptime, and any managed application's version
    // belong to the agent that owns them.
    let mut detail = detail!(
        "seedlingVersion": env!("CARGO_PKG_VERSION"),
        "seedlingUptimeSecs": state.start_time.elapsed().as_secs(),
        "appsTotal": apps_total,
        "appsByStatus": apps_by_status,
        "activeOperations": active_operations(state),
        "activeFaults": active_faults,
    );
    // spec: CNR#seedling-detail
    // The console address of the latest host tick, which is left out while
    // there is none.
    if let Some(console_address) = state.host.latest().console_address.as_deref() {
        detail.insert("consoleUrl".to_owned(), console_address.into());
    }
    Ok(StatusPayload::builder()
        .health(Vec::new())
        .healthy(healthy)
        // The `machine` section is what makes Canopy read `applications`.
        .machine(
            TargetReport::builder()
                .health(health)
                .detail(detail)
                .build(),
        )
        .applications(applications)
        .source(SOURCE.to_owned())
        .build())
}

// spec: CNR#host-report
/// The host report, from one tick's host checks and facts.
fn build_host_payload(
    snapshot: &host::HostSnapshot,
    reported: Option<&reported::Reported>,
) -> Result<StatusPayload, String> {
    // spec: CNR#report-payload
    // Each check in bestool's daemon's own wire form.
    let health = snapshot.checks.iter().map(Check::to_health_check).collect();
    let Value::Object(detail) = serde_json::to_value(&snapshot.facts)
        .map_err(|e| format!("cannot put the host facts into the report: {e}"))?
    else {
        return Err("the host facts are not an object".to_owned());
    };
    let payload = StatusPayload::builder()
        .health(Vec::new())
        .machine(
            TargetReport::builder()
                .health(health)
                .detail(detail)
                .build(),
        )
        .source(HOST_SOURCE.to_owned());
    // spec: CNR#reported-checks
    // Left out where the reported checks could not be read, which says the
    // runtime cannot tell, where an empty one would say every check recovered.
    Ok(match reported {
        Some(reported) => payload.applications(reported.host_applications()).build(),
        None => payload.build(),
    })
}

// spec: CNR#source-reports
/// The report of `source`, carrying the reported checks sent under it.
fn build_source_payload(
    source: &str,
    applications: HashMap<String, bestool_canopy::schema::ApplicationReport>,
) -> StatusPayload {
    StatusPayload::builder()
        .health(Vec::new())
        .machine(
            TargetReport::builder()
                .health(Vec::new())
                .detail(Default::default())
                .build(),
        )
        .applications(applications)
        .source(source.to_owned())
        .build()
}

// spec: CNR#seedling-checks
/// `health/apps`, plus the app totals the free-form payload also carries.
fn apps_check(apps: &[(AppName, AppStatus)]) -> (HealthCheck, usize, HashMap<&'static str, usize>) {
    let total = apps.len();

    let mut by_status: HashMap<&'static str, usize> = HashMap::new();
    for (_, status) in apps {
        *by_status.entry(status.name()).or_insert(0) += 1;
    }

    (grade_apps(apps), total, by_status)
}

// spec: CNR#seedling-detail
// spec: CNR#seedling-checks
/// The overall self-reported health, from the per-check results.
///
/// Recorded for display; Canopy grades incidents from the per-check results
/// rather than from this. A broken check is not itself unhealthy — it says the
/// truth is unknown, not that it is bad — so it does not drag the whole instance
/// down with it.
fn overall_healthy(health: &[HealthCheck]) -> bool {
    health.iter().all(|c| {
        !matches!(
            c.result,
            Some(CheckResult::Failed) | Some(CheckResult::Warning)
        )
    })
}

// spec: CNR#seedling-checks
/// Grade the app set into the `health/apps` entry.
///
/// Split out from reading the registry so the rule itself is testable without
/// having to drive an app into a derived state through the reconciler.
fn grade_apps(apps: &[(AppName, AppStatus)]) -> HealthCheck {
    let mut degraded = Vec::new();
    let mut faulted = Vec::new();
    for (name, status) in apps {
        match status {
            AppStatus::Degraded => degraded.push(name.to_string()),
            AppStatus::Faulted => faulted.push(name.to_string()),
            // Transitional states are not a health signal: an app mid-install
            // or mid-operation is not yet supposed to be running.
            _ => {}
        }
    }

    let result = if !faulted.is_empty() {
        Result_::Failed
    } else if !degraded.is_empty() {
        Result_::Warning
    } else {
        Result_::Passed
    };

    // Naming the apps responsible means an operator reading the report can act
    // on it without coming back to ask which ones.
    check(
        "health/apps",
        result,
        detail!("degraded": degraded, "faulted": faulted, "total": apps.len()),
    )
}

// spec: CNR#seedling-checks
fn faults_check(state: &Arc<OiState>) -> HealthCheck {
    // A fault table that cannot be read says nothing about whether a fault
    // is active, so the check is broken rather than passed.
    let active = match state.db.call(|db| faults::list_active_faults(db, None)) {
        // spec: CNR#seedling-checks
        Ok(mut active) => {
            active.retain(|f| !UNCOUNTED_FAULTS.contains(&f.kind.as_str()));
            active
        }
        Err(e) => {
            tracing::error!("cannot read the active faults for the Canopy report: {e}");
            return check(
                "health/faults",
                Result_::Broken,
                detail!("reason": format!("the active faults cannot be read: {e}")),
            );
        }
    };
    if active.is_empty() {
        return check("health/faults", Result_::Passed, detail!("count": 0));
    }

    let mut kinds: Vec<String> = active.iter().map(|f| f.kind.clone()).collect();
    kinds.sort_unstable();
    kinds.dedup();
    check(
        "health/faults",
        Result_::Failed,
        detail!("count": active.len(), "kinds": kinds),
    )
}

// spec: CNR#seedling-checks
/// Whether one of an infrastructure component's container slots is running.
///
/// A slot the runtime could not ask about is distinguished from one it asked
/// about and found absent: reporting the proxy as stopped when the truth is that
/// the container runtime is unreachable would open an incident against a
/// component that may be perfectly healthy.
async fn component_check(state: &Arc<OiState>, name: &str, containers: &[&str]) -> HealthCheck {
    let mut asked = false;
    for container in containers {
        match state.container_runtime.inspect(container).await {
            Ok(Some(s)) => {
                asked = true;
                if matches!(s.status, ContainerStatus::Running) {
                    return check(name, Result_::Passed, detail!("container": container));
                }
            }
            Ok(None) => asked = true,
            Err(e) => {
                tracing::debug!(container, "cannot inspect for the canopy report: {e}");
            }
        }
    }

    if asked {
        check(name, Result_::Failed, detail!("running": false))
    } else {
        check(
            name,
            Result_::Broken,
            detail!("reason": "the container runtime could not be queried"),
        )
    }
}

/// How many lifecycle operations are running. The scheduler runs one at a time,
/// so this is zero or one; it is reported as a count because that is the shape
/// the rest of the status surface uses.
// spec: CNR#seedling-detail
/// The number of active faults counted in `health/faults`, or `None` where it
/// cannot be read, which the report carries as null rather than 0.
fn active_fault_count(state: &Arc<OiState>) -> Option<i64> {
    state.db.call(
        |db| match faults::count_active_faults_except(db, &UNCOUNTED_FAULTS) {
            Ok(count) => Some(count),
            Err(e) => {
                tracing::error!("cannot count the active faults for the Canopy report: {e}");
                None
            }
        },
    )
}

fn active_operations(state: &Arc<OiState>) -> usize {
    usize::from(state.scheduler.lock().active().is_some())
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    use futures_util::FutureExt as _;
    use seedling_protocol::host::HostFacts;

    use super::*;
    use crate::{
        oi::test_support::TestOi,
        system::{
            BoxFuture,
            host_report::{BTRFS_CHECK, HostCheck, HostSource, btrfs},
            stub::StubHostSource,
        },
    };

    /// Answers every request with an empty status response, keeping the one it
    /// was sent.
    struct Capture(std::sync::Mutex<Option<(String, Vec<u8>)>>);

    #[bestool_canopy::async_trait]
    impl CanopyTransport for Capture {
        async fn call(
            &self,
            request: bestool_canopy::CanopyRequest,
        ) -> Result<bestool_canopy::CanopyResponse, bestool_canopy::Error> {
            let (parts, body) = request.into_parts();
            *self.0.lock().unwrap() = Some((parts.uri.path().to_owned(), body.to_vec()));
            Ok(http::Response::builder()
                .status(200)
                .body(
                    br#"{"backup_now":[],"backup_sources_now":[],"check_severities":{},"names":{"certificates":[],"domains":[],"may_manage_dns":false,"may_manage_tls":false,"paused":false,"registered_names":[]},"tags":{},"wal_archive":[]}"#
                        .to_vec()
                        .into(),
                )
                .unwrap())
        }
    }

    /// A report or a check as it goes on the wire.
    fn wire(value: impl serde::Serialize) -> Value {
        serde_json::to_value(value).expect("a report serialises")
    }

    /// The Seedling report as a tick would put it together.
    fn seedling_payload(oi: &TestOi) -> Result<StatusPayload, String> {
        let checks = oi.block_on(run_seedling_checks(&oi.state));
        build_payload(&oi.state, checks)
    }

    fn minimal_report() -> StatusPayload {
        StatusPayload::builder()
            .health(Vec::new())
            .source(SOURCE.to_owned())
            .build()
    }

    // spec: CNR#report-payload
    #[tokio::test]
    async fn the_report_is_posted_to_the_servers_status_path_as_built() {
        let client = CanopyClient::new(Capture(Default::default()));
        let payload = minimal_report();
        send(&client, "srv-1", &payload).await.unwrap();
        let (path, body) = client.transport().0.lock().unwrap().take().unwrap();
        assert_eq!(path, "/status/srv-1");
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            wire(&payload)
        );
    }

    // spec: CNR#report-failure-fault
    #[tokio::test]
    async fn a_server_id_that_is_not_one_path_segment_is_a_report_failure_and_sends_nothing() {
        let client = CanopyClient::new(Capture(Default::default()));
        for server_id in ["../x", "a/b", "a?b", "a#b", "a%2fb", "..", ""] {
            let failure = send(&client, server_id, &minimal_report())
                .await
                .expect_err(server_id);
            assert!(!failure.uncontacted, "{server_id} files the report fault");
        }
        assert!(client.transport().0.lock().unwrap().is_none());
    }

    fn app(name: &str, status: AppStatus) -> (AppName, AppStatus) {
        (AppName::new_unchecked(name), status)
    }

    fn result_of(entry: &Value) -> &str {
        entry["result"].as_str().expect("every check has a result")
    }

    fn find<'a>(payload: &'a Value, name: &str) -> &'a Value {
        payload["machine"]["health"]
            .as_array()
            .expect("health is an array")
            .iter()
            .find(|c| c["check"] == name)
            .unwrap_or_else(|| panic!("no {name} check in the report"))
    }

    // spec: CNR#seedling-checks
    #[test]
    fn no_apps_at_all_is_a_pass() {
        let entry = wire(grade_apps(&[]));
        assert_eq!(result_of(&entry), "passed");
        assert_eq!(entry["detail"]["total"], 0);
    }

    // spec: CNR#seedling-checks
    #[test]
    fn every_app_running_is_a_pass() {
        let entry = wire(grade_apps(&[
            app("postgres", AppStatus::Running),
            app("tamanu", AppStatus::Running),
        ]));
        assert_eq!(result_of(&entry), "passed");
        assert_eq!(entry["detail"]["total"], 2);
    }

    // spec: CNR#seedling-checks
    #[test]
    fn a_degraded_app_warns_and_is_named() {
        let entry = wire(grade_apps(&[
            app("postgres", AppStatus::Running),
            app("tamanu", AppStatus::Degraded),
        ]));
        assert_eq!(result_of(&entry), "warning");
        assert_eq!(entry["detail"]["degraded"], json!(["tamanu"]));
        assert_eq!(entry["detail"]["faulted"], json!([]));
    }

    // spec: CNR#seedling-checks
    #[test]
    fn a_faulted_app_fails_and_outranks_a_degraded_one() {
        let entry = wire(grade_apps(&[
            app("tamanu", AppStatus::Degraded),
            app("postgres", AppStatus::Faulted),
        ]));
        assert_eq!(
            result_of(&entry),
            "failed",
            "the worse condition decides the result"
        );
        assert_eq!(entry["detail"]["degraded"], json!(["tamanu"]));
        assert_eq!(entry["detail"]["faulted"], json!(["postgres"]));
    }

    // spec: CNR#seedling-checks
    #[test]
    fn transitional_apps_are_not_a_health_signal() {
        // An app mid-install or mid-operation is not yet meant to be running, so
        // reporting it as unhealthy would open an incident for normal progress.
        let entry = wire(grade_apps(&[
            app("a", AppStatus::NotInstalled),
            app("b", AppStatus::Installing),
            app("c", AppStatus::Uninstalling),
            app(
                "d",
                AppStatus::Operating {
                    operation: seedling_protocol::events::OperationTarget::Action(
                        seedling_protocol::names::ActionName::new_unchecked("migrate"),
                    ),
                },
            ),
        ]));
        assert_eq!(result_of(&entry), "passed");
        assert_eq!(entry["detail"]["total"], 4);
    }

    // spec: CNR#seedling-detail
    // spec: CNR#seedling-checks
    #[test]
    fn unreadable_faults_are_a_null_count_and_a_broken_check() {
        let oi = TestOi::new();
        oi.state
            .db
            .call(|db| db.conn.execute_batch("DROP TABLE faults;").unwrap());

        assert_eq!(active_fault_count(&oi.state), None);
        let faults = wire(faults_check(&oi.state));
        assert_eq!(faults["result"], "broken");
        assert!(faults["detail"]["reason"].is_string());
    }

    // spec: CNR#seedling-detail
    #[test]
    fn the_report_names_seedling_as_its_source_and_describes_only_seedling() {
        let oi = TestOi::new();
        let payload = wire(seedling_payload(&oi).expect("a payload"));

        assert_eq!(payload["source"], SOURCE);
        let detail = &payload["machine"]["detail"];
        assert_eq!(detail["seedlingVersion"], env!("CARGO_PKG_VERSION"));
        assert!(detail["seedlingUptimeSecs"].is_u64());
        assert_eq!(detail["appsTotal"], 0);
        assert_eq!(detail["activeOperations"], 0);
        assert_eq!(detail["activeFaults"], 0);

        // These describe the host, not Seedling, and the agent that owns them
        // already reports them; claiming them here would have the two fight.
        assert!(detail.get("hostname").is_none());
        assert!(detail.get("uptimeSecs").is_none());
        assert!(
            detail.get("tamanuVersion").is_none(),
            "tamanuVersion sets the server's tracked version and is not ours to set"
        );
    }

    struct Serving(Option<&'static str>);

    impl host::ConsoleSource for Serving {
        fn console_address(
            &self,
            _listeners: std::collections::BTreeSet<std::net::SocketAddr>,
        ) -> crate::system::BoxFuture<'static, Result<Option<String>, String>> {
            let address = self.0.map(str::to_owned);
            Box::pin(async move { Ok(address) })
        }
    }

    // spec: CNR#seedling-detail
    #[test]
    fn the_console_url_is_the_console_address_and_is_left_out_while_there_is_none() {
        let web = |oi: &TestOi| {
            oi.state.web_listeners.report(
                1,
                crate::oi::web_listeners::WebInterface::listening_on(vec![
                    "127.0.0.1:7894".parse().unwrap(),
                ]),
            );
        };

        let linked =
            TestOi::with_console_source(Arc::new(Serving(Some("https://host.tailnet.ts.net:443"))));
        let before_any_tick = wire(seedling_payload(&linked).unwrap());
        assert!(
            before_any_tick["machine"]["detail"]
                .get("consoleUrl")
                .is_none()
        );
        web(&linked);
        let state = Arc::clone(&linked.state);
        linked.block_on(async move { host::run_tick(&state, false).await });
        let payload = wire(seedling_payload(&linked).unwrap());
        assert_eq!(
            payload["machine"]["detail"]["consoleUrl"],
            "https://host.tailnet.ts.net:443"
        );

        let unlinked = TestOi::with_console_source(Arc::new(Serving(None)));
        web(&unlinked);
        let state = Arc::clone(&unlinked.state);
        unlinked.block_on(async move { host::run_tick(&state, false).await });
        let payload = wire(seedling_payload(&unlinked).unwrap());
        assert!(payload["machine"]["detail"].get("consoleUrl").is_none());
    }

    // spec: HOST#console-address
    // spec: CNR#host-report
    #[test]
    fn the_host_report_carries_the_metrics_url_while_there_is_a_console_address() {
        let oi = TestOi::with_console_source(Arc::new(Serving(Some(
            "https://host.tailnet.ts.net:443/console",
        ))));
        oi.state.web_listeners.report(
            1,
            crate::oi::web_listeners::WebInterface::listening_on(vec![
                "127.0.0.1:7894".parse().unwrap(),
            ]),
        );
        let state = Arc::clone(&oi.state);
        let snapshot = oi.block_on(async move { host::run_tick(&state, false).await });

        let payload = wire(build_host_payload(&snapshot, None).unwrap());
        assert_eq!(
            payload["machine"]["detail"]["metricsUrl"],
            "https://host.tailnet.ts.net:443/console/host"
        );
        let without = wire(build_host_payload(&host::HostSnapshot::default(), None).unwrap());
        assert!(without["machine"]["detail"].get("metricsUrl").is_none());
    }

    // spec: CNR#seedling-checks
    // The report graded a status that stops short of the health rollup, so
    // an installed app whose deployment is not running passed.
    #[test]
    fn an_installed_app_that_is_not_running_is_graded_degraded() {
        let oi = TestOi::with_app("demo");
        oi.install("demo");

        let payload = wire(seedling_payload(&oi).expect("a payload"));
        let apps = find(&payload, "health/apps");
        assert_eq!(result_of(apps), "warning", "{apps}");
        assert_eq!(apps["detail"]["degraded"], serde_json::json!(["demo"]));
    }

    // spec: CNR#seedling-checks
    #[test]
    fn the_report_carries_the_fixed_check_set() {
        let oi = TestOi::new();
        let payload = wire(seedling_payload(&oi).expect("a payload"));

        let names: Vec<&str> = payload["machine"]["health"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["check"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec![
                "health/apps",
                "health/faults",
                "health/proxy",
                "health/resolver"
            ],
            "the set is fixed so Canopy's check catalog does not grow with app names"
        );
    }

    // spec: CNR#report-payload
    #[test]
    fn each_check_holds_its_detail_members_in_detail() {
        let oi = TestOi::with_app("central");
        oi.state
            .db
            .call(|db| store::sync_app_type(db, "central", Some("tamanu-central")))
            .unwrap();
        let payload = wire(seedling_payload(&oi).expect("a payload"));

        let machine = payload["machine"]["health"].as_array().unwrap();
        let app = payload["applications"]["central"]["health"]
            .as_array()
            .unwrap();
        for entry in machine.iter().chain(app) {
            let mut members: Vec<&str> = entry
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            members.sort_unstable();
            assert_eq!(members, ["check", "detail", "result"], "{entry}");
            assert!(entry["detail"].is_object(), "{entry}");
        }
        assert_eq!(find(&payload, "health/apps")["detail"]["total"], 1);
        assert_eq!(app[0]["detail"]["status"], "not_installed");
    }

    // spec: CNR#applications
    #[test]
    fn the_report_has_a_machine_section_and_an_applications_section() {
        let oi = TestOi::with_app("central");
        oi.state
            .db
            .call(|db| store::sync_app_type(db, "central", Some("tamanu-central")))
            .unwrap();
        let payload = wire(seedling_payload(&oi).expect("a payload"));

        assert!(
            payload["machine"].is_object(),
            "without it Canopy does not read the applications"
        );
        assert_eq!(payload["applications"]["central"]["type"], "tamanu-central");
        assert_eq!(
            payload["health"],
            json!([]),
            "the machine's checks are in the machine section"
        );
    }

    // spec: CNR#applications
    #[test]
    fn a_host_with_no_typed_apps_reports_an_empty_applications_section() {
        let oi = TestOi::with_app("plain");
        let payload = wire(seedling_payload(&oi).expect("a payload"));
        assert_eq!(payload["applications"], json!({}));
    }

    // spec: CNR#seedling-checks
    #[test]
    fn no_faults_passes_the_faults_check() {
        let oi = TestOi::new();
        let payload = wire(seedling_payload(&oi).expect("a payload"));
        let entry = find(&payload, "health/faults");
        assert_eq!(result_of(entry), "passed");
        assert_eq!(entry["detail"]["count"], 0);
    }

    // spec: CNR#seedling-checks
    #[test]
    fn an_active_fault_fails_the_faults_check_and_names_its_kind() {
        let oi = TestOi::new();
        oi.state.db.call(|db| {
            faults::file_fault(
                db,
                &AppName::new_unchecked("tamanu"),
                None,
                None,
                None,
                "image_pull_failed",
                "no such tag",
            )
            .expect("file a fault");
        });

        let payload = wire(seedling_payload(&oi).expect("a payload"));
        let entry = find(&payload, "health/faults");
        assert_eq!(result_of(entry), "failed");
        assert_eq!(entry["detail"]["count"], 1);
        assert_eq!(entry["detail"]["kinds"], json!(["image_pull_failed"]));
        assert_eq!(payload["machine"]["detail"]["activeFaults"], 1);
        assert_eq!(
            payload["healthy"], false,
            "a failed check makes the overall self-report unhealthy"
        );
    }

    // spec: CNR#seedling-checks
    #[test]
    fn the_faults_check_lists_each_kind_once() {
        let oi = TestOi::new();
        oi.state.db.call(|db| {
            for (app, kind) in [
                ("a", "image_pull_failed"),
                ("b", "image_pull_failed"),
                ("c", "crash_loop"),
            ] {
                faults::file_fault(
                    db,
                    &AppName::new_unchecked(app),
                    None,
                    None,
                    None,
                    kind,
                    "detail",
                )
                .expect("file a fault");
            }
        });

        let entry = find(
            &wire(seedling_payload(&oi).expect("a payload")),
            "health/faults",
        )
        .clone();
        assert_eq!(entry["detail"]["count"], 3);
        assert_eq!(
            entry["detail"]["kinds"],
            json!(["crash_loop", "image_pull_failed"]),
            "kinds are deduplicated so the report reads as conditions, not incidents"
        );
    }

    // spec: CNR#seedling-checks
    #[test]
    fn a_component_the_runtime_cannot_ask_about_is_broken_not_failed() {
        // The stub runtime answers "no such container" rather than erroring, so
        // drive the undeterminable case through a container name it is asked
        // about and refuses.
        let oi = TestOi::new();
        let entry = wire(oi.block_on(component_check(&oi.state, "health/x", &[])));
        assert_eq!(
            result_of(&entry),
            "broken",
            "no slot was asked about, so the truth is unknown rather than bad"
        );
        assert!(entry["detail"]["reason"].is_string());
    }

    // spec: CNR#seedling-checks
    #[test]
    fn a_component_asked_about_and_absent_fails() {
        let oi = TestOi::new();
        let entry = wire(oi.block_on(component_check(
            &oi.state,
            "health/proxy",
            &["seedling-caddy-blue"],
        )));
        assert_eq!(result_of(&entry), "failed");
        assert_eq!(entry["detail"]["running"], false);
    }

    // spec: CNR#seedling-checks
    #[test]
    fn a_broken_check_does_not_by_itself_make_the_instance_unhealthy() {
        // "The runtime could not ask" is not "the system is bad".
        let broken = check("health/x", Result_::Broken, detail!());
        assert!(overall_healthy(std::slice::from_ref(&broken)));

        // A failure or a warning does, though.
        assert!(!overall_healthy(&[check(
            "health/y",
            Result_::Failed,
            detail!()
        )]));
        assert!(!overall_healthy(&[check(
            "health/z",
            Result_::Warning,
            detail!()
        )]));
        assert!(
            !overall_healthy(&[broken, check("health/y", Result_::Failed, detail!())]),
            "a broken check does not mask a real failure alongside it"
        );
    }

    // spec: CNR#seedling-detail
    #[test]
    fn everything_passing_is_healthy() {
        assert!(overall_healthy(&[
            check("health/a", Result_::Passed, detail!()),
            check("health/b", Result_::Passed, detail!()),
        ]));
    }

    // spec: CNR#seedling-checks
    // spec: CNR#seedling-detail
    #[test]
    fn the_unreachable_and_report_failed_faults_are_not_counted() {
        let oi = TestOi::new();
        oi.state.db.call(|db| {
            for kind in [REPORT_FAILED_FAULT, unreachable::FAULT_KIND] {
                faults::file_once(
                    db,
                    &FaultKey::app_wide(&seedling_app(), kind),
                    &FaultMeta::default(),
                    "filed for the test",
                )
                .unwrap();
            }
        });
        let payload = wire(seedling_payload(&oi).expect("a payload"));
        let entry = find(&payload, "health/faults");
        assert_eq!(result_of(entry), "passed", "{entry}");
        assert_eq!(entry["detail"]["count"], 0);
        assert_eq!(payload["machine"]["detail"]["activeFaults"], 0);

        oi.state.db.call(|db| {
            faults::file_fault(
                db,
                &AppName::new_unchecked("tamanu"),
                None,
                None,
                None,
                "image_pull_failed",
                "no such tag",
            )
            .unwrap();
        });
        let payload = wire(seedling_payload(&oi).expect("a payload"));
        let entry = find(&payload, "health/faults");
        assert_eq!(result_of(entry), "failed");
        assert_eq!(entry["detail"]["count"], 1);
        assert_eq!(entry["detail"]["kinds"], json!(["image_pull_failed"]));
        assert_eq!(payload["machine"]["detail"]["activeFaults"], 1);
    }

    use crate::runtime::canopy::link::testing::{
        EMPTY_STATUS, FakeCanopy, FakeEnroller, registration,
    };

    const SERVER: &str = "6f8a2b1c-0000-4000-8000-000000000000";

    fn active_kinds(oi: &TestOi) -> Vec<String> {
        oi.state.db.call(|db| {
            faults::list_active_faults(db, None)
                .unwrap()
                .into_iter()
                .map(|f| f.kind)
                .collect()
        })
    }

    /// A host enrolled as [`SERVER`] whose Canopy answers as `answer` says.
    fn enrolled(
        answer: impl Fn(&str) -> Result<(u16, Vec<u8>), String> + Send + Sync + 'static,
    ) -> (TestOi, Arc<FakeCanopy>) {
        let canopy = FakeCanopy::answering(answer);
        let oi = TestOi::with_canopy(Arc::clone(&canopy) as _, FakeEnroller::answering([]));
        oi.block_on(
            oi.state
                .canopy
                .import_registration_for_tests(registration(SERVER)),
        );
        (oi, canopy)
    }

    fn tick(oi: &TestOi) -> TickReports {
        let state = Arc::clone(&oi.state);
        oi.block_on(async move { report(&state).await })
    }

    /// The registration as read back from storage, as after a restart.
    fn stored(oi: &TestOi) -> registration::Held {
        let cipher = Arc::clone(&oi.state.cipher);
        oi.state
            .db
            .call(move |db| match registration::load(db, &cipher) {
                registration::Loaded::Enrolled(held) => *held,
                _ => panic!("enrolled"),
            })
    }

    fn last_reports(oi: &TestOi) -> LastReports {
        let Link::Enrolled(active) = oi.state.canopy.standing() else {
            panic!("enrolled");
        };
        active.last_reports()
    }

    /// The subjects of the active report faults, in order.
    fn report_fault_subjects(oi: &TestOi) -> Vec<String> {
        let mut subjects: Vec<String> = oi.state.db.call(|db| {
            faults::list_active_faults(db, None)
                .unwrap()
                .into_iter()
                .filter(|f| f.kind == REPORT_FAILED_FAULT)
                .map(|f| f.subject)
                .collect()
        });
        subjects.sort();
        subjects
    }

    /// The source a report's body names.
    fn source_of(body: &[u8]) -> String {
        let body: Value = serde_json::from_slice(body).expect("a report is JSON");
        body["source"]
            .as_str()
            .expect("a report names its source")
            .to_owned()
    }

    /// The bodies of the reports Canopy was sent, keyed by source.
    fn reports(canopy: &FakeCanopy) -> Vec<(String, Value)> {
        canopy
            .requests()
            .into_iter()
            .map(|r| {
                assert_eq!(r.path, format!("/status/{SERVER}"));
                (source_of(&r.body), serde_json::from_slice(&r.body).unwrap())
            })
            .collect()
    }

    fn sources(canopy: &FakeCanopy) -> Vec<String> {
        let mut sources: Vec<_> = reports(canopy).into_iter().map(|(s, _)| s).collect();
        sources.sort();
        sources
    }

    /// A host enrolled as [`SERVER`] whose Canopy refuses the reports of the
    /// sources `refused` names with a 500, and accepts the rest.
    fn refusing(refused: &'static [&'static str]) -> (TestOi, Arc<FakeCanopy>) {
        let canopy = FakeCanopy::answering_requests(move |_, body| {
            if refused.contains(&source_of(body).as_str()) {
                Ok((500, br#"{"title":"database down"}"#.to_vec()))
            } else {
                Ok((200, EMPTY_STATUS.as_bytes().to_vec()))
            }
        });
        let oi = TestOi::with_canopy(Arc::clone(&canopy) as _, FakeEnroller::answering([]));
        oi.block_on(
            oi.state
                .canopy
                .import_registration_for_tests(registration(SERVER)),
        );
        (oi, canopy)
    }

    // spec: CNR#report-schedule
    // spec: CNR#report-failure-fault
    // spec: HOST#host-checks
    #[test]
    fn a_host_that_is_not_enrolled_sends_nothing_yet_runs_its_checks() {
        let oi = TestOi::new();
        assert_eq!(oi.state.host.latest().checked_at, None);

        let reports = tick(&oi);
        assert!(
            reports.seedling.is_ok() && reports.host.is_ok(),
            "{reports:?}"
        );
        assert!(active_kinds(&oi).is_empty());

        let checked = oi.state.host.latest();
        assert!(checked.checked_at.is_some(), "the checks ran");
        let mut ran: Vec<&str> = checked.checks.iter().map(|c| c.name).collect();
        ran.sort_unstable();
        let mut every: Vec<&str> = HostCheck::ALL.iter().map(|c| c.name()).collect();
        every.push(BTRFS_CHECK);
        every.sort_unstable();
        assert_eq!(ran, every, "every host check ran");
    }

    // spec: CNR#seedling-checks
    // spec: MTR#seedling-metrics
    #[test]
    fn a_host_that_is_not_enrolled_records_its_seedling_checks() {
        let oi = TestOi::new();
        assert!(oi.state.metrics.seedling_checks.read().is_empty());

        tick(&oi);
        let mut recorded = oi.state.metrics.seedling_checks.read().clone();
        recorded.sort();
        let checks = oi
            .block_on(run_seedling_checks(&oi.state))
            .expect("the checks run");
        let mut expected: Vec<String> = checks
            .health
            .iter()
            .map(|c| wire(c.result).as_str().unwrap().to_owned())
            .collect();
        expected.sort();
        assert_eq!(recorded, expected);
        assert_eq!(recorded.len(), 4, "every Seedling check is recorded");
    }

    // spec: MTR#seedling-metrics
    #[test]
    fn checks_that_cannot_run_leave_no_results_rather_than_the_last_ones() {
        let oi = TestOi::with_app("demo");
        oi.install("demo");
        tick(&oi);
        assert!(!oi.state.metrics.seedling_checks.read().is_empty());

        // An installed app's status reads its faults.
        oi.state
            .db
            .call(|db| db.conn.execute_batch("DROP TABLE faults;").unwrap());
        tick(&oi);
        assert!(oi.state.metrics.seedling_checks.read().is_empty());
    }

    // spec: CNR#report-schedule
    #[test]
    fn a_host_whose_registration_cannot_be_read_sends_nothing_yet_runs_its_checks() {
        let (oi, canopy) = enrolled(|_| Ok((200, EMPTY_STATUS.as_bytes().to_vec())));
        oi.state.db.call(|db| {
            db.conn
                .execute(
                    "UPDATE canopy_registration SET device_key_ciphertext = x'00'",
                    [],
                )
                .unwrap();
        });
        oi.block_on(oi.state.canopy.reload_for_tests());

        tick(&oi);
        assert!(canopy.seen().is_empty());
        assert!(oi.state.host.latest().checked_at.is_some());
    }

    // spec: CNR#report-schedule
    // spec: CNR#report-payload
    // spec: CNR#report-outcome
    // spec: CNPY#contact
    #[test]
    fn each_tick_sends_both_reports_to_the_registrations_server_and_keeps_both_outcomes() {
        let (oi, canopy) = enrolled(|_| Ok((200, EMPTY_STATUS.as_bytes().to_vec())));
        let reports = tick(&oi);
        assert!(
            reports.seedling.is_ok() && reports.host.is_ok(),
            "{reports:?}"
        );
        assert_eq!(sources(&canopy), [HOST_SOURCE, SOURCE]);

        let held = stored(&oi);
        let seedling = held.last_reports.seedling.expect("durable");
        let host = held.last_reports.host.expect("durable");
        assert!(seedling.ok && host.ok);
        assert!(
            held.last_contact.is_some(),
            "the tick made its contact durable"
        );
        assert_eq!(last_reports(&oi), stored(&oi).last_reports);

        tick(&oi);
        assert_eq!(canopy.seen().len(), 4, "two reports on each tick");
    }

    // spec: CNR#host-report
    // spec: CNR#report-payload
    #[test]
    fn the_host_report_carries_this_ticks_checks_and_facts_under_bestools_source() {
        let (oi, canopy) = enrolled(|_| Ok((200, EMPTY_STATUS.as_bytes().to_vec())));
        tick(&oi);

        let (_, host) = reports(&canopy)
            .into_iter()
            .find(|(source, _)| source == HOST_SOURCE)
            .expect("a host report");
        let snapshot = oi.state.host.latest();
        assert!(snapshot.checked_at.is_some());
        let checks: Vec<Value> = snapshot
            .checks
            .iter()
            .map(|c| serde_json::to_value(c.to_health_check()).unwrap())
            .collect();
        assert!(!checks.is_empty());
        assert_eq!(
            host,
            json!({
                "source": "alertd",
                "health": [],
                "machine": {
                    "health": checks,
                    "detail": serde_json::to_value(&snapshot.facts).unwrap(),
                },
                "applications": {},
            })
        );
    }

    // spec: CNR#report-schedule
    // spec: CNR#report-outcome
    // spec: CNR#report-failure-fault
    #[test]
    fn a_seedling_report_that_cannot_be_put_together_leaves_the_host_report_to_go_out() {
        let (oi, canopy) = enrolled(|_| Ok((200, EMPTY_STATUS.as_bytes().to_vec())));
        oi.state
            .db
            .call(|db| db.conn.execute_batch("DROP TABLE canopy_apps;").unwrap());

        let reports = tick(&oi);
        assert!(reports.seedling.is_err(), "{reports:?}");
        assert!(reports.host.is_ok(), "{reports:?}");
        assert_eq!(sources(&canopy), [HOST_SOURCE]);

        let held = stored(&oi);
        assert!(!held.last_reports.seedling.unwrap().ok);
        assert!(held.last_reports.host.unwrap().ok);
        assert_eq!(report_fault_subjects(&oi), ["seedling"]);
    }

    // spec: CNR#report-schedule
    // spec: CNR#report-outcome
    // spec: CNR#report-failure-fault
    // spec: FLT#reporting-faults
    #[test]
    fn each_report_canopy_refuses_files_its_own_fault_and_records_its_own_outcome() {
        for (refused, filed) in [
            (&["seedling"][..], &["seedling"][..]),
            (&["alertd"], &["host"]),
            (&["seedling", "alertd"], &["host", "seedling"]),
        ] {
            let (oi, canopy) = refusing(refused);
            let reports = tick(&oi);
            assert_eq!(sources(&canopy), [HOST_SOURCE, SOURCE], "both went out");
            assert_eq!(reports.seedling.is_err(), refused.contains(&"seedling"));
            assert_eq!(reports.host.is_err(), refused.contains(&"alertd"));
            assert_eq!(report_fault_subjects(&oi), filed);

            let held = stored(&oi);
            let seedling = held.last_reports.seedling.unwrap();
            let host = held.last_reports.host.unwrap();
            assert_eq!(seedling.ok, !refused.contains(&"seedling"));
            assert_eq!(host.ok, !refused.contains(&"alertd"));
            for outcome in [seedling, host].iter().filter(|o| !o.ok) {
                assert!(outcome.error.as_deref().unwrap().contains("500"));
            }
        }
    }

    // spec: CNR#report-failure-fault
    // spec: CNR#report-outcome
    #[test]
    fn a_report_canopy_answers_with_an_error_files_the_fault_once_with_the_latest_failure() {
        let (oi, _) = enrolled(|_| Ok((500, br#"{"title":"database down"}"#.to_vec())));
        for _ in 0..3 {
            let reports = tick(&oi);
            assert!(reports.seedling.is_err() && reports.host.is_err());
        }
        let filed = oi
            .state
            .db
            .call(|db| faults::list_active_faults(db, None).unwrap());
        let report_faults: Vec<_> = filed
            .iter()
            .filter(|f| f.kind == REPORT_FAILED_FAULT)
            .collect();
        assert_eq!(report_faults.len(), 2, "one condition per kind, one fault");
        assert!(report_faults.iter().all(|f| f.description.contains("500")));

        let last = last_reports(&oi);
        for outcome in [last.seedling, last.host] {
            let outcome = outcome.expect("an attempt was recorded");
            assert!(!outcome.ok);
            assert!(outcome.error.is_some());
        }

        // A deregistration clears both.
        oi.block_on(oi.state.canopy.unenrol()).unwrap();
        assert!(report_fault_subjects(&oi).is_empty());
    }

    // spec: CNR#report-failure-fault
    #[test]
    fn a_report_that_reaches_no_one_is_left_to_the_unreachable_fault() {
        let (oi, _) = enrolled(|_| Err("connection refused".into()));
        let reports = tick(&oi);
        assert!(reports.seedling.is_err() && reports.host.is_err());
        assert!(
            report_fault_subjects(&oi).is_empty(),
            "no contact is not a report failure"
        );
        let last = last_reports(&oi);
        assert!(
            !last.seedling.unwrap().ok && !last.host.unwrap().ok,
            "but the outcomes say so"
        );
    }

    // spec: CNR#report-failure-fault
    // spec: FLT#reporting-faults
    #[test]
    fn a_later_report_that_succeeds_clears_its_own_kinds_fault_only() {
        let refused = Arc::new(parking_lot::Mutex::new(vec!["seedling", "alertd"]));
        let answers = Arc::clone(&refused);
        let canopy = FakeCanopy::answering_requests(move |_, body| {
            if answers.lock().contains(&source_of(body).as_str()) {
                Ok((500, b"{}".to_vec()))
            } else {
                Ok((200, EMPTY_STATUS.as_bytes().to_vec()))
            }
        });
        let oi = TestOi::with_canopy(Arc::clone(&canopy) as _, FakeEnroller::answering([]));
        oi.block_on(
            oi.state
                .canopy
                .import_registration_for_tests(registration(SERVER)),
        );

        tick(&oi);
        assert_eq!(report_fault_subjects(&oi), ["host", "seedling"]);

        *refused.lock() = vec!["seedling"];
        tick(&oi);
        assert_eq!(report_fault_subjects(&oi), ["seedling"]);

        *refused.lock() = vec![];
        tick(&oi);
        assert!(report_fault_subjects(&oi).is_empty());
    }

    /// The stub host, except that its `memory` check waits for the
    /// certificate step to file its fault, and passes only if it sees it
    /// within a bound shorter than the check's own limit.
    struct AwaitingCertificates(Arc<std::sync::OnceLock<crate::runtime::db::DbHandle>>);

    impl HostSource for AwaitingCertificates {
        fn check(&self, check: HostCheck) -> BoxFuture<'static, Check> {
            if check != HostCheck::Memory {
                return StubHostSource.check(check);
            }
            let db = Arc::clone(&self.0);
            async move {
                let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
                while tokio::time::Instant::now() < deadline {
                    let filed = db.get().is_some_and(|db| {
                        db.call(|db| faults::any_active_fault_of_kind(db, certificates::FAULT_KIND))
                            .unwrap()
                    });
                    if filed {
                        return Check::pass(check.name(), "the certificate step ran first");
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Check::skip(
                    check.name(),
                    "the certificate step had not run",
                    "the certificate step had not run",
                )
            }
            .boxed()
        }

        fn btrfs(&self) -> BoxFuture<'static, Result<Vec<btrfs::Filesystem>, Check>> {
            StubHostSource.btrfs()
        }

        fn machine_facts(&self) -> BoxFuture<'static, HostFacts> {
            StubHostSource.machine_facts()
        }

        fn munin(&self) -> BoxFuture<'static, Result<bool, String>> {
            StubHostSource.munin()
        }

        fn local_addresses(&self) -> BoxFuture<'static, Result<Vec<IpAddr>, String>> {
            StubHostSource.local_addresses()
        }

        fn public_ipv4(&self) -> BoxFuture<'static, Result<Ipv4Addr, String>> {
            StubHostSource.public_ipv4()
        }

        fn public_ipv6(&self) -> BoxFuture<'static, Result<Ipv6Addr, String>> {
            StubHostSource.public_ipv6()
        }
    }

    // spec: CNR#report-response
    // spec: TCAN#faults
    // The certificate step follows the Seedling report alone, so it does not
    // wait behind the host checks.
    #[test]
    fn the_certificate_step_does_not_wait_on_the_host_checks() {
        let db = Arc::new(std::sync::OnceLock::new());
        let oi = TestOi::with_host_source(Arc::new(AwaitingCertificates(Arc::clone(&db))));
        let _ = db.set(oi.state.db.clone());
        oi.call(
            "/apps/create",
            json!({ "app": "shop", "script": r#"
                let web = app.service("web", 80).exported().http();
                web.ingress("shop.example.com", 443).tls(Terminate.Https, Output.Http1);
                app.deployment("web").image("docker.io/library/nginx:1.29").http(80, web.route("/"));
            "# }),
        )
        .unwrap();
        oi.install("shop");
        oi.call(
            "/tls/policies/set",
            json!({ "hostname": "shop.example.com", "strategy": "canopy" }),
        )
        .unwrap();

        tick(&oi);
        let snapshot = oi.state.host.latest();
        let memory = snapshot
            .checks
            .iter()
            .find(|c| c.name == HostCheck::Memory.name())
            .unwrap();
        assert_eq!(memory.summary, "the certificate step ran first");
    }

    const REPORTING_SCRIPT: &str = r#"
        app.canopy_type("tamanu-central");
        app.deployment("web").image("docker.io/library/nginx:1.30").reports_checks();
        app.deployment("database").image("docker.io/library/postgres:17").canopy_type("postgres");
    "#;

    fn register_reporting_app(oi: &TestOi) {
        oi.call(
            "/apps/create",
            json!({ "app": "central", "script": REPORTING_SCRIPT }),
        )
        .expect("register the app");
    }

    fn put_report(oi: &TestOi, accepted: &str, valid_for: u32, checks: Vec<(&str, &str)>) {
        use crate::runtime::metadata::{
            callers::PodKey,
            check_reports::{ReportedCheck, store},
        };
        let checks: Vec<ReportedCheck> = checks
            .into_iter()
            .map(|(source, name)| ReportedCheck {
                source: source.to_owned(),
                check: name.to_owned(),
                result: Some(bestool_canopy::schema::CheckResult::Passed),
                instances: None,
                detail: Default::default(),
            })
            .collect();
        let accepted = accepted.parse().unwrap();
        oi.state.db.call(move |db| {
            store::record(
                db,
                "central",
                &store::StoredReport {
                    pod: PodKey {
                        kind: crate::defs::resource::ResourceKind::Deployment,
                        name: "web".to_owned(),
                        anonymous: false,
                    },
                    accepted_at: accepted,
                    valid_for,
                    checks,
                },
            )
            .unwrap();
        });
    }

    // spec: CNR#reported-checks
    // spec: CNR#source-reports
    #[test]
    fn reported_checks_ride_the_host_report_and_other_sources_get_reports_of_their_own() {
        let (oi, canopy) = enrolled(|_| Ok((200, EMPTY_STATUS.as_bytes().to_vec())));
        register_reporting_app(&oi);
        let now = Timestamp::now().to_string();
        put_report(
            &oi,
            &now,
            600,
            vec![("alertd", "tamanu-central:sync"), ("extra", "postgres:wal")],
        );
        let reports_sent = tick(&oi);
        assert!(reports_sent.sources["extra"].is_ok(), "{reports_sent:?}");

        assert_eq!(sources(&canopy), ["alertd", "extra", "seedling"]);
        let sent = reports(&canopy);
        let body = |source: &str| sent.iter().find(|(s, _)| s == source).unwrap().1.clone();
        let host = body("alertd");
        assert_eq!(
            host["applications"]["central"]["health"][0]["check"],
            "sync"
        );
        assert_eq!(
            host["applications"]["central/postgres"]["health"],
            json!([])
        );
        let extra = body("extra");
        assert_eq!(extra["health"], json!([]));
        assert_eq!(extra["machine"], json!({ "health": [], "detail": {} }));
        assert_eq!(
            extra["applications"]["central/postgres"]["type"],
            "postgres"
        );
        assert_eq!(
            extra["applications"].as_object().unwrap().len(),
            1,
            "only the applications its checks concern"
        );
        assert!(body("seedling")["applications"]["central"]["health"][0]["check"] == "health/app");
        assert!(
            !body("seedling")["applications"]["central"]["health"]
                .to_string()
                .contains("sync"),
            "reported checks do not enter the Seedling report"
        );
        assert!(last_reports(&oi).sources["extra"].ok);
    }

    // spec: META#report-lifetime
    #[test]
    fn an_unenrolled_tick_discards_the_expired_report_of_a_pod_no_longer_declaring() {
        let oi = TestOi::new();
        oi.call(
            "/apps/create",
            json!({ "app": "central", "script": r#"app.canopy_type("tamanu-central");
                app.deployment("web").image("docker.io/library/nginx:1.30");"# }),
        )
        .expect("register the app");
        put_report(
            &oi,
            "2026-01-01T00:00:00Z",
            60,
            vec![("alertd", "tamanu-central:sync")],
        );
        tick(&oi);
        let left = oi
            .state
            .db
            .call(|db| crate::runtime::metadata::check_reports::store::list_all(db, None))
            .unwrap();
        assert!(left.is_empty(), "{left:?}");
    }

    // spec: CNR#report-outcome
    #[test]
    fn a_source_reports_outcome_is_durable_and_goes_once_no_report_is_due_for_it() {
        let (oi, _canopy) = enrolled(|_| Ok((200, EMPTY_STATUS.as_bytes().to_vec())));
        register_reporting_app(&oi);
        let now = Timestamp::now().to_string();
        put_report(&oi, &now, 600, vec![("extra", "tamanu-central:one")]);
        tick(&oi);
        assert!(stored(&oi).last_reports.sources["extra"].ok);

        put_report(&oi, &now, 600, vec![("alertd", "tamanu-central:one")]);
        tick(&oi);
        assert!(last_reports(&oi).sources.is_empty());
        assert!(stored(&oi).last_reports.sources.is_empty());
    }

    // spec: CNR#report-failure-fault
    #[test]
    fn a_source_report_canopy_refuses_files_its_own_fault_and_clears_it_when_no_longer_due() {
        let (oi, _canopy) = refusing(&["extra"]);
        register_reporting_app(&oi);
        let now = Timestamp::now().to_string();
        put_report(&oi, &now, 600, vec![("extra", "tamanu-central:one")]);
        let ticked = tick(&oi);
        assert!(ticked.sources["extra"].is_err());
        assert_eq!(report_fault_subjects(&oi), ["source/extra"]);
        assert!(!last_reports(&oi).sources["extra"].ok);

        put_report(&oi, &now, 600, vec![]);
        tick(&oi);
        assert!(report_fault_subjects(&oi).is_empty());
    }

    // spec: CNR#reported-checks
    #[test]
    fn reports_that_cannot_be_read_send_the_host_report_without_applications_and_no_source_report()
    {
        let (oi, canopy) = enrolled(|_| Ok((200, EMPTY_STATUS.as_bytes().to_vec())));
        register_reporting_app(&oi);
        let now = Timestamp::now().to_string();
        put_report(&oi, &now, 600, vec![("extra", "tamanu-central:one")]);
        oi.state.db.call(|db| {
            db.conn
                .execute("UPDATE check_reports SET checks = 'not json'", [])
                .unwrap();
        });
        tick(&oi);

        assert_eq!(sources(&canopy), ["alertd", "seedling"]);
        let host = reports(&canopy)
            .into_iter()
            .find(|(s, _)| s == "alertd")
            .unwrap()
            .1;
        assert!(host.get("applications").is_none());
        assert!(active_kinds(&oi).contains(&CHECK_REPORTS_UNREADABLE_FAULT.to_owned()));

        oi.state.db.call(|db| {
            db.conn.execute("DELETE FROM check_reports", []).unwrap();
        });
        tick(&oi);
        assert!(!active_kinds(&oi).contains(&CHECK_REPORTS_UNREADABLE_FAULT.to_owned()));
    }

    // spec: CNPY#not-enrolled-fault
    #[test]
    fn the_tick_faults_each_relying_app_while_not_enrolled() {
        let oi = TestOi::new();
        oi.call(
            "/apps/create",
            json!({ "app": "central", "script": "app.canopy_type(\"tamanu-central\");" }),
        )
        .unwrap();
        tick(&oi);
        assert_eq!(active_kinds(&oi), [not_enrolled::FAULT_KIND]);
    }

    // spec: CNPY#unreadable-registration
    #[test]
    fn neither_enrolment_fault_moves_while_the_registration_cannot_be_read() {
        let (oi, canopy) = enrolled(|_| Ok((200, EMPTY_STATUS.as_bytes().to_vec())));
        oi.call(
            "/apps/create",
            json!({ "app": "central", "script": "app.canopy_type(\"tamanu-central\");" }),
        )
        .unwrap();
        oi.state.db.call(|db| {
            faults::file_once(
                db,
                &FaultKey::app_wide(&seedling_app(), unreachable::FAULT_KIND),
                &FaultMeta::default(),
                "filed before the registration became unreadable",
            )
            .unwrap();
            db.conn
                .execute(
                    "UPDATE canopy_registration SET device_key_ciphertext = x'00'",
                    [],
                )
                .unwrap();
        });
        oi.block_on(oi.state.canopy.reload_for_tests());

        tick(&oi);
        let mut kinds = active_kinds(&oi);
        kinds.sort();
        assert_eq!(
            kinds,
            [registration::UNREADABLE_FAULT, unreachable::FAULT_KIND,],
            "the unreachable fault is neither cleared nor joined by a not-enrolled one"
        );
        assert!(canopy.seen().is_empty(), "and nothing is asked of Canopy");
    }

    use link::Standing as Link;
}
