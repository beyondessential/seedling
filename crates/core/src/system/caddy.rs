mod cert_observation;
mod config;
mod image;
mod proxy;
mod startup;

pub(crate) use cert_observation::observe as observe_certs;
pub(crate) use cert_observation::{CertRead, read_cert_state as read_caddy_cert_state};
#[expect(unused_imports, reason = "public API surface")]
pub(crate) use proxy::{CaddyAddrs, CaddyError};
pub(crate) use proxy::{CaddyProxy, build_client};
pub(crate) use startup::{
    CADDY_BLUE, CADDY_GREEN, CADDY_IMAGE, ProxyImageOutcome, ensure_caddy_running,
    read_active_container, teardown_caddy, write_cached_proxy_config,
};
#[expect(unused_imports, reason = "public API surface")]
pub(crate) use startup::{
    CADDY_DATA_VOLUME, CaddyStartupError, PROXY_NETWORK, proxy_network_prefix,
    read_cached_proxy_config,
};

#[cfg(test)]
mod tests;
