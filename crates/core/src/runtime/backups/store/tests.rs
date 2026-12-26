use super::*;
use crate::runtime::{backups::OwnType, canopy::seedling_app};

fn db() -> Db {
    Db::open_in_memory().expect("in-memory db")
}

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn ended(outcome: Outcome, when: &str) -> Ended {
    Ended {
        run_id: format!("run-{when}"),
        started_at: at(when),
        ended_at: at(when),
        trigger: Trigger::Canopy,
        outcome,
        snapshot_id: (outcome == Outcome::Success).then(|| "snap".to_owned()),
        snapshot_taken_at: (outcome == Outcome::Success).then(|| at(when)),
        error: (outcome != Outcome::Success).then(|| format!("{outcome:?} at {when}")),
    }
}

/// What is recorded of a run of `source` that ended as `ended`.
fn record(
    db: &Db,
    source: impl Into<BackupSource>,
    ended: &Ended,
) -> rusqlite::Result<SourceRecord> {
    let source = source.into();
    let claim = claim(db, &source)?.expect("the source is one of the host's");
    Ok(record_outcome(db, claim.row, &source, ended)?.expect("the row is there"))
}

fn fault_subjects(db: &Db) -> Vec<String> {
    let mut subjects: Vec<String> = faults::list_active_faults_in_scope(
        db,
        &FaultScope::AppKind(seedling_app(), BACKUP_FAILED.to_owned()),
    )
    .unwrap()
    .into_iter()
    .map(|f| f.subject)
    .collect();
    subjects.sort();
    subjects
}

// spec: BKP#outcome
#[test]
fn nothing_is_stored_of_a_type_that_has_not_run() {
    assert_eq!(
        load(&db(), &OwnType::Logs.into()).unwrap(),
        SourceRecord::default()
    );
}

// spec: BKP#outcome
#[test]
fn the_latest_run_and_the_last_success_are_each_kept() {
    let db = db();
    let success = ended(Outcome::Success, "2026-06-01T12:00:00Z");
    record(&db, OwnType::Logs, &success).unwrap();
    let failure = ended(Outcome::Failure, "2026-06-01T13:00:00Z");
    record(&db, OwnType::Logs, &failure).unwrap();

    let record = load(&db, &OwnType::Logs.into()).unwrap();
    assert_eq!(record.last_run, Some(failure));
    assert_eq!(record.last_success, Some(at("2026-06-01T12:00:00Z")));
    assert_eq!(record.consecutive_failures, 1);
    assert_eq!(record.retry_after, Some(at("2026-06-01T13:01:00Z")));
}

// spec: BKP#starting-a-run
#[test]
fn failures_and_skips_lengthen_the_back_off_and_a_success_resets_it() {
    let db = db();
    let outcomes = [
        (
            Outcome::Failure,
            "2026-06-01T12:00:00Z",
            Some("2026-06-01T12:01:00Z"),
        ),
        (
            Outcome::Skipped,
            "2026-06-01T12:10:00Z",
            Some("2026-06-01T12:12:00Z"),
        ),
        (
            Outcome::Failure,
            "2026-06-01T12:20:00Z",
            Some("2026-06-01T12:24:00Z"),
        ),
        (Outcome::Success, "2026-06-01T12:30:00Z", None),
        (
            Outcome::Failure,
            "2026-06-01T12:40:00Z",
            Some("2026-06-01T12:41:00Z"),
        ),
    ];
    for (outcome, when, retry_after) in outcomes {
        let record = record(&db, OwnType::Config, &ended(outcome, when)).unwrap();
        assert_eq!(
            record.retry_after,
            retry_after.map(at),
            "{outcome:?} at {when}"
        );
        assert_eq!(
            load(&db, &OwnType::Config.into()).unwrap().retry_after,
            record.retry_after
        );
    }
}

// spec: BKP#failure-fault
// spec: FLT#reporting-faults
#[test]
fn a_failure_files_the_fault_for_its_type_a_skip_leaves_it_and_a_success_clears_it() {
    let db = db();
    record(
        &db,
        OwnType::Logs,
        &ended(Outcome::Failure, "2026-06-01T12:00:00Z"),
    )
    .unwrap();
    record(
        &db,
        OwnType::Config,
        &ended(Outcome::Failure, "2026-06-01T12:00:00Z"),
    )
    .unwrap();
    assert_eq!(fault_subjects(&db), ["seedling-config", "seedling-logs"]);

    record(
        &db,
        OwnType::Logs,
        &ended(Outcome::Skipped, "2026-06-01T12:10:00Z"),
    )
    .unwrap();
    assert_eq!(fault_subjects(&db), ["seedling-config", "seedling-logs"]);

    record(
        &db,
        OwnType::Logs,
        &ended(Outcome::Failure, "2026-06-01T12:20:00Z"),
    )
    .unwrap();
    assert_eq!(
        fault_subjects(&db).len(),
        2,
        "a later failure of the type is the same fault"
    );
    let described = faults::list_active_faults_in_scope(
        &db,
        &FaultScope::AppKind(seedling_app(), BACKUP_FAILED.to_owned()),
    )
    .unwrap();
    let logs = described
        .iter()
        .find(|f| f.subject == "seedling-logs")
        .unwrap();
    assert_eq!(logs.description, "Failure at 2026-06-01T12:20:00Z");

    record(
        &db,
        OwnType::Logs,
        &ended(Outcome::Success, "2026-06-01T12:30:00Z"),
    )
    .unwrap();
    assert_eq!(fault_subjects(&db), ["seedling-config"]);
}

// spec: BKP#outcome
#[test]
fn reports_not_sent_are_kept_in_order_and_forgotten_once_sent() {
    let db = db();
    keep_unsent(&db, "run-b", r#"{"b":1}"#).unwrap();
    keep_unsent(&db, "run-a", r#"{"a":1}"#).unwrap();
    keep_unsent(&db, "run-b", r#"{"b":2}"#).unwrap();

    let held = unsent_after(&db, 0, i64::MAX).unwrap();
    assert_eq!(
        held.iter()
            .map(|u| (u.run_id.as_str(), u.report.as_str()))
            .collect::<Vec<_>>(),
        [("run-b", r#"{"b":2}"#), ("run-a", r#"{"a":1}"#)],
        "one report for a run, in the order its first was kept"
    );
    drop_unsent(&db, &held[0].run_id).unwrap();
    assert_eq!(unsent_after(&db, 0, i64::MAX).unwrap().len(), 1);
}

// spec: BKP#configuration-changes
#[test]
fn the_configuration_counts_as_changed_until_a_run_succeeds_under_the_registration() {
    let db = db();
    let state = config_state(&db).unwrap();
    assert!(state.pending("reg-1"), "never backed up");

    mark_config_synced(&db, state.change_seq, "reg-1").unwrap();
    let state = config_state(&db).unwrap();
    assert!(!state.pending("reg-1"));
    assert!(
        state.pending("reg-2"),
        "backed up under another registration"
    );

    db.conn
        .execute("INSERT INTO allowed_registries (registry) VALUES ('r')", [])
        .unwrap();
    assert!(config_state(&db).unwrap().pending("reg-1"), "written since");
}

// spec: BKP#configuration-changes
// spec: BKPM#status
#[test]
fn without_a_registration_it_can_read_the_runtime_says_only_what_it_can_tell() {
    let db = db();
    let state = config_state(&db).unwrap();
    mark_config_synced(&db, state.change_seq, "reg-1").unwrap();
    let state = config_state(&db).unwrap();
    assert_eq!(
        state.pending_while(Held::Nothing),
        Some(true),
        "nothing is backed up under a registration not held"
    );
    assert_eq!(state.pending_while(Held::Unreadable), None);

    db.conn
        .execute("INSERT INTO allowed_registries (registry) VALUES ('r')", [])
        .unwrap();
    assert_eq!(
        config_state(&db).unwrap().pending_while(Held::Unreadable),
        Some(true),
        "written since"
    );
}

// spec: BKP#outcome
// spec: FLT#reporting-faults
#[test]
fn discarding_forgets_what_was_held_and_counts_the_configuration_as_never_backed_up() {
    let db = db();
    record(
        &db,
        OwnType::Logs,
        &ended(Outcome::Failure, "2026-06-01T12:00:00Z"),
    )
    .unwrap();
    keep_unsent(&db, "run", "{}").unwrap();
    mark_config_synced(&db, 0, "reg-1").unwrap();

    discard(&db).unwrap();
    assert_eq!(
        load(&db, &OwnType::Logs.into()).unwrap(),
        SourceRecord::default()
    );
    assert!(unsent_after(&db, 0, i64::MAX).unwrap().is_empty());
    assert!(fault_subjects(&db).is_empty());
    assert!(config_state(&db).unwrap().pending("reg-1"));
}

// spec: BKP#outcome
#[test]
fn kept_reports_are_read_a_page_at_a_time_oldest_first() {
    let db = db();
    for run in ["a", "b", "c"] {
        keep_unsent(&db, run, "{}").unwrap();
    }
    let first = unsent_after(&db, 0, 2).unwrap();
    assert_eq!(
        first.iter().map(|u| u.run_id.as_str()).collect::<Vec<_>>(),
        ["a", "b"]
    );
    let rest = unsent_after(&db, first[1].seq, 2).unwrap();
    assert_eq!(
        rest.iter().map(|u| u.run_id.as_str()).collect::<Vec<_>>(),
        ["c"]
    );
    assert!(unsent_after(&db, rest[0].seq, 2).unwrap().is_empty());
}

// spec: BKP#outcome
#[test]
fn past_the_most_kept_the_oldest_report_is_dropped() {
    let db = db();
    let runs: Vec<String> = (0..MAX_UNSENT).map(|i| format!("run-{i}")).collect();
    for run in &runs {
        assert!(keep_unsent(&db, run, "{}").unwrap().is_empty());
    }
    assert_eq!(keep_unsent(&db, "newest", "{}").unwrap(), ["run-0"]);
    assert_eq!(
        keep_unsent(&db, "newest", r#"{"again":1}"#).unwrap(),
        Vec::<String>::new(),
        "keeping a run's report again adds none"
    );
    let kept: Vec<String> = unsent_after(&db, 0, i64::MAX)
        .unwrap()
        .into_iter()
        .map(|u| u.run_id)
        .collect();
    assert_eq!(kept.len(), usize::try_from(MAX_UNSENT).unwrap());
    assert_eq!(kept.first().map(String::as_str), Some("run-1"));
    assert_eq!(kept.last().map(String::as_str), Some("newest"));
}

// spec: BKP#outcome
#[test]
fn a_sources_reports_drop_only_its_own_oldest() {
    use seedling_protocol::names::AppName;

    let media = |app: &str| BackupSource::App {
        app: AppName::new_unchecked(app),
        backup_type: "media".to_owned(),
    };
    let sources = [
        OwnType::Logs.into(),
        OwnType::Config.into(),
        media("clinic"),
        media("lab"),
    ];
    let db = db();
    let keep = |source: &BackupSource| {
        let run_id = uuid::Uuid::new_v4();
        let report = super::super::runner::failure_report(run_id, source, "no");
        let report = serde_json::to_string(&report).unwrap();
        let run_id = run_id.to_string();
        let dropped = keep_unsent(&db, &run_id, &report).unwrap();
        (run_id, dropped)
    };
    let firsts: Vec<String> = sources
        .iter()
        .map(|source| {
            let (first, dropped) = keep(source);
            assert!(dropped.is_empty());
            first
        })
        .collect();
    keep_unsent(&db, "unreadable", "{").unwrap();
    for _ in 1..MAX_UNSENT {
        for source in &sources {
            assert!(keep(source).1.is_empty(), "each has as many as it may");
        }
    }
    for (source, first) in sources.iter().zip(&firsts) {
        assert_eq!(keep(source).1, std::slice::from_ref(first));
    }
    assert!(is_unsent(&db, "unreadable").unwrap());
    let kept = unsent_after(&db, 0, i64::MAX).unwrap();
    assert_eq!(kept.len(), sources.len() * 100 + 1);
}

// spec: BKP#runs-outliving-their-app-backup
#[test]
fn a_run_whose_row_is_gone_records_and_files_nothing_under_the_one_made_since() {
    let db = db();
    let source = BackupSource::from(OwnType::Logs);
    let earlier = claim(&db, &source).unwrap().unwrap();
    db.conn.execute("DELETE FROM backup_sources", []).unwrap();
    let later = claim(&db, &source).unwrap().unwrap();
    assert_ne!(earlier.row, later.row, "a row's identifier is never reused");

    let failure = ended(Outcome::Failure, "2026-06-01T12:00:00Z");
    assert_eq!(
        record_outcome(&db, earlier.row, &source, &failure).unwrap(),
        None
    );
    assert_eq!(load(&db, &source).unwrap(), SourceRecord::default());
    assert!(fault_subjects(&db).is_empty());
}

// spec: BKP#failure-fault
#[test]
fn only_the_faults_of_app_backups_that_are_gone_are_let_go_of() {
    use seedling_protocol::names::AppName;

    let db = db();
    let clinic = AppName::new_unchecked("clinic");
    let held = BackupSource::App {
        app: clinic.clone(),
        backup_type: "media".to_owned(),
    };
    let gone = BackupSource::App {
        app: clinic.clone(),
        backup_type: "tamanu-files".to_owned(),
    };
    let since_reserved = FaultKey::new(&clinic, BACKUP_FAILED, "bestool-sql-audit-logs");
    // A Postgres cluster's is held against the runtime, under its instance.
    let cluster = FaultKey::new(&seedling_app(), BACKUP_FAILED, "main");
    for key in [held.fault_key(), gone.fault_key(), since_reserved, cluster] {
        faults::file_once(&db, &key, &FaultMeta::default(), "the run failed").unwrap();
    }
    record(
        &db,
        OwnType::Logs,
        &ended(Outcome::Failure, "2026-06-01T12:00:00Z"),
    )
    .unwrap();

    clear_faults_of_gone(&db, &BTreeSet::from([held.clone(), OwnType::Logs.into()])).unwrap();
    let mut active: Vec<(String, String)> =
        faults::list_active_faults_in_scope(&db, &FaultScope::Kind(BACKUP_FAILED.to_owned()))
            .unwrap()
            .into_iter()
            .map(|f| (f.app.to_string(), f.subject))
            .collect();
    active.sort();
    assert_eq!(
        active,
        [
            ("clinic".to_owned(), "media".to_owned()),
            ("seedling".to_owned(), "main".to_owned()),
            ("seedling".to_owned(), "seedling-logs".to_owned()),
        ]
    );
}
