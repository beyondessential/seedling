//! The server that answers for one HTTP service, wherever its traffic comes
//! from: a mount or the host, translated to it, or an ingress of the proxy's
//! own that passes the service its connections.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use super::config::{FORWARDED_FOR_VAR, forwarded_for_handler, header_ops};
use crate::system::types::{RouteHeaderOps, ServiceListener};

/// The port the client connected to, as the service's pods are told it.
const PORT_VAR: &str = "{seedling.forwarded.port}";
/// The scheme the client connected with.
const PROTO_VAR: &str = "{seedling.forwarded.proto}";

/// The forwarding fields, each with the value the proxy sets for it. An empty
/// one is removed.
// spec: PRX#forwarding-fields
fn forwarding_fields() -> [(&'static str, String); 6] {
    [
        ("X-Forwarded-For", "{http.request.remote.host}".to_owned()),
        ("X-Forwarded-Proto", PROTO_VAR.to_owned()),
        ("X-Forwarded-Host", "{http.request.hostport}".to_owned()),
        ("X-Forwarded-Port", PORT_VAR.to_owned()),
        ("X-Real-IP", String::new()),
        // The authority goes in raw: the proxy refuses a request whose
        // authority holds a character a quoted string would need escaped.
        (
            "Forwarded",
            format!(
                "for={FORWARDED_FOR_VAR};proto=\"{PROTO_VAR}\";host=\"{{http.request.hostport}}\""
            ),
        ),
    ]
}

fn key(field: &str) -> String {
    field.to_ascii_lowercase().replace('-', "_")
}

/// The variable holding what a request is forwarded with for `field`.
fn held(field: &str) -> String {
    format!("seedling_forwarded_{}", key(field))
}

fn held_var(field: &str) -> String {
    format!("{{http.vars.{}}}", held(field))
}

/// The placeholder that names `field` where the request is forwarded without
/// it, and nothing where it is forwarded with it.
fn absent_var(field: &str) -> String {
    format!("{{seedling.forwarded.absent.{}}}", key(field))
}

/// The server for `listener`, answering `routes`. `tls_ports` are the ingress
/// ports whose clients reach the service over TLS the proxy terminates.
// spec: PRX#http-service-serving
pub(super) fn server(
    listener: &ServiceListener,
    tls_ports: &BTreeSet<u16>,
    routes: Vec<Value>,
) -> Value {
    let mut all = forwarding_routes(listener, tls_ports);
    all.extend(routes);
    json!({
        // IPv6 alone: the forwarding policy admits only translated connections
        // to the proxy's IPv6 address, and has no say over its IPv4 one.
        "listen": [format!("tcp6/:{}", listener.port)],
        // An ingress hands its connections over from inside the proxy, saying
        // whose they are. Nobody else is believed.
        "listener_wrappers": [{
            "wrapper": "proxy_protocol",
            "allow": ["::1/128"],
            "fallback_policy": "SKIP",
        }],
        "protocols": ["h1"],
        "automatic_https": { "disable": true },
        "routes": all,
    })
}

/// The routes ahead of the service's own, which settle what each request is
/// forwarded with and pass it on.
///
/// The port a connection arrived at says which way the request came: the
/// listener's own port for a direct request, and an ingress's for one an
/// ingress handed over, since the handover carries the client's connection.
/// A port carries either TLS the proxy terminates or connections it passes
/// through, so the port also says whether the client used TLS.
// spec: PRX#forwarding-fields
fn forwarding_routes(listener: &ServiceListener, tls_ports: &BTreeSet<u16>) -> Vec<Value> {
    let local_port = "{http.request.local.port}";
    let direct = json!({
        "input": listener.port.to_string(),
        "outputs": [listener.service_port.to_string(), "http"],
    });
    let over_tls = tls_ports
        .iter()
        .map(|port| json!({ "input": port.to_string(), "outputs": [port.to_string(), "https"] }));
    let mappings: Vec<Value> = std::iter::once(direct).chain(over_tls).collect();

    let fields = forwarding_fields();
    let mut own = Map::from_iter([("handler".to_owned(), json!("vars"))]);
    own.extend(
        fields
            .iter()
            .map(|(field, value)| (held(field), json!(value))),
    );
    let mut routes = vec![json!({ "handle": [
        {
            "handler": "map",
            "source": local_port,
            "destinations": [PORT_VAR, PROTO_VAR],
            "mappings": mappings,
            "defaults": [local_port, "http"],
        },
        forwarded_for_handler(),
        own,
    ] })];

    // A direct request with any of the fields is a pod forwarding for a client
    // of its own, and is passed on with exactly those it carries.
    let mut carried = Map::from_iter([("handler".to_owned(), json!("vars"))]);
    carried.extend(fields.iter().map(|(field, _)| {
        (
            held(field),
            json!(format!("{{http.request.header.{field}}}")),
        )
    }));
    let any_field: Vec<Value> = fields
        .iter()
        .map(|(field, _)| {
            json!({
                "vars": { local_port: [listener.port.to_string()] },
                "header": { *field: ["*"] },
            })
        })
        .collect();
    routes.push(json!({ "match": any_field, "handle": [carried] }));

    let absent: Vec<Value> = fields
        .iter()
        .map(|(field, _)| {
            json!({
                "handler": "map",
                "source": held_var(field),
                "destinations": [absent_var(field)],
                "mappings": [{ "input": "", "outputs": [field] }],
                "defaults": [""],
            })
        })
        .collect();
    routes.push(json!({ "handle": absent }));
    routes
}

/// The operations a proxied route of the service puts on the requests it
/// forwards, with the handlers that go ahead of the proxy for them: the
/// forwarding fields as settled, and the app's own over them.
///
/// They go on the proxy itself, which writes some of the fields as it forwards
/// and applies these after.
// spec: PRX#forwarding-fields
// spec: PRX#header-operations
pub(super) fn request_operations(ops: &RouteHeaderOps) -> (Vec<Value>, Value) {
    let named = |names: &BTreeMap<String, Vec<String>>, field: &str| {
        names.keys().any(|name| name.eq_ignore_ascii_case(field))
    };
    let mut merged = ops.clone();
    let mut ahead = Vec::new();
    for (field, _) in forwarding_fields() {
        if named(&ops.replace, field) || ops.remove.iter().any(|n| n.eq_ignore_ascii_case(field)) {
            continue;
        }
        if let Some((name, added)) = ops
            .add
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(field))
        {
            // The proxy adds before it sets, so an addition is written as part
            // of what is set, after the value there may already be.
            merged.add.remove(name);
            let lead = format!("{{seedling.forwarded.lead.{}}}", key(field));
            ahead.push(json!({
                "handler": "map",
                "source": held_var(field),
                "destinations": [lead],
                "mappings": [{ "input": "", "outputs": [""] }],
                "defaults": [format!("{}, ", held_var(field))],
            }));
            merged.replace.insert(
                field.to_owned(),
                vec![format!("{lead}{}", added.join(", "))],
            );
            continue;
        }
        merged
            .replace
            .insert(field.to_owned(), vec![held_var(field)]);
        merged.remove.push(absent_var(field));
    }
    (ahead, header_ops(&merged))
}

#[cfg(test)]
mod tests;
