use std::{
    collections::HashMap,
    io::{self, Read},
    net::Ipv6Addr,
    os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd},
    path::{Path, PathBuf},
    pin::Pin,
    task::{Context, Poll},
    time::SystemTime,
};

use ipnet::Ipv6Net;
use podman_rest_client::{
    Config, PodmanRestClient,
    v5::{
        models::{NetworkCreateLibpod, StoreInfo, Subnet, VolumeCreateOptions},
        params::{
            ContainerDeleteLibpod, ContainerListLibpod, ImageDeleteLibpod, ImagePullLibpod,
            NetworkDeleteLibpod, VolumeDeleteLibpod,
        },
    },
};
use rustix::{
    fs::{self, FileType, Mode, OFlags, ResolveFlags},
    io::Errno,
};
use seedling_core::system::{
    BoxError, BoxFuture, ContainerRuntime,
    translate::container::podman_args,
    types::{
        Confinement, ContainerFilter, ContainerHealth, ContainerSpec, ContainerState,
        ContainerStatus, ContainerSummary, ExecHandle, ExecOutput, ID_RANGE_LABEL, ImageSummary,
        ImageUserFiles, NetworkSummary, SPEC_HASH_LABEL, VERSION_LABEL,
    },
    volume_store::VolumeOwner,
};
use snafu::{IntoError, Snafu};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf, unix::AsyncFd},
    process::Command,
};

/// The network option setting netavark's own isolation between bridge
/// networks, which is on (`strict`) when the option is absent.
const ISOLATE_OPTION: &str = "isolate";
const ISOLATION_OFF: &str = "false";

/// Label marking a container created only to read its image's files, which is
/// never started. One found outside a probe was left by a probe that did not
/// finish.
const IMAGE_PROBE_LABEL: &str = "seedling.image-probe";

/// The largest image user or group database read. A larger one is not read,
/// leaving its image's user undetermined.
const MAX_USER_DATABASE: u64 = 4 << 20;

/// Whether netavark isolates a network with these options from other bridge
/// networks. Any value but the one Seedling sets counts as isolating, so a
/// network with one is replaced rather than kept.
fn runtime_isolates(options: Option<&HashMap<String, String>>) -> bool {
    options
        .and_then(|o| o.get(ISOLATE_OPTION))
        .map(String::as_str)
        != Some(ISOLATION_OFF)
}

// ---------------------------------------------------------------------------
// Error type
// ---------------------------------------------------------------------------

#[derive(Debug, Snafu)]
pub enum PodmanError {
    #[snafu(display("podman API error: {source}"))]
    Api {
        source: Box<dyn std::error::Error + Send + Sync + 'static>,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("unexpected response from podman: {message}"))]
    Protocol {
        message: String,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("image pull failed: {message}"))]
    Pull {
        message: String,
        backtrace: snafu::Backtrace,
    },
}

// ---------------------------------------------------------------------------
// PodmanRuntime
// ---------------------------------------------------------------------------

pub struct PodmanRuntime {
    client: PodmanRestClient,
    /// Held through each image probe, so a probe removes only the probe
    /// containers others left, never one in use.
    probe_lock: tokio::sync::Mutex<()>,
}

/// Whether a `repo_tags` entry is podman's placeholder for "untagged".
///
/// Different podman and libpod versions spell it `<none>:<none>`, a bare
/// `<none>`, or `<none>` in one half. Only the first was filtered, so the
/// others reached callers as real tags.
fn is_untagged_sentinel(tag: &str) -> bool {
    const NONE: &str = "<none>";
    if tag == NONE || tag == "<none>:<none>" {
        return true;
    }
    match tag.rsplit_once(':') {
        Some((name, version)) => name == NONE || version == NONE,
        None => false,
    }
}

impl PodmanRuntime {
    pub async fn new() -> Result<Self, PodmanError> {
        let client = PodmanRestClient::new(Config {
            // spec: LINUX#host-facilities
            uri: "unix:///run/podman/podman.sock".to_string(),
            identity_file: None,
        })
        .await
        .map_err(|e| PodmanError::Api {
            source: Box::new(e),
            backtrace: std::backtrace::Backtrace::capture(),
        })?;

        Ok(Self {
            client,
            probe_lock: tokio::sync::Mutex::new(()),
        })
    }

    /// The directories Podman keeps its containers' storage under, its
    /// persistent and its runtime root, as Podman reports them. Every mount
    /// it makes for a container is at or below one of them.
    // spec: LINUX#host-reporting
    pub async fn storage_roots(&self) -> Result<Vec<PathBuf>, PodmanError> {
        let info = self
            .client
            .v5()
            .system()
            .system_info_libpod()
            .await
            .map_err(map_api_err)?;
        storage_roots(info.store.as_ref())
    }

    async fn inspect_impl(&self, name: &str) -> Result<Option<ContainerState>, PodmanError> {
        let data = match self
            .client
            .v5()
            .containers()
            .container_inspect_libpod(name, None)
            .await
        {
            Ok(d) => d,
            Err(ref e) if is_not_found(e) => return Ok(None),
            Err(e) => return Err(map_api_err(e)),
        };

        let state = data.state.as_ref();

        let status = state
            .and_then(|s| s.status.as_deref())
            .map(parse_container_status)
            .unwrap_or(ContainerStatus::Unknown);

        let health = state
            .and_then(|s| s.health.as_ref())
            .and_then(|h| h.status.as_deref())
            .map(parse_health)
            .unwrap_or(ContainerHealth::None);

        let pid = state
            .and_then(|s| s.pid)
            .filter(|&p| p > 0)
            .map(|p| p as u32);

        let exit_code = state.and_then(|s| s.exit_code);

        let started_at = state
            .and_then(|s| s.started_at.as_deref())
            .and_then(parse_rfc3339);

        let finished_at = state
            .and_then(|s| s.finished_at.as_deref())
            .and_then(parse_rfc3339);

        let pod_addr = data
            .network_settings
            .as_ref()
            .and_then(|ns| ns.networks.as_ref())
            .and_then(|nets| {
                nets.values().find_map(|n| {
                    n.global_i_pv6_address
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .and_then(|s| s.parse::<Ipv6Addr>().ok())
                })
            });

        let pod_addr_v4 = data
            .network_settings
            .as_ref()
            .and_then(|ns| ns.networks.as_ref())
            .and_then(|nets| {
                nets.values().find_map(|n| {
                    n.ip_address
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .and_then(|s| s.parse::<std::net::Ipv4Addr>().ok())
                })
            });

        let labels = data.config.as_ref().and_then(|c| c.labels.as_ref());
        Ok(Some(ContainerState {
            status,
            health,
            pid,
            exit_code,
            started_at,
            finished_at,
            pod_addr,
            pod_addr_v4,
            image: data.image_name.clone().filter(|name| !name.is_empty()),
            image_id: data.image.clone(),
            spec_hash: labels.and_then(|l| l.get(SPEC_HASH_LABEL)).cloned(),
            // spec: STS#infrastructure-status
            version: labels.and_then(|l| l.get(VERSION_LABEL)).cloned(),
            // spec: ACTU#user-namespaces
            id_range: labels
                .and_then(|l| l.get(ID_RANGE_LABEL))
                .and_then(|v| v.parse().ok()),
            // spec: PGCL#applying-settings
            shm_size: data
                .host_config
                .as_ref()
                .and_then(|h| h.shm_size)
                .and_then(|size| u64::try_from(size).ok()),
        }))
    }

    async fn list_impl(
        &self,
        filter: ContainerFilter<'_>,
    ) -> Result<Vec<ContainerSummary>, PodmanError> {
        let filters_json = build_filters(&filter);
        let params = ContainerListLibpod {
            all: Some(true),
            filters: filters_json.as_deref(),
            ..Default::default()
        };

        let containers = self
            .client
            .v5()
            .containers()
            .container_list_libpod(Some(params))
            .await
            .map_err(map_api_err)?;

        let summaries = containers
            .into_iter()
            .map(|c| {
                let name = c
                    .names
                    .and_then(|ns| ns.into_iter().next())
                    .unwrap_or_default();
                let status = c
                    .state
                    .as_deref()
                    .map(parse_container_status)
                    .unwrap_or(ContainerStatus::Unknown);
                let labels = c.labels.unwrap_or_default();
                ContainerSummary {
                    name,
                    status,
                    labels,
                }
            })
            .collect();

        Ok(summaries)
    }

    async fn image_exists_impl(&self, reference: &str) -> Result<bool, PodmanError> {
        match self
            .client
            .v5()
            .images()
            .image_exists_libpod(reference)
            .await
        {
            Ok(()) => Ok(true),
            Err(ref e) if is_not_found(e) => Ok(false),
            Err(e) => Err(map_api_err(e)),
        }
    }

    #[tracing::instrument(skip_all, fields(%reference))]
    async fn pull_image_impl(&self, reference: &str) -> Result<(), PodmanError> {
        let params = ImagePullLibpod {
            reference: Some(reference),
            ..Default::default()
        };
        let report = self
            .client
            .v5()
            .images()
            .image_pull_libpod(Some(params))
            .await
            .map_err(map_api_err)?;
        if let Some(err) = report.error {
            return PullSnafu { message: err }.fail();
        }
        Ok(())
    }

    async fn network_exists_impl(&self, name: &str) -> Result<bool, PodmanError> {
        match self
            .client
            .v5()
            .networks()
            .network_exists_libpod(name)
            .await
        {
            Ok(()) => Ok(true),
            Err(ref e) if is_not_found(e) => Ok(false),
            Err(e) => Err(map_api_err(e)),
        }
    }

    // spec: INFRA#pod-networks
    async fn create_network_impl(
        &self,
        name: &str,
        bridge_name: &str,
        prefix: Ipv6Net,
        ipv4: Option<ipnet::Ipv4Net>,
    ) -> Result<String, PodmanError> {
        let gateway = seedling_core::system::first_host_v6(&prefix)
            .ok_or_else(|| {
                ProtocolSnafu {
                    message: format!(
                        "pod network {name}: prefix {prefix} has no room for a gateway"
                    ),
                }
                .build()
            })?
            .to_string();
        let subnet = prefix.to_string();

        // dual_stack must be checked before ipv4 is moved into the if-let below.
        let dual_stack = ipv4.is_some();

        let mut subnets = vec![Subnet {
            gateway: Some(gateway),
            subnet: Some(subnet),
            ..Default::default()
        }];

        if let Some(v4) = ipv4 {
            let gateway4 = seedling_core::system::first_host_v4(&v4)
                .ok_or_else(|| {
                    ProtocolSnafu {
                        message: format!(
                            "pod network {name}: prefix {v4} has no room for a gateway"
                        ),
                    }
                    .build()
                })?
                .to_string();
            subnets.push(Subnet {
                gateway: Some(gateway4),
                subnet: Some(v4.to_string()),
                ..Default::default()
            });
        }

        // Setting ipv6_enabled is equivalent to `podman network create --ipv6`, which
        // enables dual-stack and causes Podman to auto-allocate an IPv4 subnet even when
        // only an IPv6 subnet is specified. For IPv6-only pod networks, omit the flag and
        // let the explicit IPv6 subnet alone define the network family.
        let body = NetworkCreateLibpod {
            name: Some(name.to_string()),
            driver: Some("bridge".to_string()),
            network_interface: Some(bridge_name.to_string()),
            ipv6_enabled: if dual_stack { Some(true) } else { None },
            // Explicitly disable Podman's built-in DNS. DNS for containers is owned by
            // seedling's CoreDNS resolver plus the in-process forwarder, reached via each
            // pod's `--dns` flag. Setting this to false stops netavark from ever spawning
            // aardvark-dns for these networks. The libpod API already defaults an omitted
            // field to false (unlike the `podman network create` CLI, which defaults DNS
            // on), but we set it explicitly so the property is enforced rather than relying
            // on that implicit default.
            dns_enabled: Some(false),
            subnets: Some(subnets),
            // spec: INFRA#forwarding-policy
            // Netavark's own isolation between bridge networks drops, in a
            // table of its own, traffic the isolation table admits, and an
            // accept in one table does not stop another from dropping.
            options: Some(HashMap::from([(
                ISOLATE_OPTION.to_owned(),
                ISOLATION_OFF.to_owned(),
            )])),
            ..Default::default()
        };

        let created = self
            .client
            .v5()
            .networks()
            .network_create_libpod(body)
            .await
            .map_err(map_api_err)?;

        let assigned = created.network_interface.ok_or_else(|| {
            ProtocolSnafu {
                message: format!("network {name} was created but has no network_interface field"),
            }
            .build()
        })?;
        // The packet filter recognises the network by its bridge name, so a
        // network whose bridge is named otherwise is one it does not cover,
        // and one the runtime isolates drops traffic the filter admits. Either
        // is removed rather than left for a later start to find.
        let mismatch = if assigned != bridge_name {
            Some(format!(
                "network {name} was created with bridge {assigned}, not {bridge_name}"
            ))
        } else if runtime_isolates(created.options.as_ref()) {
            Some(format!(
                "network {name} was created with the container runtime's isolation on"
            ))
        } else {
            None
        };
        if let Some(mismatch) = mismatch {
            let message = match self.remove_network_impl(name).await {
                Ok(()) => mismatch,
                Err(e) => {
                    tracing::error!(
                        network = %name,
                        bridge = %assigned,
                        %mismatch,
                        error = %e,
                        "network was created unlike requested and could not be removed"
                    );
                    format!("{mismatch}, and could not be removed: {e}")
                }
            };
            return ProtocolSnafu { message }.fail();
        }

        Ok(assigned)
    }

    async fn list_networks_impl(&self, prefix: &str) -> Result<Vec<NetworkSummary>, PodmanError> {
        let networks = self
            .client
            .v5()
            .networks()
            .network_list_libpod(None)
            .await
            .map_err(map_api_err)?;

        Ok(networks
            .into_iter()
            .filter_map(|n| {
                let name = n.name?;
                if !name.starts_with(prefix) {
                    return None;
                }
                let bridge_name = n.network_interface?;
                let runtime_isolated = runtime_isolates(n.options.as_ref());
                Some(NetworkSummary {
                    name,
                    bridge_name,
                    runtime_isolated,
                })
            })
            .collect())
    }

    async fn remove_network_impl(&self, name: &str) -> Result<(), PodmanError> {
        let params = NetworkDeleteLibpod { force: Some(false) };
        let reports = self
            .client
            .v5()
            .networks()
            .network_delete_libpod(name, Some(params))
            .await
            .map_err(map_api_err)?;
        for r in &reports {
            if let Some(err) = &r.err {
                return ProtocolSnafu {
                    message: format!("network delete '{name}': {err}"),
                }
                .fail();
            }
        }
        Ok(())
    }

    async fn volume_exists_impl(&self, name: &str) -> Result<bool, PodmanError> {
        match self.client.v5().volumes().volume_exists_libpod(name).await {
            Ok(()) => Ok(true),
            Err(ref e) if is_not_found(e) => Ok(false),
            Err(e) => Err(map_api_err(e)),
        }
    }

    async fn create_volume_impl(
        &self,
        name: &str,
        tmpfs: bool,
        owner: Option<VolumeOwner>,
    ) -> Result<(), PodmanError> {
        let mut options = std::collections::HashMap::new();
        if tmpfs {
            options.insert("type".to_string(), "tmpfs".to_string());
        }
        // An explicit owner also stops podman re-owning an empty volume to
        // the first container that mounts it.
        if let Some(owner) = owner {
            options.insert(
                "o".to_string(),
                format!("uid={},gid={}", owner.uid, owner.gid),
            );
        }
        let body = VolumeCreateOptions {
            name: Some(name.to_string()),
            driver: if tmpfs {
                Some("local".to_string())
            } else {
                None
            },
            options: (!options.is_empty()).then_some(options),
            ..Default::default()
        };
        self.client
            .v5()
            .volumes()
            .volume_create_libpod(body)
            .await
            .map_err(map_api_err)?;
        Ok(())
    }

    async fn remove_volume_impl(&self, name: &str) -> Result<(), PodmanError> {
        let params = VolumeDeleteLibpod { force: Some(false) };
        self.client
            .v5()
            .volumes()
            .volume_delete_libpod(name, Some(params))
            .await
            .map_err(map_api_err)?;
        Ok(())
    }

    async fn volume_mountpoint_impl(&self, name: &str) -> Result<std::path::PathBuf, PodmanError> {
        let info = self
            .client
            .v5()
            .volumes()
            .volume_inspect_libpod(name)
            .await
            .map_err(map_api_err)?;
        let mountpoint = info.mountpoint.ok_or_else(|| {
            ProtocolSnafu {
                message: format!("volume '{name}' has no mountpoint"),
            }
            .build()
        })?;
        Ok(std::path::PathBuf::from(mountpoint))
    }

    // spec: RT#signal-delivery
    async fn signal_container_impl(&self, name: &str, signal: &str) -> Result<bool, PodmanError> {
        use podman_rest_client::v5::params::ContainerKillLibpod;
        let params = ContainerKillLibpod {
            signal: Some(signal),
        };
        match self
            .client
            .v5()
            .containers()
            .container_kill_libpod(name, Some(params))
            .await
        {
            Ok(_) => Ok(true),
            // Gone and not-running are both "skipped" per `RT#signal-delivery`.
            Err(ref e) if is_not_found(e) || is_not_running(e) => Ok(false),
            Err(e) => Err(map_api_err(e)),
        }
    }

    async fn remove_container_impl(&self, name: &str, force: bool) -> Result<(), PodmanError> {
        let params = ContainerDeleteLibpod {
            force: Some(force),
            ..Default::default()
        };
        let reports = self
            .client
            .v5()
            .containers()
            .container_delete_libpod(name, Some(params))
            .await
            .map_err(map_api_err)?;
        for r in &reports {
            if let Some(err) = &r.err {
                return ProtocolSnafu {
                    message: format!("container delete '{name}': {err}"),
                }
                .fail();
            }
        }
        Ok(())
    }

    async fn local_image_digest_impl(
        &self,
        reference: &str,
    ) -> Result<Option<String>, PodmanError> {
        match self
            .client
            .v5()
            .images()
            .image_inspect_libpod(reference)
            .await
        {
            Ok(data) => Ok(data.id),
            Err(ref e) if is_not_found(e) => Ok(None),
            Err(e) => Err(map_api_err(e)),
        }
    }

    // spec: ACTU#user-namespaces
    async fn image_user_files_impl(&self, reference: &str) -> Result<ImageUserFiles, PodmanError> {
        let image = self
            .client
            .v5()
            .images()
            .image_inspect_libpod(reference)
            .await
            .map_err(map_api_err)?;
        let configured_user = image
            .config
            .and_then(|config| config.user)
            .filter(|user| !user.is_empty());

        // The REST client decodes a container's archive as JSON, so it cannot
        // fetch files out of one. Instead a container is created from the
        // image, never started, and mounted, and the files are opened under
        // its root with every symlink resolved inside it, as Podman's own
        // user lookup resolves them. A probe that is dropped part-way, or a
        // daemon that stops during one, leaves its container for the next
        // probe to remove.
        let _probing = self.probe_lock.lock().await;
        self.remove_leftover_probes().await;
        // The CLI creates it: the REST client cannot decode the create
        // response where Podman reports no warnings as `null`.
        let created_output = podman_output(
            &[
                "create".to_owned(),
                "--quiet".to_owned(),
                "--label".to_owned(),
                format!("{IMAGE_PROBE_LABEL}=users"),
                "--network".to_owned(),
                "none".to_owned(),
                "--image-volume".to_owned(),
                "ignore".to_owned(),
                reference.to_owned(),
                "true".to_owned(),
            ],
            "create",
        )
        .await
        .map_err(|e| {
            ProtocolSnafu {
                message: e.to_string(),
            }
            .build()
        })?;
        if created_output.exit_code != 0 {
            return ProtocolSnafu {
                message: format!(
                    "podman create failed: {}",
                    String::from_utf8_lossy(&created_output.stderr).trim()
                ),
            }
            .fail();
        }
        let created_id = String::from_utf8_lossy(&created_output.stdout)
            .lines()
            .last()
            .unwrap_or_default()
            .trim()
            .to_owned();
        if created_id.is_empty() {
            return ProtocolSnafu {
                message: "podman create printed no container id",
            }
            .fail();
        }
        let read = self.read_user_databases(&created_id).await;
        if let Err(e) = self
            .client
            .v5()
            .containers()
            .container_unmount_libpod(&created_id)
            .await
        {
            tracing::warn!(container = %created_id, "could not unmount an image probe container: {e}");
        }
        if let Err(e) = self.remove_container_impl(&created_id, true).await {
            tracing::warn!(container = %created_id, "could not remove an image probe container; the next probe removes it: {e}");
        }
        let (passwd, group) = read?;
        Ok(ImageUserFiles {
            configured_user,
            passwd,
            group,
        })
    }

    /// Mount the probe container `id` and read its `/etc/passwd` and
    /// `/etc/group`.
    async fn read_user_databases(
        &self,
        id: &str,
    ) -> Result<(Option<Vec<u8>>, Option<Vec<u8>>), PodmanError> {
        let root = self
            .client
            .v5()
            .containers()
            .container_mount_libpod(id)
            .await
            .map_err(map_api_err)?;
        tokio::task::spawn_blocking(move || {
            let root = Path::new(&root);
            Ok((
                read_in_root(root, "etc/passwd")?,
                read_in_root(root, "etc/group")?,
            ))
        })
        .await
        .map_err(|e| {
            ProtocolSnafu {
                message: format!("reading an image's user databases: {e}"),
            }
            .build()
        })?
        .map_err(|e: io::Error| {
            ProtocolSnafu {
                message: format!("reading an image's user databases: {e}"),
            }
            .build()
        })
    }

    /// Remove the probe containers left by probes that did not finish.
    async fn remove_leftover_probes(&self) {
        let leftover = match self
            .list_impl(ContainerFilter {
                label_key: Some(IMAGE_PROBE_LABEL),
                ..Default::default()
            })
            .await
        {
            Ok(leftover) => leftover,
            Err(e) => {
                tracing::warn!("could not list leftover image probe containers: {e}");
                return;
            }
        };
        for container in leftover {
            if let Err(e) = self.remove_container_impl(&container.name, true).await {
                tracing::warn!(container = %container.name, "could not remove a leftover image probe container: {e}");
            }
        }
    }

    async fn list_images_impl(&self) -> Result<Vec<ImageSummary>, PodmanError> {
        let summaries = self
            .client
            .v5()
            .images()
            .image_list_libpod(None)
            .await
            .map_err(map_api_err)?;

        let mut out = Vec::with_capacity(summaries.len());
        for s in summaries {
            let image_id = match s.id {
                Some(id) if !id.is_empty() => id,
                _ => continue,
            };
            // Untagged images are reported differently across podman
            // versions: `<none>:<none>`, a bare `<none>`, or `<none>` in
            // either half. Matching only the fully-qualified sentinel let a
            // bare `<none>` through as though it were a real tag, so an
            // untagged image looked tagged.
            let tags: Vec<String> = s
                .repo_tags
                .unwrap_or_default()
                .into_iter()
                .filter(|t| !t.is_empty() && !is_untagged_sentinel(t))
                .collect();
            let digests: Vec<String> = s
                .repo_digests
                .unwrap_or_default()
                .into_iter()
                .filter(|d| !d.is_empty())
                .collect();
            let manifest_digest = s.digest.filter(|d| !d.is_empty());
            out.push(ImageSummary {
                image_id,
                tags,
                digests,
                manifest_digest,
                size_bytes: s.size.unwrap_or(0),
                created_at_secs: s.created.unwrap_or(0),
            });
        }
        Ok(out)
    }

    async fn remove_image_impl(&self, reference: &str, force: bool) -> Result<bool, PodmanError> {
        let params = ImageDeleteLibpod { force: Some(force) };
        let report = match self
            .client
            .v5()
            .images()
            .image_delete_libpod(reference, Some(params))
            .await
        {
            Ok(r) => r,
            Err(ref e) if is_not_found(e) => return Ok(false),
            Err(e) => return Err(map_api_err(e)),
        };

        if let Some(errors) = report.errors
            && let Some(first) = errors.into_iter().next()
        {
            return ProtocolSnafu {
                message: format!("image delete '{reference}': {first}"),
            }
            .fail();
        }

        let deleted_any = report.deleted.as_ref().is_some_and(|v| !v.is_empty())
            || report.untagged.as_ref().is_some_and(|v| !v.is_empty());
        Ok(deleted_any)
    }

    async fn exec_impl(&self, spec: ContainerSpec) -> Result<ExecHandle, PodmanError> {
        let pty = nix::pty::openpty(None, None).map_err(|e| {
            ProtocolSnafu {
                message: e.to_string(),
            }
            .build()
        })?;

        let pty_master_fd = pty.master.as_raw_fd();

        // Set O_NONBLOCK on the PTY master so that AsyncFd can drive it via
        // epoll rather than blocking threads. A PTY fd supports epoll unlike
        // regular files, so this is the correct approach.
        unsafe {
            let flags = libc::fcntl(pty_master_fd, libc::F_GETFL, 0);
            libc::fcntl(pty_master_fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }

        // Dup the master so stdin and stdout each own an independent fd.
        // Both fds share the same open file description (including O_NONBLOCK).
        // We dup *before* consuming pty.master so OwnedFd RAII guards prevent
        // leaks on every error path.
        let master_write_raw = unsafe { libc::dup(pty.master.as_raw_fd()) };
        if master_write_raw < 0 {
            return ProtocolSnafu {
                message: io::Error::last_os_error().to_string(),
            }
            .fail();
        }
        // SAFETY: dup succeeded; wrap immediately so the fd is closed on drop.
        let master_write = unsafe { OwnedFd::from_raw_fd(master_write_raw) };

        let stdout = AsyncPtyHalf::new(pty.master).map_err(|e| {
            ProtocolSnafu {
                message: e.to_string(),
            }
            .build()
        })?;
        let stdin = AsyncPtyHalf::new(master_write).map_err(|e| {
            ProtocolSnafu {
                message: e.to_string(),
            }
            .build()
        })?;

        // Dup the slave fd for stdout and stderr so each Stdio owns an
        // independent descriptor. Wrap in OwnedFd immediately after each dup.
        let slave_out_raw = unsafe { libc::dup(pty.slave.as_raw_fd()) };
        if slave_out_raw < 0 {
            return ProtocolSnafu {
                message: io::Error::last_os_error().to_string(),
            }
            .fail();
        }
        let slave_out = unsafe { OwnedFd::from_raw_fd(slave_out_raw) };

        let slave_err_raw = unsafe { libc::dup(pty.slave.as_raw_fd()) };
        if slave_err_raw < 0 {
            return ProtocolSnafu {
                message: io::Error::last_os_error().to_string(),
            }
            .fail();
        }
        let slave_err = unsafe { OwnedFd::from_raw_fd(slave_err_raw) };

        // Build argv from the standard translation pipeline, then insert -i -t
        // for interactive PTY use right after "podman run --rm".
        let mut argv = podman_args(&spec);
        // argv = ["podman", "run", "--rm", "--name", …]
        argv.insert(3, "-t".to_string());
        argv.insert(3, "-i".to_string());
        // argv = ["podman", "run", "--rm", "-i", "-t", "--name", …]
        let mut argv = crate::podman_run::for_this_host(&argv)
            .await
            .map_err(|message| ProtocolSnafu { message }.build())?;

        let program = argv.remove(0);
        let mut cmd = Command::new(program);
        cmd.args(&argv);

        cmd.stdin(std::process::Stdio::from(pty.slave));
        cmd.stdout(std::process::Stdio::from(slave_out));
        cmd.stderr(std::process::Stdio::from(slave_err));

        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                libc::ioctl(0, libc::TIOCSCTTY as _, 0i32);
                Ok(())
            });
        }

        let child = cmd.spawn().map_err(|e| {
            ProtocolSnafu {
                message: e.to_string(),
            }
            .build()
        })?;

        Ok(ExecHandle {
            stdin: Box::new(stdin),
            stdout: Box::new(stdout),
            pty_master_fd,
            child,
        })
    }
}

// ---------------------------------------------------------------------------
// AsyncPtyHalf — epoll-backed async read/write for a PTY master fd
// ---------------------------------------------------------------------------

/// Wraps a PTY master (or dup thereof) as a proper tokio async I/O type.
///
/// `tokio::fs::File` uses `spawn_blocking` for all I/O, assuming regular
/// files that don't support epoll.  PTY master fds *do* support epoll, so
/// `AsyncFd` is correct here: reads return `EAGAIN` when no data is available
/// and writes return `EAGAIN` when the kernel buffer is full, both of which
/// the epoll waker handles correctly.
struct AsyncPtyHalf(AsyncFd<OwnedFd>);

impl AsyncPtyHalf {
    fn new(fd: OwnedFd) -> io::Result<Self> {
        // SAFETY: `fd` is an open descriptor that the `AsyncFd` takes
        // ownership of, so it stays open, and the same one, for as long as the
        // `AsyncFd` lives.
        let registered = unsafe { AsyncFd::register(fd) }.map_err(|e| e.into_parts().1)?;
        Ok(Self(registered))
    }
}

impl AsyncRead for AsyncPtyHalf {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            let mut guard = match self.0.poll_read_ready(cx) {
                Poll::Ready(Ok(g)) => g,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            };
            let result = guard.try_io(|inner| {
                let raw = inner.as_raw_fd();
                let dst = buf.initialize_unfilled();
                let n = unsafe { libc::read(raw, dst.as_mut_ptr().cast(), dst.len()) };
                if n < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    buf.advance(n as usize);
                    Ok(())
                }
            });
            match result {
                Ok(r) => return Poll::Ready(r),
                Err(_would_block) => continue,
            }
        }
    }
}

impl AsyncWrite for AsyncPtyHalf {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        loop {
            let mut guard = match self.0.poll_write_ready(cx) {
                Poll::Ready(Ok(g)) => g,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            };
            let result = guard.try_io(|inner| {
                let raw = inner.as_raw_fd();
                let n = unsafe { libc::write(raw, buf.as_ptr().cast(), buf.len()) };
                if n < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(n as usize)
                }
            });
            match result {
                Ok(r) => return Poll::Ready(r),
                Err(_would_block) => continue,
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Podman's storage roots from what it reports of its store. Either root
/// missing, or not an absolute path, leaves them undetermined.
// spec: LINUX#host-reporting
fn storage_roots(store: Option<&StoreInfo>) -> Result<Vec<PathBuf>, PodmanError> {
    let root = |name: &str, root: Option<&String>| {
        root.map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| {
                ProtocolSnafu {
                    message: format!("podman reports no absolute {name}: {root:?}"),
                }
                .build()
            })
    };
    let store = store.ok_or_else(|| {
        ProtocolSnafu {
            message: "podman reports no storage configuration".to_owned(),
        }
        .build()
    })?;
    Ok(vec![
        root("graph root", store.graph_root.as_ref())?,
        root("run root", store.run_root.as_ref())?,
    ])
}

/// Whether Podman's store reports that it mounts image layers ID-mapped
/// ("Supports shifting"), rather than copying them re-owned for each user
/// namespace. A store that reports nothing either way leaves it undetermined.
// spec: LINUX#user-namespace-facilities
fn supports_shifting(store: Option<&StoreInfo>) -> Result<bool, PodmanError> {
    let reported = store
        .and_then(|store| store.graph_status.as_ref())
        .and_then(|status| status.get("Supports shifting"));
    match reported.map(String::as_str) {
        Some("true") => Ok(true),
        Some("false") => Ok(false),
        other => Err(ProtocolSnafu {
            message: format!(
                "podman reports no clear \"Supports shifting\" for its store: {other:?}"
            ),
        }
        .build()),
    }
}

/// The regular file at `rel` under `root`, with every symlink on the way
/// resolved inside `root`, as a chroot would. `None` where the path names
/// nothing there.
///
/// What stands at the path is looked at before it is opened for reading, so a
/// device node or FIFO an image carries there is never opened.
// spec: ACTU#user-namespaces
fn read_in_root(root: &Path, rel: &str) -> io::Result<Option<Vec<u8>>> {
    let root_fd = fs::open(
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let at = match fs::openat2(
        root_fd.as_fd(),
        rel,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::IN_ROOT | ResolveFlags::NO_MAGICLINKS,
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT | Errno::NOTDIR) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if FileType::from_raw_mode(fs::fstat(&at)?.st_mode) != FileType::RegularFile {
        return Err(io::Error::other(format!("/{rel} is not a regular file")));
    }
    // The file found, opened again for reading through its descriptor, so
    // nothing put at the path since is opened instead.
    let fd = fs::open(
        format!("/proc/self/fd/{}", at.as_raw_fd()),
        OFlags::RDONLY | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let mut content = Vec::new();
    std::fs::File::from(fd)
        .take(MAX_USER_DATABASE + 1)
        .read_to_end(&mut content)?;
    if content.len() as u64 > MAX_USER_DATABASE {
        return Err(io::Error::other(format!(
            "/{rel} is larger than {MAX_USER_DATABASE} bytes"
        )));
    }
    Ok(Some(content))
}

fn map_api_err(e: podman_rest_client::Error) -> PodmanError {
    ApiSnafu.into_error(Box::new(e))
}

/// Whether the error says the container exists but is not running.
///
/// `RT#signal-delivery` says instances that are not running are "silently skipped
/// (no error)". Podman answers a kill against a `created` or `exited`
/// container with 409 "container is not running", which is neither a 404 nor
/// a "no such container" 500 — so it took the error path, logging a warning
/// for something the spec defines as a silent skip.
/// Build the `podman exec` argv.
///
/// The `--` separator ends option parsing, so the container name cannot be
/// read as a flag however it is spelt. Podman already stops parsing options
/// after the container name, so the command arguments were never at risk;
/// the name is the positional that arrives after the `--env` flags, and it
/// is only safe today because name validation forbids a leading dash. This
/// makes it safe by construction instead of by a rule enforced elsewhere.
fn exec_argv(name: &str, argv: &[String], extra_env: &[(String, String)]) -> Vec<String> {
    let mut out = vec!["exec".to_owned()];
    for (k, v) in extra_env {
        out.push("--env".to_owned());
        out.push(format!("{k}={v}"));
    }
    out.push("--".to_owned());
    out.push(name.to_owned());
    out.extend(argv.iter().cloned());
    out
}

/// Run `podman` with `args` to completion and capture what it wrote. `what`
/// names the subcommand in the message of a failure to spawn it.
///
/// A caller that stops waiting kills the `podman` process rather than leaving
/// it running unwatched. What that process started in the container runtime
/// may outlive it, and is for the caller to take away.
async fn podman_output(args: &[String], what: &str) -> Result<ExecOutput, BoxError> {
    let output = Command::new("podman")
        .args(args)
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| -> BoxError {
            ProtocolSnafu {
                message: format!("podman {what} spawn failed: {e}"),
            }
            .build()
            .into()
        })?;
    // status.code() is None when the process was killed by a signal;
    // mirror the Unix convention of 128 + signum so callers see a
    // non-zero exit and don't silently treat it as success.
    let status = output.status;
    let exit_code = status.code().unwrap_or_else(|| {
        use std::os::unix::process::ExitStatusExt;
        128 + status.signal().unwrap_or(0)
    });
    Ok(ExecOutput {
        exit_code,
        stdout: output.stdout,
        stderr: output.stderr,
    })
}

fn is_not_running(e: &podman_rest_client::Error) -> bool {
    match e {
        podman_rest_client::Error::Api { code, body } => {
            code.as_u16() == 409 && body.to_string().contains("is not running")
        }
        _ => false,
    }
}

fn is_not_found(e: &podman_rest_client::Error) -> bool {
    match e {
        podman_rest_client::Error::Api { code, body } => {
            // Normal not-found.
            if code.as_u16() == 404 {
                return true;
            }
            // Podman can return 500 when a container disappears between the
            // name-lookup and the ID-based inspect (TOCTOU race with --rm).
            // Treat "no such container" 500s as not-found so callers see None.
            if code.as_u16() == 500 && body.to_string().contains("no such container") {
                return true;
            }
            false
        }
        _ => false,
    }
}

/// Map podman's documented container states.
///
/// The list is exhaustive over what podman documents rather than over what
/// this code happens to have needed: the catch-all used to swallow
/// `stopping`, `removing` and `initialized`, and three layers away that
/// became "the container was removed".
///
/// spec: OBS#failed-observation — an unrecognised state is logged and
/// mapped to `Unknown`, which means *present but indeterminate*, never
/// absent. The next state podman invents then fails loudly in one place.
fn parse_container_status(s: &str) -> ContainerStatus {
    match s {
        "created" | "configured" | "initialized" => ContainerStatus::Created,
        "running" => ContainerStatus::Running,
        "paused" => ContainerStatus::Paused,
        "exited" | "stopped" | "dead" => ContainerStatus::Exited,
        "stopping" | "removing" => ContainerStatus::Stopping,
        "unknown" => ContainerStatus::Unknown,
        other => {
            tracing::error!(
                state = other,
                "podman reported a container state this build does not model; \
                 treating the container as present but indeterminate"
            );
            ContainerStatus::Unknown
        }
    }
}

fn parse_health(s: &str) -> ContainerHealth {
    match s {
        "starting" => ContainerHealth::Starting,
        "healthy" => ContainerHealth::Healthy,
        "unhealthy" => ContainerHealth::Unhealthy,
        _ => ContainerHealth::None,
    }
}

fn parse_rfc3339(s: &str) -> Option<SystemTime> {
    if s.is_empty() || s.starts_with("0001-01-01") {
        return None;
    }
    let ts: jiff::Timestamp = s.parse().ok()?;
    if ts.as_second() < 0 {
        return None;
    }
    SystemTime::try_from(ts).ok()
}

fn build_filters(filter: &ContainerFilter<'_>) -> Option<String> {
    let mut map: HashMap<&str, Vec<String>> = HashMap::new();
    if let Some((key, val)) = filter.label {
        map.insert("label", vec![format!("{}={}", key, val)]);
    } else if let Some(key) = filter.label_key {
        map.insert("label", vec![key.to_string()]);
    }
    if let Some(prefix) = filter.name_prefix {
        map.insert("name", vec![format!("^{}", prefix)]);
    }
    if let Some(network) = filter.network {
        map.insert("network", vec![network.to_string()]);
    }
    if filter.running {
        map.insert("status", vec!["running".to_owned()]);
    }
    if map.is_empty() {
        None
    } else {
        serde_json::to_string(&map).ok()
    }
}

// ---------------------------------------------------------------------------
// ContainerRuntime impl
// ---------------------------------------------------------------------------

impl ContainerRuntime for PodmanRuntime {
    fn inspect<'a>(
        &'a self,
        name: &'a str,
    ) -> BoxFuture<'a, Result<Option<ContainerState>, BoxError>> {
        Box::pin(async move { self.inspect_impl(name).await.map_err(Into::into) })
    }

    fn list<'a>(
        &'a self,
        filter: ContainerFilter<'a>,
    ) -> BoxFuture<'a, Result<Vec<ContainerSummary>, BoxError>> {
        Box::pin(async move { self.list_impl(filter).await.map_err(Into::into) })
    }

    fn image_exists<'a>(&'a self, reference: &'a str) -> BoxFuture<'a, Result<bool, BoxError>> {
        Box::pin(async move { self.image_exists_impl(reference).await.map_err(Into::into) })
    }

    fn pull_image<'a>(&'a self, reference: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        Box::pin(async move { self.pull_image_impl(reference).await.map_err(Into::into) })
    }

    fn local_image_id<'a>(
        &'a self,
        reference: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, BoxError>> {
        Box::pin(async move {
            self.local_image_digest_impl(reference)
                .await
                .map_err(Into::into)
        })
    }

    fn list_images<'a>(&'a self) -> BoxFuture<'a, Result<Vec<ImageSummary>, BoxError>> {
        Box::pin(async move { self.list_images_impl().await.map_err(Into::into) })
    }

    // spec: LINUX#user-namespace-facilities
    fn maps_images_without_copying<'a>(&'a self) -> BoxFuture<'a, Result<bool, BoxError>> {
        Box::pin(async move {
            let info = self
                .client
                .v5()
                .system()
                .system_info_libpod()
                .await
                .map_err(map_api_err)?;
            supports_shifting(info.store.as_ref()).map_err(Into::into)
        })
    }

    // spec: LINUX#container-confinement
    fn confinement<'a>(&'a self) -> BoxFuture<'a, Result<Confinement, BoxError>> {
        Box::pin(async { crate::apparmor::confinement().await.map_err(Into::into) })
    }

    fn image_user_files<'a>(
        &'a self,
        reference: &'a str,
    ) -> BoxFuture<'a, Result<ImageUserFiles, BoxError>> {
        Box::pin(async move {
            self.image_user_files_impl(reference)
                .await
                .map_err(Into::into)
        })
    }

    fn remove_image<'a>(
        &'a self,
        reference: &'a str,
        force: bool,
    ) -> BoxFuture<'a, Result<bool, BoxError>> {
        Box::pin(async move {
            self.remove_image_impl(reference, force)
                .await
                .map_err(Into::into)
        })
    }

    fn network_exists<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<bool, BoxError>> {
        Box::pin(async move { self.network_exists_impl(name).await.map_err(Into::into) })
    }

    fn create_network<'a>(
        &'a self,
        name: &'a str,
        bridge_name: &'a str,
        prefix: Ipv6Net,
        ipv4: Option<ipnet::Ipv4Net>,
    ) -> BoxFuture<'a, Result<String, BoxError>> {
        Box::pin(async move {
            self.create_network_impl(name, bridge_name, prefix, ipv4)
                .await
                .map_err(Into::into)
        })
    }

    fn list_networks<'a>(
        &'a self,
        prefix: &'a str,
    ) -> BoxFuture<'a, Result<Vec<NetworkSummary>, BoxError>> {
        Box::pin(async move { self.list_networks_impl(prefix).await.map_err(Into::into) })
    }

    fn remove_network<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        Box::pin(async move { self.remove_network_impl(name).await.map_err(Into::into) })
    }

    fn volume_exists<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<bool, BoxError>> {
        Box::pin(async move { self.volume_exists_impl(name).await.map_err(Into::into) })
    }

    fn create_volume<'a>(
        &'a self,
        name: &'a str,
        tmpfs: bool,
        owner: Option<VolumeOwner>,
    ) -> BoxFuture<'a, Result<(), BoxError>> {
        Box::pin(async move {
            self.create_volume_impl(name, tmpfs, owner)
                .await
                .map_err(Into::into)
        })
    }

    fn remove_volume<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        Box::pin(async move { self.remove_volume_impl(name).await.map_err(Into::into) })
    }

    fn volume_mountpoint<'a>(
        &'a self,
        name: &'a str,
    ) -> BoxFuture<'a, Result<std::path::PathBuf, BoxError>> {
        Box::pin(async move { self.volume_mountpoint_impl(name).await.map_err(Into::into) })
    }

    fn remove_container<'a>(
        &'a self,
        name: &'a str,
        force: bool,
    ) -> BoxFuture<'a, Result<(), BoxError>> {
        Box::pin(async move {
            self.remove_container_impl(name, force)
                .await
                .map_err(Into::into)
        })
    }

    fn exec<'a>(&'a self, spec: ContainerSpec) -> BoxFuture<'a, Result<ExecHandle, BoxError>> {
        Box::pin(async move { self.exec_impl(spec).await.map_err(Into::into) })
    }

    fn signal_container<'a>(
        &'a self,
        name: &'a str,
        signal: &'a str,
    ) -> BoxFuture<'a, Result<bool, BoxError>> {
        Box::pin(async move {
            self.signal_container_impl(name, signal)
                .await
                .map_err(Into::into)
        })
    }

    // spec: RT#command-execution
    fn exec_command<'a>(
        &'a self,
        name: &'a str,
        argv: &'a [String],
        extra_env: &'a [(String, String)],
    ) -> BoxFuture<'a, Result<ExecOutput, BoxError>> {
        Box::pin(async move {
            // Subprocess `podman exec` is the simplest path that satisfies the
            // BSL contract: run the command, capture what it wrote for the
            // caller to record with the container's logs, and return the exit
            // code. The libpod REST exec/start endpoint upgrades to a
            // streaming protocol we don't need; subprocess avoids parsing it.
            podman_output(&exec_argv(name, argv, extra_env), "exec").await
        })
    }

    fn run_to_completion<'a>(
        &'a self,
        spec: ContainerSpec,
    ) -> BoxFuture<'a, Result<ExecOutput, BoxError>> {
        // podman_args gives the whole command line, program first, and
        // podman_output runs podman itself, so the program is dropped here.
        Box::pin(async move {
            let argv = crate::podman_run::for_this_host(&podman_args(&spec)).await?;
            podman_output(&argv[1..], "run").await
        })
    }
}

#[cfg(test)]
mod storage_root_tests {
    use std::path::Path;

    use bestool_alertd::host::is_excluded_mount;

    use super::*;

    fn store(graph_root: Option<&str>, run_root: Option<&str>) -> StoreInfo {
        StoreInfo {
            graph_root: graph_root.map(str::to_owned),
            run_root: run_root.map(str::to_owned),
            ..Default::default()
        }
    }

    // spec: LINUX#user-namespace-facilities
    #[test]
    fn shifting_support_is_read_from_the_stores_graph_status() {
        let with = |value: Option<&str>| StoreInfo {
            graph_status: value.map(|v| {
                [("Supports shifting".to_owned(), v.to_owned())]
                    .into_iter()
                    .collect()
            }),
            ..Default::default()
        };
        assert!(supports_shifting(Some(&with(Some("true")))).unwrap());
        assert!(!supports_shifting(Some(&with(Some("false")))).unwrap());
        assert!(supports_shifting(Some(&with(Some("maybe")))).is_err());
        assert!(supports_shifting(Some(&with(None))).is_err());
        assert!(supports_shifting(None).is_err());
    }

    // spec: HOST#inodes
    // spec: LINUX#host-reporting
    #[test]
    fn the_workload_mounts_are_those_under_podmans_storage_roots() {
        let roots = storage_roots(Some(&store(
            Some("/srv/containers/storage"),
            Some("/run/containers/storage"),
        )))
        .unwrap();
        assert_eq!(
            roots,
            [
                PathBuf::from("/srv/containers/storage"),
                PathBuf::from("/run/containers/storage")
            ]
        );

        for workload in [
            "/srv/containers/storage/overlay/0123abcd/merged",
            "/run/containers/storage/overlay-containers/0123abcd/userdata/shm",
        ] {
            assert!(is_excluded_mount(Path::new(workload), &roots), "{workload}");
        }
        for host in [
            "/",
            "/srv",
            "/var/lib/containers/storage",
            "/srv/containers",
        ] {
            assert!(!is_excluded_mount(Path::new(host), &roots), "{host}");
        }
    }

    // spec: HOST#inodes
    #[test]
    fn a_root_podman_does_not_report_leaves_the_workload_mounts_undetermined() {
        assert!(storage_roots(None).is_err());
        assert!(storage_roots(Some(&store(Some("/var/lib/containers/storage"), None))).is_err());
        assert!(storage_roots(Some(&store(None, Some("/run/containers/storage")))).is_err());
        assert!(
            storage_roots(Some(&store(
                Some("relative/storage"),
                Some("/run/containers/storage")
            )))
            .is_err()
        );
    }
}

#[cfg(test)]
mod status_tests {
    use super::*;

    // spec: OBS#failed-observation
    // The catch-all used to swallow podman's real transitional states, and
    // three layers away `Unknown` became "the container was removed" — so a
    // postgres draining through a long stop_timeout_secs was recorded as
    // removed while it still held its volumes and network.
    #[test]
    fn draining_states_are_not_absence() {
        assert_eq!(
            parse_container_status("stopping"),
            ContainerStatus::Stopping
        );
        assert_eq!(
            parse_container_status("removing"),
            ContainerStatus::Stopping
        );
    }

    // spec: OBS#failed-observation
    #[test]
    fn initialized_is_created_not_unknown() {
        assert_eq!(
            parse_container_status("initialized"),
            ContainerStatus::Created
        );
    }

    // spec: OBS#failed-observation
    // An unmodelled state means "present, and nothing more can be said" —
    // never "absent". The next state podman invents fails loudly here rather
    // than quietly becoming a removal.
    #[test]
    fn an_unmodelled_state_is_present_but_indeterminate() {
        assert_eq!(
            parse_container_status("some-future-podman-state"),
            ContainerStatus::Unknown
        );
    }

    #[test]
    fn documented_states_round_trip() {
        for (input, expected) in [
            ("created", ContainerStatus::Created),
            ("configured", ContainerStatus::Created),
            ("running", ContainerStatus::Running),
            ("paused", ContainerStatus::Paused),
            ("exited", ContainerStatus::Exited),
            ("stopped", ContainerStatus::Exited),
            ("dead", ContainerStatus::Exited),
        ] {
            assert_eq!(parse_container_status(input), expected, "{input}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use seedling_core::system::types::ContainerFilter;

    use super::{
        build_filters, exec_argv, is_not_found, is_not_running, is_untagged_sentinel,
        runtime_isolates,
    };

    // The runtime applies the filter, so a listing it narrows never carries the
    // containers the caller would drop itself.
    #[test]
    fn the_running_filter_is_asked_of_podman() {
        let filtered = |filter| build_filters(&filter).unwrap_or_default();

        assert_eq!(
            filtered(ContainerFilter {
                running: true,
                ..Default::default()
            }),
            r#"{"status":["running"]}"#
        );
        assert!(!filtered(ContainerFilter::default()).contains("status"));
        assert!(
            filtered(ContainerFilter {
                label_key: Some("seedling.instance"),
                running: true,
                ..Default::default()
            })
            .contains(r#""status":["running"]"#)
        );
    }

    // spec: INFRA#forwarding-policy
    // Netavark isolates a network created without the option, and any value
    // but the one Seedling sets is treated as isolating so it is replaced.
    #[test]
    fn only_isolation_turned_off_counts_as_not_isolated() {
        let options = |value: &str| HashMap::from([("isolate".to_owned(), value.to_owned())]);

        assert!(!runtime_isolates(Some(&options("false"))));
        assert!(runtime_isolates(None));
        assert!(runtime_isolates(Some(&HashMap::new())));
        assert!(runtime_isolates(Some(&options("strict"))));
        assert!(runtime_isolates(Some(&options("true"))));
    }

    fn api_err(code: u16, body: &str) -> podman_rest_client::Error {
        podman_rest_client::Error::Api {
            code: http::StatusCode::from_u16(code).expect("status"),
            body: bytes::Bytes::from(body.to_owned()).into(),
        }
    }

    // spec: RT#signal-delivery
    // `RT#signal-delivery` says a non-running instance is silently skipped. Podman
    // answers a kill against a stopped container with 409 "container is not
    // running", which took the error path and logged a warning instead.
    #[test]
    fn a_stopped_container_is_a_skip_not_an_error() {
        assert!(is_not_running(&api_err(
            409,
            "container abc is not running"
        )));
        assert!(!is_not_found(&api_err(409, "container abc is not running")));
    }

    // spec: RT#signal-delivery
    #[test]
    fn other_conflicts_are_still_errors() {
        assert!(!is_not_running(&api_err(409, "some other conflict")));
        assert!(!is_not_running(&api_err(500, "boom")));
    }

    // spec: IMGM#listing-images
    // Untagged images are spelt differently across podman versions; only the
    // fully-qualified sentinel was filtered, so a bare `<none>` reached
    // callers as though it were a real tag.
    #[test]
    fn every_untagged_spelling_is_filtered() {
        for tag in ["<none>", "<none>:<none>", "<none>:v1", "ghcr.io/x:<none>"] {
            assert!(is_untagged_sentinel(tag), "should filter {tag:?}");
        }
    }

    // spec: IMGM#listing-images
    #[test]
    fn a_real_tag_is_kept() {
        for tag in ["ghcr.io/x:1", "docker.io/library/nginx:latest", "x:none"] {
            assert!(!is_untagged_sentinel(tag), "should keep {tag:?}");
        }
    }

    // spec: RT#command-execution
    // The container name is the positional that follows the `--env` flags,
    // so it is only safe from being read as a flag because name validation
    // forbids a leading dash. `--` makes that structural.
    #[test]
    fn the_argv_ends_option_parsing_before_the_container_name() {
        let env = vec![("A".to_owned(), "1".to_owned())];
        let argv = vec!["sh".to_owned(), "-c".to_owned(), "echo hi".to_owned()];
        assert_eq!(
            exec_argv("app-web", &argv, &env),
            vec![
                "exec".to_owned(),
                "--env".to_owned(),
                "A=1".to_owned(),
                "--".to_owned(),
                "app-web".to_owned(),
                "sh".to_owned(),
                "-c".to_owned(),
                "echo hi".to_owned(),
            ]
        );
    }

    // spec: RT#command-execution
    #[test]
    fn the_argv_is_well_formed_with_no_env_and_no_command() {
        assert_eq!(
            exec_argv("app-web", &[], &[]),
            vec!["exec".to_owned(), "--".to_owned(), "app-web".to_owned()]
        );
    }
}

#[cfg(test)]
mod image_user_file_tests {
    use std::os::unix::fs::symlink;

    use super::*;

    // spec: ACTU#user-namespaces
    #[test]
    fn an_images_user_database_is_read_from_under_its_root() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("etc")).unwrap();
        std::fs::write(
            root.path().join("etc/passwd"),
            "app:x:70000:70000::/:/bin/sh\n",
        )
        .unwrap();

        assert_eq!(
            read_in_root(root.path(), "etc/passwd").unwrap().as_deref(),
            Some(&b"app:x:70000:70000::/:/bin/sh\n"[..])
        );
        assert_eq!(read_in_root(root.path(), "etc/group").unwrap(), None);
    }

    // spec: ACTU#user-namespaces
    // An absolute symlink in the image names a path in the image, never the
    // host's file at that path.
    #[test]
    fn a_symlink_in_the_image_resolves_inside_its_root() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("etc")).unwrap();
        std::fs::create_dir_all(root.path().join("usr/lib")).unwrap();
        std::fs::write(root.path().join("usr/lib/group"), "staff:x:70001:app\n").unwrap();
        symlink("/usr/lib/group", root.path().join("etc/group")).unwrap();
        symlink("/etc/hostname", root.path().join("etc/passwd")).unwrap();

        assert_eq!(
            read_in_root(root.path(), "etc/group").unwrap().as_deref(),
            Some(&b"staff:x:70001:app\n"[..])
        );
        assert_eq!(read_in_root(root.path(), "etc/passwd").unwrap(), None);
    }

    // spec: ACTU#user-namespaces
    #[test]
    fn an_image_without_an_etc_directory_has_no_user_database() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(read_in_root(root.path(), "etc/passwd").unwrap(), None);
        std::fs::write(root.path().join("etc"), "").unwrap();
        assert_eq!(read_in_root(root.path(), "etc/passwd").unwrap(), None);
    }

    // spec: ACTU#user-namespaces
    // Not waited on, and not read as an empty database.
    #[test]
    fn a_fifo_in_place_of_the_user_database_is_unreadable() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("etc")).unwrap();
        rustix::fs::mknodat(
            rustix::fs::CWD,
            root.path().join("etc/passwd"),
            FileType::Fifo,
            Mode::from_raw_mode(0o644),
            0,
        )
        .unwrap();
        assert!(read_in_root(root.path(), "etc/passwd").is_err());
    }
}
