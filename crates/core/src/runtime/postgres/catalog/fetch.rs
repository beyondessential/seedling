//! Fetching the published catalog: daily, with back-off after a failure, and
//! the `postgres_catalog_fetch_failed` fault after five in a row.
//!
//! Back-off source: [`retry_delay`], doubling from a minute to an hour.
//! Classification: every failure is transient — the network, the publisher,
//! a broken publication and a failed write all mend on their own or by an
//! operator's hand elsewhere — so none ends the loop.
//! Exit: the loop runs until the daemon stops; its only report is the fault,
//! and the log line each failure writes.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use futures_util::future::BoxFuture;
use seedling_protocol::names::AppName;

use super::{published, replace_fetched};
use crate::runtime::{
    db::DbHandle,
    faults::{self, FaultKey, FaultMeta, FaultScope},
};

pub const FAULT_KIND: &str = "postgres_catalog_fetch_failed";

/// Consecutive failures after which the fault is held.
// spec: PGCL#fetching-the-catalog
pub const FAULT_AFTER_FAILURES: u32 = 5;

// spec: PGCL#fetching-the-catalog
const RETRY_BASE: Duration = Duration::from_secs(60);
// spec: PGCL#fetching-the-catalog
const RETRY_CAP: Duration = Duration::from_secs(60 * 60);
/// How long after a successful fetch the next one is made.
// spec: PGCL#fetching-the-catalog
pub const REFRESH: Duration = Duration::from_secs(24 * 60 * 60);

/// How long the whole request may take, body included.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// The wait before the next attempt after `failures` consecutive failures,
/// `failures` being at least one: a minute, doubling with each, to an hour.
// spec: PGCL#fetching-the-catalog
pub fn retry_delay(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(16);
    (RETRY_BASE * 2u32.pow(doublings)).min(RETRY_CAP)
}

/// Where the published catalog's document comes from.
pub trait Source: Send + Sync {
    fn fetch(&self) -> BoxFuture<'_, Result<String, String>>;
}

/// The published catalog, over HTTPS.
///
/// The client is built for each fetch, once a day, so one that cannot be built
/// is a failed fetch like any other, counted towards the fault.
pub struct Http;

impl Source for Http {
    fn fetch(&self) -> BoxFuture<'_, Result<String, String>> {
        Box::pin(async move {
            let client = reqwest::Client::builder()
                .timeout(REQUEST_TIMEOUT)
                .build()
                .map_err(|e| format!("building the HTTP client: {e}"))?;
            let mut response = client
                .get(published::URL)
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(|e| format!("fetching {}: {e}", published::URL))?;
            let mut body = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|e| format!("reading {}: {e}", published::URL))?
            {
                if body.len() + chunk.len() > published::SIZE_LIMIT {
                    return Err(format!(
                        "{} is larger than {} bytes",
                        published::URL,
                        published::SIZE_LIMIT
                    ));
                }
                body.extend_from_slice(&chunk);
            }
            String::from_utf8(body).map_err(|e| format!("{} is not UTF-8: {e}", published::URL))
        })
    }
}

/// Fetch, parse and store the catalog once. Nothing is written unless all
/// three succeed.
// spec: PGCL#fetching-the-catalog
async fn fetch_once(db: &DbHandle, source: &dyn Source) -> Result<usize, String> {
    let document = source.fetch().await?;
    let entries = published::parse(&document)
        .map_err(|e| format!("the published catalog is refused: {e}"))?;
    let count = entries.len();
    let at = jiff::Timestamp::now().to_string();
    db.call(move |db| replace_fetched(db, &entries, &at))
        .map_err(|e| format!("storing the fetched catalog: {e}"))?;
    Ok(count)
}

/// Converge the fault to whether `failure` stands: held with its reason, or
/// cleared. A condition fault, so one left by a run before a restart is
/// cleared by the first success after it.
// spec: FLT#host-faults
fn sync_fault(db: &DbHandle, failure: Option<(u32, String)>) {
    db.call(move |db| {
        let system = AppName::new_unchecked("_system");
        let mut current = BTreeMap::new();
        if let Some((failures, reason)) = failure {
            current.insert(
                FaultKey::app_wide(&system, FAULT_KIND),
                (
                    FaultMeta::default(),
                    format!(
                        "the published Postgres image catalog could not be fetched \
                         {failures} times in a row; the last good copy is still in use: {reason}"
                    ),
                ),
            );
        }
        if let Err(e) = faults::sync_faults(
            db,
            &FaultScope::AppKind(system, FAULT_KIND.to_owned()),
            &current,
        ) {
            tracing::error!("converging the {FAULT_KIND} fault: {e}");
        }
    });
}

/// How long to wait before the first fetch: none where the catalog was never
/// fetched, or its last fetch is a day old, otherwise the rest of the day.
fn first_wait(db: &DbHandle) -> Duration {
    let last = db.call(super::last_fetched);
    match last {
        Ok(Some(at)) => {
            let age = jiff::Timestamp::now().duration_since(at);
            let age = Duration::try_from(age).unwrap_or(Duration::ZERO);
            REFRESH.saturating_sub(age)
        }
        Ok(None) => Duration::ZERO,
        Err(e) => {
            tracing::warn!("reading when the Postgres catalog was last fetched, fetching now: {e}");
            Duration::ZERO
        }
    }
}

/// Keep the catalog fetched, for as long as the daemon runs.
// spec: PGCL#fetching-the-catalog
pub async fn keep_fetching(db: DbHandle, source: Arc<dyn Source>) {
    tokio::time::sleep(first_wait(&db)).await;
    let mut failures: u32 = 0;
    loop {
        let wait = match fetch_once(&db, source.as_ref()).await {
            Ok(count) => {
                tracing::info!(entries = count, "fetched the Postgres image catalog");
                failures = 0;
                sync_fault(&db, None);
                REFRESH
            }
            Err(reason) => {
                failures = failures.saturating_add(1);
                tracing::warn!(
                    failures,
                    "fetching the Postgres image catalog failed: {reason}"
                );
                if failures >= FAULT_AFTER_FAILURES {
                    tracing::error!(
                        failures,
                        "the Postgres image catalog has failed to fetch {failures} times in a row"
                    );
                    sync_fault(&db, Some((failures, reason)));
                }
                retry_delay(failures)
            }
        };
        tokio::time::sleep(wait).await;
    }
}

#[cfg(test)]
mod tests;
