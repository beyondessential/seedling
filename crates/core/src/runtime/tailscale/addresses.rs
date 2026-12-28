//! The host's own addresses on its tailnet, which tell the interface that is
//! the tailnet's from the rest.

use std::{collections::BTreeSet, net::IpAddr};

use rusqlite::types::Type;
use tracing::{info, warn};

use super::StatusPayload;
use crate::runtime::db::{Db, DbHandle};

/// The addresses that a status reports, or nothing where it doesn't tell what
/// they are.
// spec: LINUX#tailnet-interface
fn reported(status: &StatusPayload) -> Option<BTreeSet<IpAddr>> {
    match status.backend_state.as_deref() {
        // It reports none yet, whichever it has.
        None | Some("" | "NoState" | "Starting") => return None,
        Some(_) => {}
    }
    // One with no addresses has a null here.
    let addresses = status.addresses.as_ref()?.as_deref().unwrap_or_default();
    addresses
        .iter()
        .map(|address| {
            address
                .parse()
                .inspect_err(|_| warn!(address, "tailscale: reported something that is no address"))
                .ok()
        })
        .collect()
}

/// Keep the addresses that a status reports in place of those before. A status
/// that doesn't tell leaves them as they are.
// spec: LINUX#tailnet-interface
pub(super) fn keep(db: &DbHandle, status: &StatusPayload) {
    let Some(reported) = reported(status) else {
        return;
    };
    db.call(move |db| match replace(db, &reported) {
        Ok(true) => info!(?reported, "tailscale: this host's addresses have changed"),
        Ok(false) => {}
        Err(error) => warn!(%error, "tailscale: could not save this host's addresses"),
    });
}

/// The addresses last reported, of which there are none where there never were.
// spec: LINUX#tailnet-interface
pub fn last(db: &Db) -> rusqlite::Result<BTreeSet<IpAddr>> {
    let mut kept = db.conn.prepare("SELECT address FROM tailnet_addresses")?;
    let kept = kept.query_map([], |row| {
        let address: String = row.get(0)?;
        address
            .parse()
            .map_err(|e| rusqlite::Error::FromSqlConversionFailure(0, Type::Text, Box::new(e)))
    })?;
    kept.collect()
}

/// Have these be the addresses last reported, and say whether that changes
/// anything.
pub(crate) fn replace(db: &Db, addresses: &BTreeSet<IpAddr>) -> rusqlite::Result<bool> {
    // Whatever can't be read is replaced too.
    if last(db).is_ok_and(|kept| kept == *addresses) {
        return Ok(false);
    }
    let change = db.conn.unchecked_transaction()?;
    change.execute("DELETE FROM tailnet_addresses", [])?;
    for address in addresses {
        change.execute(
            "INSERT INTO tailnet_addresses (address) VALUES (?1)",
            [address.to_string()],
        )?;
    }
    change.commit()?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn after(db: &DbHandle, status: serde_json::Value) -> Vec<String> {
        keep(db, &serde_json::from_value(status).unwrap());
        let last = db.call(last).unwrap();
        last.iter().map(IpAddr::to_string).collect()
    }

    // spec: LINUX#tailnet-interface
    #[test]
    fn the_last_addresses_stand_until_others_or_none_are_reported() {
        let db = DbHandle::open_in_memory().unwrap();
        assert!(db.call(last).unwrap().is_empty());

        // The rest of the identity, which the site ingress needs, may be missing.
        let both = ["100.64.0.9", "fd7a:115c:a1e0::9"];
        let running = json!({ "BackendState": "Running", "TailscaleIPs": both });
        assert_eq!(after(&db, running), both);

        for untold in [
            json!({}),
            json!({ "TailscaleIPs": ["100.64.0.7"] }),
            json!({ "BackendState": "NoState", "TailscaleIPs": null }),
            json!({ "BackendState": "Starting", "TailscaleIPs": null }),
            json!({ "BackendState": "Running" }),
            json!({ "BackendState": "Running", "TailscaleIPs": ["what"] }),
        ] {
            assert_eq!(after(&db, untold), both);
        }

        let moved = json!({ "BackendState": "Running", "TailscaleIPs": ["100.64.0.7"] });
        assert_eq!(after(&db, moved), ["100.64.0.7"]);
        let logged_out = json!({ "BackendState": "NeedsLogin", "TailscaleIPs": null });
        assert!(after(&db, logged_out).is_empty());
    }

    // spec: LINUX#tailnet-interface
    #[test]
    fn an_address_that_cannot_be_read_is_not_taken_for_none() {
        let db = DbHandle::open_in_memory().unwrap();
        db.call(|db| {
            let spoil = "INSERT INTO tailnet_addresses (address) VALUES ('what')";
            db.conn.execute(spoil, []).unwrap();
            assert!(last(db).is_err());
            // The next report puts it right.
            let reported = ["100.64.0.9".parse().unwrap()].into();
            assert!(replace(db, &reported).unwrap());
            assert_eq!(last(db).unwrap(), reported);
        });
    }
}
