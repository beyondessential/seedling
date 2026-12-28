//! Reading the zones each DNS provider holds, which decide whether DNS-01 can
//! be used for a hostname.

use std::{sync::Arc, time::Duration};

use seedling_protocol::names::AppName;
use tokio::{sync::Notify, task::JoinSet, time::Instant};

use super::Coordinator;
use crate::runtime::{
    canopy::tidy,
    db::Db,
    faults::{self, FaultKey, FaultMeta},
    tls::{DnsProviderEntry, store},
};

/// The fault held for a DNS provider whose zones cannot be read.
// spec: FLT#certificate-faults
const UNREADABLE: &str = "dns_provider_unreadable";

/// How often every provider's zones are read again.
const INTERVAL: Duration = Duration::from_secs(3600);

/// How long one read may take. With [`RETRY`], the next one starts within the
/// five minutes the spec allows after a failure.
const TIMEOUT: Duration = Duration::from_secs(45);

/// How long after a failed read the next one starts.
const RETRY: Duration = Duration::from_secs(4 * 60);

fn key(provider: &str) -> FaultKey {
    FaultKey::new(&AppName::system(), UNREADABLE, provider)
}

/// Delete a DNS provider, and clear the fault held for it.
// spec: FLT#certificate-faults
pub fn delete_provider(db: &Db, name: &str) -> rusqlite::Result<bool> {
    db.atomically(|db| {
        let deleted = store::delete_dns_provider(db, name)?;
        if deleted {
            faults::clear_fault_by_key(db, &key(name))?;
        }
        Ok(deleted)
    })
}

impl Coordinator {
    /// Have the zones of every DNS provider read now rather than when next due.
    // spec: TLS#dns-providers
    pub fn read_zones_soon(&self) {
        self.zones_wanted.notify_one();
    }

    /// Read every DNS provider's zones now, when asked to, and as they fall due.
    /// `changed` is notified when what a provider holds may have changed.
    // spec: TLS#dns-providers
    pub fn spawn_zone_reader(
        self: &Arc<Self>,
        changed: Arc<Notify>,
    ) -> tokio::task::JoinHandle<()> {
        let me = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let wait = if me.read_every_provider(&changed).await {
                    INTERVAL
                } else {
                    RETRY
                };
                let mut due = Instant::now() + wait;
                loop {
                    tokio::select! {
                        () = tokio::time::sleep_until(due) => break,
                        () = me.zones_wanted.notified() => break,
                        // The first failure sets when the next read is due:
                        // later ones must not put it off.
                        () = me.zone_read_failed.notified() => {
                            due = due.min(Instant::now() + RETRY);
                        }
                    }
                }
            }
        })
    }

    /// Returns whether every provider was read.
    pub(super) async fn read_every_provider(self: &Arc<Self>, changed: &Notify) -> bool {
        let providers = match self.db.call(store::list_dns_providers) {
            Ok(providers) => providers,
            Err(e) => {
                tracing::error!(error = %e, "cannot list the DNS providers to read their zones");
                return false;
            }
        };
        let mut reads = JoinSet::new();
        for provider in providers {
            let me = Arc::clone(self);
            reads.spawn(async move { me.read_provider(&provider.name).await });
        }
        let mut all = true;
        while let Some(read) = reads.join_next().await {
            match read {
                Ok(Read::Unchanged | Read::Gone) => {}
                Ok(Read::Changed) => changed.notify_one(),
                Ok(Read::Failed) => all = false,
                Err(e) => {
                    tracing::error!(error = %e, "reading a DNS provider's zones did not complete");
                    all = false;
                }
            }
        }
        all
    }

    /// Read the zones one provider holds, and keep them.
    ///
    /// A failure leaves the zones last read in place, and is held as a fault
    /// until the next read that succeeds.
    pub(super) async fn read_provider(&self, name: &str) -> Read {
        let host = name.to_owned();
        let raw = match self
            .db
            .call(move |db| store::get_dns_provider_raw(db, &host))
        {
            Ok(Some(raw)) => raw,
            Ok(None) => return Read::Gone,
            Err(e) => {
                tracing::error!(provider = name, error = %e, "cannot read a DNS provider's entry");
                return Read::Failed;
            }
        };
        let read_with = raw.config_ciphertext.clone();
        let zones = match self.cipher.decrypt(&raw.config_ciphertext) {
            Ok(config) => {
                let entry = DnsProviderEntry {
                    name: raw.name,
                    kind: raw.kind,
                    config,
                    created_at: raw.created_at,
                    updated_at: raw.updated_at,
                };
                tokio::time::timeout(TIMEOUT, self.authorities.zones(&entry))
                    .await
                    .unwrap_or_else(|_| {
                        Err(format!("no answer within {} seconds", TIMEOUT.as_secs()))
                    })
                    .map_err(tidy)
            }
            Err(e) => Err(format!("its credentials cannot be decrypted: {e}")),
        };
        let provider = name.to_owned();
        let kept = self
            .db
            .call(move |db| db.atomically(|db| keep(db, &provider, &read_with, zones)));
        match kept {
            Ok(Read::Changed) => {
                self.forget_chain_state();
                Read::Changed
            }
            Ok(read) => read,
            Err(e) => {
                tracing::error!(provider = name, error = %e, "cannot keep a DNS provider's zones");
                Read::Failed
            }
        }
    }
}

/// What reading a provider's zones came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Read {
    Unchanged,
    Changed,
    Failed,
    /// The provider is no longer there, or no longer has the credentials it was
    /// read with, whose own read is asked for by what changed them.
    Gone,
}

fn keep(
    db: &Db,
    provider: &str,
    read_with: &[u8],
    zones: Result<Vec<String>, String>,
) -> rusqlite::Result<Read> {
    let current = store::list_dns_providers(db)?
        .into_iter()
        .find(|p| p.name == provider);
    let same_credentials = store::get_dns_provider_raw(db, provider)?
        .is_some_and(|raw| raw.config_ciphertext == read_with);
    let Some(held) = current.filter(|_| same_credentials) else {
        return Ok(Read::Gone);
    };
    match zones {
        Ok(zones) => {
            store::set_dns_provider_zones(db, provider, read_with, &zones)?;
            faults::clear_fault_by_key(db, &key(provider))?;
            Ok(if held.zones.as_ref() == Some(&zones) {
                Read::Unchanged
            } else {
                Read::Changed
            })
        }
        Err(e) => {
            let description =
                format!("the zones DNS provider {provider:?} holds cannot be read: {e}");
            tracing::error!(provider, "{description}");
            faults::file_once(
                db,
                &key(provider),
                &FaultMeta::resource("dns_provider", provider),
                &description,
            )?;
            Ok(Read::Failed)
        }
    }
}
