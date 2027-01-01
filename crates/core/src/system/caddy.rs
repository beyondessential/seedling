mod cert_observation;
mod config;
mod forwarding;
mod image;
mod proxy;
mod service_listener;
mod startup;

pub(crate) use cert_observation::observe as observe_certs;
pub(crate) use cert_observation::{CertRead, read_cert_state as read_caddy_cert_state};
#[cfg(test)]
pub(crate) use config::build_caddy_config;
#[expect(unused_imports, reason = "public API surface")]
pub(crate) use proxy::{CaddyAddrs, CaddyError};
pub(crate) use proxy::{CaddyProxy, build_client};
pub(crate) use startup::{
    CADDY_BLUE, CADDY_GREEN, CADDY_IMAGE, CachedConfigError, ProxyImageOutcome, ProxyServing,
    clear_proxy_started_unreported, ensure_caddy_running, read_active_container,
    read_cached_proxy_config, teardown_caddy, write_cached_proxy_config,
};
#[expect(unused_imports, reason = "public API surface")]
pub(crate) use startup::{
    CADDY_DATA_VOLUME, CaddyStartupError, PROXY_NETWORK, proxy_network_prefix,
};

#[cfg(test)]
mod tests;
