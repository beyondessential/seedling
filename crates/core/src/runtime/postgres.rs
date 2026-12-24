//! Postgres clusters: the PostgreSQL servers the runtime runs on a host for
//! apps' Postgres databases.
//!
//! A cluster's workloads run as a registered app under the cluster's key,
//! `_postgres/<name>`, so the reconciler, crash-loop detection, restart records,
//! faults, priority and metrics take it as they take an app. What makes that
//! app a cluster is its row in `postgres_clusters`, never the shape of its key.

pub mod admin;
pub mod catalog;
pub mod clusters;
pub mod databases;
pub mod declarations;
pub mod definition;
pub mod extensions;
pub mod hba;
pub mod held;
pub mod holding;
pub mod image;
pub mod mappings;
pub mod names;
pub mod paths;
pub mod probe;
pub mod readiness;
pub mod running;
pub mod settings;
pub mod state;
pub mod tuner;
pub mod tuning;

#[cfg(test)]
pub(crate) mod testing;
