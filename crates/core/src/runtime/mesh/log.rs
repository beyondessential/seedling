//! The runtime's part in keeping the log of the mesh's connections.

use std::time::Duration;

use seedling_protocol::error::OiError;
use tokio::time::timeout;
use tracing::{debug, error, warn};

use super::{
    Mesh,
    control::{
        CONNECTIONS_MARK, CONNECTIONS_UNMARKED, Discards, MarkParams, Taken, Unmarked,
        UnmarkedParams,
    },
    store, unavailable,
};
use crate::runtime::{canopy::link::Standing, faults};

/// How long the mesh process has to read a part of its connection log.
const TO_READ: Duration = Duration::from_secs(60);

impl Mesh {
    /// Entries that no backup is known to hold, numbered above `after`.
    // spec: BKP#connection-log-files
    pub async fn unmarked(&self, after: i64, limit: usize) -> Result<Unmarked, OiError> {
        let params = UnmarkedParams { after, limit };
        let params = serde_json::to_value(params).map_err(OiError::internal)?;
        let asked = self.ask(CONNECTIONS_UNMARKED, params, None);
        let unmarked = timeout(TO_READ, asked).await.map_err(|_| {
            unavailable("the mesh process does not answer about its connection log")
        })??;
        serde_json::from_value(unmarked).map_err(OiError::internal)
    }

    /// Have the mesh process hear soon which entries a backup holds.
    pub fn marks_were_kept(&self) {
        self.changed.notify_one();
    }

    /// Give the mesh process the numbers of the entries that successful backups
    /// hold, keeping them until it has taken them.
    // spec: BKP#connection-log-files
    pub(super) async fn hand_marks_over(&self) {
        let marks = match self.db.call(store::marks) {
            Ok(marks) => marks,
            Err(e) => {
                error!("cannot read which connections are backed up: {e}");
                return;
            }
        };
        for (series, held) in marks {
            let params = MarkParams {
                series,
                held: held.clone(),
            };
            let params = serde_json::to_value(params).unwrap_or_default();
            // The log may be out of use, which has a fault of its own.
            if let Err(e) = self.ask(CONNECTIONS_MARK, params, None).await {
                debug!(
                    "the connection log cannot take what is backed up yet: {}",
                    e.message
                );
                return;
            }
            let taken = self
                .db
                .call(move |db| store::forget_marks(db, series, &held));
            if let Err(e) = taken {
                warn!("cannot forget which connections are backed up: {e}");
            }
        }
    }

    /// Record what the log lost, before the mesh process hears that it has
    /// been.
    // spec: MPRC#connection-log-storage
    pub(super) fn note_discards(&self, discards: Discards) -> Result<Option<Taken>, String> {
        let series = discards.series;
        // spec: BKP#connection-log-files
        let is_backed_up = !matches!(self.canopy.standing(), Standing::NotEnrolled);
        self.records(move |db| {
            db.atomically(|db| {
                let mut taken = store::discards_taken(db)?;
                for discarded in discards.discarded {
                    let this = Taken {
                        series,
                        number: discarded.number,
                    };
                    let is_recorded = taken
                        .is_some_and(|last| last.series == series && last.number >= this.number);
                    if is_recorded {
                        continue;
                    }
                    let (oldest, newest) = (discarded.oldest, discarded.newest);
                    let loss = format!(
                        "the mesh connection log discarded the connections opened between \
                         {oldest} and {newest} for want of space"
                    );
                    warn!("{loss}, and no backup holds them");
                    if is_backed_up {
                        faults::try_record_logs_culled(db, &loss)?;
                    }
                    store::take_discards(db, this)?;
                    taken = Some(this);
                }
                Ok(taken)
            })
        })
    }
}
