// The runtime module is not yet wired to the reconciliation loop binary.
// All items here are production infrastructure, not dead code.
#![allow(dead_code, unused_imports)]

pub mod action_params;
pub mod allocations;
pub mod anonymous_volumes;
pub mod apps;
pub mod audit;
pub mod autonomous_ops;
pub mod backups;
pub mod barrier;
pub mod breakers;
pub mod canopy;
pub mod db;
pub mod definition;
pub mod desired;
pub mod dynamic_cleanup;
pub mod dynamic_teardown;
pub mod event_history;
pub mod external_service_mappings;
pub mod external_volume_mappings;
pub mod faults;
pub mod gates;
pub mod gc;
pub mod generations;
pub mod health;
pub mod history;
pub mod host;
pub mod id_ranges;
pub mod identity;
pub mod images;
pub mod lifecycle;
pub(crate) mod local_socket;
pub mod metadata;
pub mod metrics;
pub mod nat64_prefix;
pub mod operations;
pub mod param_map;
pub mod pod_networks;
pub mod postgres;
pub mod priority;
pub(crate) mod private_files;
pub mod probe;
pub mod redact;
pub mod registries;
pub mod registry;
pub mod restart_gens;
pub mod restarts;
pub mod retry;
pub mod scaling;
pub mod scheduler;
pub mod schedules;
pub mod secrets;
pub mod seeds;
pub mod service_addresses;
pub mod service_ports;
pub mod site_ingress_attachments;
pub mod site_ingresses;
pub mod site_services;
pub mod site_volumes;
pub mod stopped;
pub mod tailscale;
pub mod templates;
pub mod tls;

pub use apps::{AppEntry, AppPhase, AppRegistry, AppStatus, ScriptError, transition_phase};
pub use barrier::oracle::{DbWorldOracle, TestWorldOracle, WorldStateOracle};
pub use barrier::replay::{
    ActionLog, DbActionLog, InMemoryActionLog, OperationResult, run_operation,
};
pub use desired::{
    DesiredResource, DesiredState, OperationProgress, compute, compute_uninstalling,
};
pub use identity::{InstanceId, InstanceVariant, ResourceInstance};
pub use lifecycle::LifecycleState;
pub use registry::{
    DbInstanceRegistry, EphemeralInstanceRegistry, InstanceRegistry, RegistryError,
};
pub use scheduler::{
    ActiveOperation, CycleError, QueuedOperation, RejectReason, ScheduleResult, Scheduler,
    should_back_off,
};
