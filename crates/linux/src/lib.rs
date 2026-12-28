//! The Linux platform of the Seedling runtime: the adapters through which the
//! portable runtime in `seedling-core` reaches a Linux host.

mod apparmor;
mod confined;
pub mod connector;
pub mod container_network;
pub mod data_plane;
pub mod fd_store;
pub mod host;
pub mod host_report;
pub mod idmap_probe;
pub mod journal;
pub mod mesh_control;
pub mod mesh_link;
pub mod mesh_networks;
pub mod mesh_unit;
pub mod metrics;
pub mod netinfo;
mod overlay_mount;
pub mod podman;
mod podman_run;
pub mod systemd;
pub mod tayga;
pub mod tpm;
pub mod userdb;
pub mod volume_storage;
