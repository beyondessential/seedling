//! Telling neighbours which nodes can be reached through this one, and hearing
//! the same from them.

use std::{io, time::Duration};

use noq::{SendStream, WriteError};
use tokio::time::Instant;
use tracing::debug;

use super::{
    Connection, Inner,
    refusing::{Again, Why},
    relaying,
    streams::{Reader, kind, refuse},
};
use crate::{
    cbor,
    relaying::{
        routes::Told,
        wire::{Change, MAX_CHANGE},
    },
};

/// How long to gather changes for, so that several made together go together.
// spec: MWIR#routes
const GATHER_FOR: Duration = Duration::from_secs(1);

impl Inner {
    /// Tell the other end of a connection which nodes it can reach through this
    /// one, for as long as the connection is open.
    // spec: MWIR#routes
    pub(super) async fn tell_routes(&self, connection: &Connection) {
        if let Err(error) = self.try_tell_routes(connection).await {
            debug!(peer = %connection.peer(), "stopped telling of routes: {error}");
        }
    }

    async fn try_tell_routes(&self, connection: &Connection) -> io::Result<()> {
        if !connection.trusted().await {
            return Ok(());
        }
        let mut known = self.relaying.known.subscribe();
        let mut open: Option<(SendStream, Told)> = None;
        let mut again = Again::new();
        let mut gathering = None;
        loop {
            let now = known.borrow_and_update().clone();
            if open.is_none() && now.own_cost.is_some() {
                again.wait().await;
                let stream = connection.open(kind::ROUTES).await?;
                again.opened();
                open = Some((stream, Told::default()));
                // The whole table is to be told, with nothing to wait for.
                gathering = Some(Instant::now() - GATHER_FOR);
                continue;
            }
            let Some((stream, told)) = &mut open else {
                if known.changed().await.is_err() {
                    return Ok(());
                }
                continue;
            };
            let routes = match now.own_cost {
                Some(_) => now.paths.to_tell(connection.peer(), connection.peer_type()),
                None => Default::default(),
            };
            let change = told.change_to(now.own_cost, &routes);
            if change.is_empty() {
                gathering = None;
            } else {
                let since = *gathering.get_or_insert_with(Instant::now);
                if !change.gone.is_empty() || since.elapsed() >= GATHER_FOR {
                    gathering = None;
                    let written = async {
                        for map in change.encode() {
                            stream.write_all(&map).await?;
                        }
                        Ok(())
                    };
                    match written.await {
                        Ok(()) => told.note(&change),
                        // The other end has forgotten what came on it.
                        Err(WriteError::Stopped(_)) => {
                            open = None;
                            again.refused();
                            continue;
                        }
                        Err(error) => return Err(error.into()),
                    }
                }
            }
            let until = gathering.map(|since: Instant| since + GATHER_FOR);
            tokio::select! {
                changed = known.changed() => if changed.is_err() {
                    return Ok(());
                },
                () = tokio::time::sleep_until(until.unwrap_or_else(Instant::now)),
                    if until.is_some() => {}
                // spec: MWIR#streams
                stopped = stream.stopped() => {
                    stopped?;
                    open = None;
                    again.refused();
                }
            }
        }
    }

    /// Take in what the other end of a connection says it can reach.
    // spec: MWIR#routes
    pub(super) async fn hear_routes(&self, connection: &Connection, mut stream: Reader) {
        if !connection.trusted().await {
            return refuse(stream, Why::Other);
        }
        let peer = connection.peer();
        let mut begun = None;
        let why = loop {
            let map = match cbor::read_item(&mut stream, MAX_CHANGE).await {
                Ok(Some(map)) => map,
                Ok(None) => break Why::Other,
                Err(error) => break Why::of(&error),
            };
            // spec: MCON#open-connections
            if connection.was_closed_here() {
                return;
            }
            let Ok(change) = Change::decode(&map) else {
                break Why::Undecodable;
            };
            let number = match (begun, change.relay_cost) {
                (Some(number), _) => number,
                (None, Some(cost)) => {
                    let open = relaying::open_numbers(&self.changing.lock().unwrap());
                    self.relaying.table(|table| {
                        table.begin(peer, connection.number(), cost, |of| open.contains(&of))
                    })
                }
                (None, None) => break Why::Undecodable,
            };
            begun = Some(number);
            let taken = (self.relaying).table(|table| table.take(peer, number, change));
            if taken.is_err() {
                break Why::Other;
            }
            self.relaying.told.send_replace(());
        };
        // What was said is kept, or not, with the rest when a connection ends.
        if !connection.is_closed() {
            debug!(%peer, "refused the rest of a stream of routes");
            if let Some(number) = begun {
                self.relaying.table(|table| table.forget(peer, number));
                self.relaying.told.send_replace(());
            }
        }
        refuse(stream, why);
    }
}
