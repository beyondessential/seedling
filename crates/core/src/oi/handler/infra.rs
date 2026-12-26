use std::sync::Arc;

use jiff::Timestamp;
use seedling_licences::INFRASTRUCTURE;
use seedling_protocol::{
    error::OiError,
    infra::{Component, ComponentState, InfraStatus, Instance},
};

use super::HandlerResult;
use crate::{
    oi::state::OiState,
    system::{
        caddy::{self, CADDY_BLUE, CADDY_GREEN, CADDY_IMAGE},
        resolver::{RESOLVER_BLUE, RESOLVER_GREEN, RESOLVER_IMAGE},
        translator::{Seen, TRANSLATOR_CONTAINER, TRANSLATOR_IMAGE},
        types::ContainerStatus,
    },
};

/// The version this build of Seedling is, which every program of it is.
const SEEDLING_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Software the runtime runs in containers of its own.
struct Software {
    name: &'static str,
    image: &'static str,
    /// The containers it may be running in.
    containers: &'static [&'static str],
}

const PROXY: Software = Software {
    name: "Caddy",
    image: CADDY_IMAGE,
    containers: &[CADDY_BLUE, CADDY_GREEN],
};

const RESOLVER: Software = Software {
    name: "CoreDNS",
    image: RESOLVER_IMAGE,
    containers: &[RESOLVER_BLUE, RESOLVER_GREEN],
};

const TRANSLATOR: Software = Software {
    name: "Tayga",
    image: TRANSLATOR_IMAGE,
    containers: &[TRANSLATOR_CONTAINER],
};

/// The software's running containers, and whether every one of its containers
/// could be inspected.
struct Found {
    running: Vec<Instance>,
    whole: bool,
}

impl Software {
    /// The version its [image](Self::image) carries.
    fn version(&self) -> &'static str {
        INFRASTRUCTURE
            .iter()
            .find(|i| i.name == self.name)
            .and_then(|i| i.version)
            .expect("the runtime's own software is credited with its version")
    }

    /// The version `image` carries, or `None` where it does not say.
    // spec: STS#infrastructure-status
    fn version_in(&self, image: &str) -> Option<String> {
        if image == self.image {
            return Some(self.version().to_owned());
        }
        let (repository, tag) = split_reference(image);
        if repository != split_reference(self.image).0 {
            return None;
        }
        // A tag may end with a build serial of its own.
        let version = tag?.split('-').next()?;
        let numbered = version.starts_with(|c: char| c.is_ascii_digit())
            && version.chars().all(|c| c.is_ascii_digit() || c == '.');
        numbered.then(|| version.to_owned())
    }

    async fn find(&self, state: &OiState) -> Found {
        let mut found = Found {
            running: Vec::new(),
            whole: true,
        };
        for name in self.containers {
            match state.container_runtime.inspect(name).await {
                Ok(Some(c)) if matches!(c.status, ContainerStatus::Running) => {
                    found.running.push(Instance {
                        name: Some((*name).to_owned()),
                        // What traffic follows is the component's to say.
                        serving: None,
                        version: c.image.as_deref().and_then(|i| self.version_in(i)),
                        image: c.image,
                        started_at: c.started_at.and_then(|t| Timestamp::try_from(t).ok()),
                        replaced_libraries: None,
                    });
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(container = %name, error = %e, "could not inspect an infrastructure container");
                    found.whole = false;
                }
            }
        }
        found
    }

    fn component(&self, state: Option<ComponentState>, found: Found) -> Component {
        Component {
            state,
            software: self.name.to_owned(),
            version: Some(self.version().to_owned()),
            image: Some(self.image.to_owned()),
            instances: found.whole.then_some(found.running),
        }
    }
}

/// An image reference's repository and its tag, leaving out any digest.
fn split_reference(image: &str) -> (&str, Option<&str>) {
    let named = image.split_once('@').map_or(image, |(named, _)| named);
    match named.rsplit_once(':') {
        // A colon before the last slash is a port's.
        Some((repository, tag)) if !tag.contains('/') => (repository, Some(tag)),
        _ => (named, None),
    }
}

/// Whether any of the containers found is running, or `None` when one could
/// not be inspected and none was seen running.
// spec: STS#infrastructure-status
fn running(found: &Found) -> Option<ComponentState> {
    match (found.running.is_empty(), found.whole) {
        (false, _) => Some(ComponentState::Running),
        (true, true) => Some(ComponentState::Stopped),
        (true, false) => None,
    }
}

async fn proxy(state: &OiState) -> Component {
    let mut found = PROXY.find(state).await;
    let serving = state
        .db
        .call(|db| caddy::read_active_container(&db.conn))
        .map_err(|e| {
            tracing::warn!(error = %e, "could not read which proxy traffic is directed to");
        })
        .ok()
        .flatten();
    // A record naming a container that is not running is stale, and says
    // nothing about the containers that are.
    let records_one_running = serving
        .as_ref()
        .is_some_and(|s| found.running.iter().any(|i| i.name.as_ref() == Some(s)));
    for instance in &mut found.running {
        // spec: STS#infrastructure-status
        instance.serving = records_one_running.then(|| instance.name == serving);
    }
    let component_state = if found.running.len() > 1 {
        Some(ComponentState::Upgrading)
    } else {
        running(&found)
    };
    PROXY.component(component_state, found)
}

async fn resolver(state: &OiState) -> Component {
    let mut found = RESOLVER.find(state).await;
    // The resolver runs from one slot at a time, which the host's queries go
    // to; which of two serves is not recorded anywhere this can read.
    let serving = (found.running.len() == 1).then_some(true);
    for instance in &mut found.running {
        // spec: STS#infrastructure-status
        instance.serving = serving;
    }
    RESOLVER.component(running(&found), found)
}

/// The NAT64 translator, which is `inactive` while NAT64 is not, and otherwise
/// as the reconciler last found it: setting it up takes more than its container
/// running, and establishing that again here would read the database and the
/// host's networking as well.
// spec: STS#infrastructure-status
async fn translator(state: &OiState) -> Component {
    let component_state = if crate::sysconst::get().nat64_active {
        translator_state(state.driver.nat64_seen.get())
    } else {
        Some(ComponentState::Inactive)
    };
    let mut found = TRANSLATOR.find(state).await;
    for instance in &mut found.running {
        // spec: STS#infrastructure-status
        // Translated traffic reaches the container only while NAT64 is active
        // and the translator is set up.
        instance.serving = component_state.map(|s| s == ComponentState::Running);
    }
    TRANSLATOR.component(component_state, found)
}

/// The translator's reported state, from what the reconciler last found.
// spec: STS#infrastructure-status
fn translator_state(seen: Seen) -> Option<ComponentState> {
    match seen {
        Seen::SetUp => Some(ComponentState::Running),
        Seen::NotSetUp => Some(ComponentState::Stopped),
        Seen::Unknown => None,
    }
}

/// A component that is one of Seedling's own programs.
fn seedling(state: ComponentState, instances: Vec<Instance>) -> Component {
    Component {
        state: Some(state),
        software: "Seedling".to_owned(),
        version: Some(SEEDLING_VERSION.to_owned()),
        image: None,
        instances: Some(instances),
    }
}

fn seedling_instance(version: String, started_at: Timestamp) -> Instance {
    Instance {
        name: None,
        serving: Some(true),
        version: Some(version),
        image: None,
        started_at: Some(started_at),
        replaced_libraries: None,
    }
}

// spec: STS#infrastructure-status
fn web(state: &OiState) -> Component {
    let instances: Vec<Instance> = state
        .web_listeners
        .interfaces()
        .into_iter()
        .map(|web| seedling_instance(web.version, web.started_at))
        .collect();
    let component_state = if instances.is_empty() {
        ComponentState::Disconnected
    } else {
        ComponentState::Running
    };
    seedling(component_state, instances)
}

/// The mesh process, which outlives the daemon's upgrades and so may be of
/// another version than the one installed.
// spec: STS#infrastructure-status
// spec: MPRC#versions
async fn mesh(state: &OiState) -> Component {
    let (installed, runs) = tokio::join!(state.mesh.installed(), state.mesh.runs());
    let installed = installed
        .inspect_err(|error| tracing::warn!("cannot tell which mesh process is installed: {error}"))
        .ok();
    let runs = runs
        .inspect_err(|error| tracing::warn!("cannot tell whether the mesh process runs: {error}"))
        .ok();
    let instances = match (state.mesh.running(), runs) {
        (Ok(running), _) => Some(vec![Instance {
            // spec: MESH#mesh-process-lifetime
            replaced_libraries: state.mesh.replaced_libraries().await,
            ..seedling_instance(running.version, running.started_at)
        }]),
        (Err(_), Some(true)) => Some(vec![Instance {
            name: None,
            serving: None,
            version: None,
            image: None,
            started_at: None,
            replaced_libraries: None,
        }]),
        (Err(_), Some(false)) => Some(Vec::new()),
        (Err(_), None) => None,
    };
    let component_state = instances.as_ref().map(|running| match running[..] {
        [] => ComponentState::Stopped,
        _ => ComponentState::Running,
    });
    Component {
        state: component_state,
        version: installed,
        instances,
        ..seedling(ComponentState::Running, Vec::new())
    }
}

// spec: STS#infrastructure-status
pub(crate) async fn status(state: &Arc<OiState>) -> HandlerResult {
    let (proxy, resolver, nat64, mesh) = tokio::join!(
        proxy(state),
        resolver(state),
        translator(state),
        mesh(state)
    );
    serde_json::to_value(InfraStatus {
        proxy,
        resolver,
        nat64,
        daemon: seedling(
            ComponentState::Running,
            vec![seedling_instance(
                SEEDLING_VERSION.to_owned(),
                state.started_at,
            )],
        ),
        web: web(state),
        mesh,
    })
    .map_err(|e| OiError::internal(format!("cannot encode the infrastructure status: {e}")))
}

#[cfg(test)]
mod tests;
