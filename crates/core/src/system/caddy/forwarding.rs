//! The forwarding fields: what the proxy tells a pod of the client a request
//! came from, whichever of its servers the request is answered by.

use serde_json::{Map, Value, json};

/// The placeholder holding the `for` parameter of `Forwarded`, quoted.
const FORWARDED_FOR_VAR: &str = "{seedling.forwarded.for}";

/// The address the proxy attributes the request to.
const PEER: &str = "{http.request.remote.host}";

/// The forwarding fields, each with the value the proxy sets for it, for a
/// client that connected to `port` with `scheme`. An empty one is removed.
///
/// `Forwarded` takes its value from [`for_parameter_handler`], which goes ahead
/// of whatever sets the fields.
// spec: PRX#forwarding-fields
pub(super) fn fields(port: &str, scheme: &str) -> [(&'static str, String); 6] {
    let host = "{http.request.hostport}";
    [
        ("X-Forwarded-For", PEER.to_owned()),
        ("X-Forwarded-Proto", scheme.to_owned()),
        ("X-Forwarded-Host", host.to_owned()),
        ("X-Forwarded-Port", port.to_owned()),
        ("X-Real-IP", String::new()),
        // The authority goes in raw: the proxy refuses a request whose
        // authority holds a character a quoted string would need escaped.
        (
            "Forwarded",
            format!("for={FORWARDED_FOR_VAR};proto=\"{scheme}\";host=\"{host}\""),
        ),
    ]
}

/// Define the `for` parameter of `Forwarded` for the handlers after it.
// spec: PRX#forwarding-fields
pub(super) fn for_parameter_handler() -> Value {
    // An IPv6 address is bracketed, and every value quoted, which RFC 7239
    // allows of a token as well as requiring it of the rest.
    json!({
        "handler": "map",
        "source": PEER,
        "destinations": [FORWARDED_FOR_VAR],
        "mappings": [{
            "input_regexp": "^(.*:.*)$",
            "outputs": ["\"[${1}]\""],
        }],
        "defaults": [format!("\"{PEER}\"")],
    })
}

/// The handlers that set the forwarding fields of a request at an ingress the
/// proxy terminates HTTP for, over whatever its client sent.
///
/// They go ahead of the proxy, whose own request operations are the app's and
/// so prevail. The proxy sets `X-Forwarded-For`, `-Proto` and `-Host` again as
/// it forwards, to these same values, as it trusts no proxy in front of it.
// spec: PRX#forwarding-fields
pub(super) fn ingress_handlers() -> [Value; 2] {
    // Ingress redirection keeps the port a request was sent to, so the port it
    // reached the proxy on is the ingress's.
    let fields = fields("{http.request.local.port}", "{http.request.scheme}");
    let (removed, set): (Vec<_>, Vec<_>) = fields.iter().partition(|(_, value)| value.is_empty());
    let set: Map<String, Value> = set
        .into_iter()
        .map(|(field, value)| ((*field).to_owned(), json!([value])))
        .collect();
    let removed: Vec<&str> = removed.into_iter().map(|(field, _)| *field).collect();
    [
        for_parameter_handler(),
        json!({
            "handler": "headers",
            "request": { "set": set, "delete": removed },
        }),
    ]
}
