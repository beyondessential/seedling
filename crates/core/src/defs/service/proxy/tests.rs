use super::*;

fn enabled(settings: CompressSettings) -> Option<CompressDecl> {
    Some(CompressDecl::Enabled(settings))
}

// spec: HTTP#resolution
#[test]
fn unset_everywhere_resolves_to_defaults() {
    let r = resolve(&ProxySettings::default(), None);
    let c = r.compress.expect("compression is on by default");
    assert_eq!(c.encodings, default_encodings());
    assert_eq!(c.minimum_length, DEFAULT_MINIMUM_LENGTH);
    assert_eq!(c.content_types, None);
    assert_eq!(r.balance.policy, LbPolicy::RoundRobin);
    assert_eq!(r.balance.try_duration_secs, DEFAULT_TRY_DURATION_SECS);
    assert_eq!(r.balance.interval_secs, DEFAULT_INTERVAL_SECS);
}

// spec: HTTP#resolution
#[test]
fn route_overrides_only_the_fields_it_names() {
    let service = ProxySettings {
        compress: enabled(CompressSettings {
            minimum_length: Some(1024),
            ..Default::default()
        }),
        balance: BalanceSettings {
            policy: Some(LbPolicy::LeastConn),
            ..Default::default()
        },
        rate_limit: None,
        headers: Default::default(),
    };
    let route = ProxySettings {
        balance: BalanceSettings {
            try_duration_secs: Some(10.0),
            ..Default::default()
        },
        ..Default::default()
    };

    let r = resolve(&service, Some(&route));
    // The route said nothing about policy, so the service's choice stands.
    assert_eq!(r.balance.policy, LbPolicy::LeastConn);
    assert_eq!(r.balance.try_duration_secs, 10.0);
    assert_eq!(r.balance.interval_secs, DEFAULT_INTERVAL_SECS);
    // Setting balance left compression alone.
    assert_eq!(r.compress.expect("still on").minimum_length, 1024);
}

// spec: HTTP#resolution
#[test]
fn service_values_apply_when_route_declares_nothing() {
    let service = ProxySettings {
        compress: enabled(CompressSettings {
            encodings: Some(vec![Encoding::Gzip]),
            ..Default::default()
        }),
        balance: BalanceSettings {
            interval_secs: Some(1.0),
            ..Default::default()
        },
        rate_limit: None,
        headers: Default::default(),
    };
    let r = resolve(&service, Some(&ProxySettings::default()));
    assert_eq!(r.compress.expect("on").encodings, vec![Encoding::Gzip]);
    assert_eq!(r.balance.interval_secs, 1.0);
}

// spec: HTTP#compression
#[test]
fn route_can_switch_compression_off() {
    let service = ProxySettings {
        compress: enabled(CompressSettings::default()),
        ..Default::default()
    };
    let route = ProxySettings {
        compress: Some(CompressDecl::Disabled),
        ..Default::default()
    };
    assert!(resolve(&service, Some(&route)).compress.is_none());
}

// spec: HTTP#compression
#[test]
fn route_can_switch_compression_back_on_over_a_disabling_service() {
    let service = ProxySettings {
        compress: Some(CompressDecl::Disabled),
        ..Default::default()
    };
    let route = ProxySettings {
        compress: enabled(CompressSettings::default()),
        ..Default::default()
    };
    let c = resolve(&service, Some(&route)).compress.expect("back on");
    // The disabling service carried no field values to inherit.
    assert_eq!(c.minimum_length, DEFAULT_MINIMUM_LENGTH);
}

// spec: HTTP#compression
#[test]
fn service_level_disable_covers_a_silent_route() {
    let service = ProxySettings {
        compress: Some(CompressDecl::Disabled),
        ..Default::default()
    };
    assert!(
        resolve(&service, Some(&ProxySettings::default()))
            .compress
            .is_none()
    );
}

// spec: HTTP#balancing
#[test]
fn zero_try_duration_survives_resolution() {
    let service = ProxySettings {
        balance: BalanceSettings {
            try_duration_secs: Some(0.0),
            interval_secs: Some(0.0),
            ..Default::default()
        },
        ..Default::default()
    };
    let r = resolve(&service, None);
    assert_eq!(r.balance.try_duration_secs, 0.0);
    assert_eq!(r.balance.interval_secs, 0.0);
}

// spec: HTTP#balancing
#[test]
fn zero_interval_meeting_a_nonzero_duration_across_levels_resolves_as_spinning() {
    // Neither level is invalid on its own, so parsing cannot catch this.
    let service = ProxySettings {
        balance: BalanceSettings {
            try_duration_secs: Some(0.0),
            interval_secs: Some(0.0),
            ..Default::default()
        },
        ..Default::default()
    };
    let route = ProxySettings {
        balance: BalanceSettings {
            try_duration_secs: Some(10.0),
            ..Default::default()
        },
        ..Default::default()
    };
    let r = resolve(&service, Some(&route));
    assert_eq!(r.balance.try_duration_secs, 10.0);
    assert_eq!(r.balance.interval_secs, 0.0, "no fallback to the default");
    assert!(r.balance.spins());
    assert!(!resolve(&service, None).balance.spins());
}

// spec: HTTP#compression
#[test]
fn default_content_types_cover_text_and_text_like_media() {
    let types = default_content_types();
    for expected in [
        "text/*",
        "application/json*",
        "application/javascript*",
        "application/xml*",
        "application/xhtml+xml*",
        "image/svg+xml*",
        "font/ttf*",
        "font/otf*",
        "application/vnd.ms-fontobject*",
    ] {
        assert!(types.iter().any(|t| t == expected), "{expected}");
    }
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

fn map(pairs: Vec<(&str, Dynamic)>) -> Map {
    pairs.into_iter().map(|(k, v)| (k.into(), v)).collect()
}

// spec: HTTP#compression
#[test]
fn compress_fields_parse() {
    let m = map(vec![
        (
            "encodings",
            Dynamic::from(rhai::Array::from(vec![Dynamic::from("gzip".to_string())])),
        ),
        ("minimum_length", Dynamic::from(1024_i64)),
        (
            "content_types",
            Dynamic::from(rhai::Array::from(vec![Dynamic::from("text/*".to_string())])),
        ),
    ]);
    let parsed = parse_compress(m).expect("valid");
    assert_eq!(parsed.encodings, Some(vec![Encoding::Gzip]));
    assert_eq!(parsed.minimum_length, Some(1024));
    assert_eq!(parsed.content_types, Some(vec!["text/*".to_string()]));
}

// spec: HTTP#compression
#[test]
fn compress_rejects_bad_values() {
    let unknown_encoding = map(vec![(
        "encodings",
        Dynamic::from(rhai::Array::from(vec![Dynamic::from("br".to_string())])),
    )]);
    assert!(parse_compress(unknown_encoding).is_err());

    let empty_encodings = map(vec![("encodings", Dynamic::from(rhai::Array::new()))]);
    assert!(parse_compress(empty_encodings).is_err());

    let empty_types = map(vec![("content_types", Dynamic::from(rhai::Array::new()))]);
    assert!(parse_compress(empty_types).is_err());

    let negative = map(vec![("minimum_length", Dynamic::from(-1_i64))]);
    assert!(parse_compress(negative).is_err());

    let unknown_field = map(vec![("min_length", Dynamic::from(1_i64))]);
    assert!(parse_compress(unknown_field).is_err());
}

// spec: HTTP#balancing
#[test]
fn balance_fields_parse_durations() {
    let m = map(vec![
        ("policy", Dynamic::from("least_conn".to_string())),
        ("try_duration", Dynamic::from("10s")),
        ("interval", Dynamic::from("500ms")),
    ]);
    let parsed = parse_balance(m).expect("valid");
    assert_eq!(parsed.policy, Some(LbPolicy::LeastConn));
    assert_eq!(parsed.try_duration_secs, Some(10.0));
    assert_eq!(parsed.interval_secs, Some(0.5));
}

// spec: HTTP#balancing
#[test]
fn balance_rejects_bad_values() {
    let bad_policy = map(vec![("policy", Dynamic::from("sticky".to_string()))]);
    assert!(parse_balance(bad_policy).is_err());

    let negative = map(vec![("try_duration", Dynamic::from("-1s"))]);
    assert!(parse_balance(negative).is_err());

    let number = map(vec![("try_duration", Dynamic::from(5_i64))]);
    let err = parse_balance(number).expect_err("a number is not a duration");
    assert!(err.to_string().contains("`balance.try_duration`"), "{err}");

    // Zero interval with the try duration left at its non-zero default.
    let spin = map(vec![("interval", Dynamic::from("0s"))]);
    assert!(parse_balance(spin).is_err());

    let unknown_field = map(vec![("policy_name", Dynamic::from("first".to_string()))]);
    assert!(parse_balance(unknown_field).is_err());
}

// spec: HTTP#balancing
#[test]
fn balance_allows_zero_interval_when_retrying_is_off() {
    let m = map(vec![
        ("try_duration", Dynamic::from("0s")),
        ("interval", Dynamic::from("0s")),
    ]);
    assert!(parse_balance(m).is_ok());
}

fn limit(max_events: u64, window_secs: f64) -> Option<RateLimitDecl> {
    Some(RateLimitDecl::Enabled(RateLimitSettings {
        max_events,
        window_secs,
    }))
}

// spec: HTTP#rate-limiting
#[test]
fn unset_everywhere_is_not_rate_limited() {
    assert_eq!(resolve(&ProxySettings::default(), None).rate_limit, None);
}

// spec: HTTP#resolution
#[test]
fn service_rate_limit_applies_to_a_route_declaring_none() {
    let service = ProxySettings {
        rate_limit: limit(1000, 1.0),
        ..Default::default()
    };
    let r = resolve(&service, Some(&ProxySettings::default()));
    let rl = r
        .rate_limit
        .expect("the service's limit carries to the route");
    assert_eq!(rl.settings.max_events, 1000);
    assert_eq!(rl.settings.window_secs, 1.0);
}

// spec: HTTP#resolution
#[test]
fn route_rate_limit_replaces_the_services_outright() {
    let service = ProxySettings {
        rate_limit: limit(1000, 1.0),
        ..Default::default()
    };
    let route = ProxySettings {
        rate_limit: limit(10, 60.0),
        ..Default::default()
    };
    let rl = resolve(&service, Some(&route))
        .rate_limit
        .expect("the route's limit governs");
    assert_eq!(rl.scope, RateLimitScope::Route);
    // Whole-unit, not field-by-field: the window comes from the route too,
    // rather than being left at the service's 1s.
    assert_eq!(rl.settings.max_events, 10);
    assert_eq!(rl.settings.window_secs, 60.0);
}

// spec: HTTP#resolution
#[test]
fn route_can_switch_off_a_limit_the_service_declared() {
    let service = ProxySettings {
        rate_limit: limit(1000, 1.0),
        ..Default::default()
    };
    let route = ProxySettings {
        rate_limit: Some(RateLimitDecl::Disabled),
        ..Default::default()
    };
    assert_eq!(resolve(&service, Some(&route)).rate_limit, None);
}

// spec: HTTP#resolution
#[test]
fn rate_limit_does_not_disturb_compression_or_balancing() {
    let service = ProxySettings {
        rate_limit: limit(1000, 1.0),
        ..Default::default()
    };
    let r = resolve(&service, None);
    assert!(r.compress.is_some(), "compression stays on by default");
    assert_eq!(r.balance.policy, LbPolicy::RoundRobin);
}

// spec: HTTP#rate-limiting
#[test]
fn rate_limit_parses_durations() {
    let m = map(vec![
        ("max_events", Dynamic::from(10_i64)),
        ("window", Dynamic::from("1s")),
    ]);
    let parsed = parse_rate_limit(m).expect("valid");
    assert_eq!(parsed.max_events, 10);
    assert_eq!(parsed.window_secs, 1.0);

    let fractional = map(vec![
        ("max_events", Dynamic::from(5_i64)),
        ("window", Dynamic::from("500ms")),
    ]);
    assert_eq!(
        parse_rate_limit(fractional).expect("valid").window_secs,
        0.5
    );

    let number = map(vec![
        ("max_events", Dynamic::from(5_i64)),
        ("window", Dynamic::from(1_i64)),
    ]);
    let err = parse_rate_limit(number).expect_err("a number is not a duration");
    assert!(err.to_string().contains("`rate_limit.window`"), "{err}");
}

// spec: HTTP#rate-limiting
#[test]
fn rate_limit_requires_both_fields() {
    let no_window = map(vec![("max_events", Dynamic::from(10_i64))]);
    assert!(parse_rate_limit(no_window).is_err());

    let no_max = map(vec![("window", Dynamic::from("1s"))]);
    assert!(parse_rate_limit(no_max).is_err());

    assert!(parse_rate_limit(map(vec![])).is_err());
}

// spec: HTTP#rate-limiting
#[test]
fn rate_limit_rejects_bad_values() {
    let zero_events = map(vec![
        ("max_events", Dynamic::from(0_i64)),
        ("window", Dynamic::from("1s")),
    ]);
    assert!(parse_rate_limit(zero_events).is_err());

    let negative_events = map(vec![
        ("max_events", Dynamic::from(-1_i64)),
        ("window", Dynamic::from("1s")),
    ]);
    assert!(parse_rate_limit(negative_events).is_err());

    let zero_window = map(vec![
        ("max_events", Dynamic::from(10_i64)),
        ("window", Dynamic::from("0s")),
    ]);
    assert!(parse_rate_limit(zero_window).is_err());

    let negative_window = map(vec![
        ("max_events", Dynamic::from(10_i64)),
        ("window", Dynamic::from("-1s")),
    ]);
    assert!(parse_rate_limit(negative_window).is_err());

    let number_window = map(vec![
        ("max_events", Dynamic::from(10_i64)),
        ("window", Dynamic::from(1_i64)),
    ]);
    assert!(parse_rate_limit(number_window).is_err());

    let unknown_field = map(vec![
        ("max_events", Dynamic::from(10_i64)),
        ("window", Dynamic::from("1s")),
        ("per", Dynamic::from("ip".to_string())),
    ]);
    assert!(parse_rate_limit(unknown_field).is_err());
}

// spec: HTTP#rate-limiting
#[test]
fn rate_limit_rejects_out_of_range_values() {
    let too_many = map(vec![
        ("max_events", Dynamic::from(MAX_MAX_EVENTS as i64 + 1)),
        ("window", Dynamic::from("1s")),
    ]);
    assert!(parse_rate_limit(too_many).is_err());

    // Below the floor: not a rate limit any app could mean.
    let vanishing = map(vec![
        ("max_events", Dynamic::from(10_i64)),
        ("window", Dynamic::from("999us")),
    ]);
    assert!(parse_rate_limit(vanishing).is_err());

    // Above the ceiling.
    let geological = map(vec![
        ("max_events", Dynamic::from(10_i64)),
        ("window", Dynamic::from("1h 1ns")),
    ]);
    assert!(parse_rate_limit(geological).is_err());
}

// spec: HTTP#rate-limiting
#[test]
fn rate_limit_accepts_the_bounds_themselves() {
    let at_bounds = map(vec![
        ("max_events", Dynamic::from(MAX_MAX_EVENTS as i64)),
        ("window", Dynamic::from(MAX_WINDOW)),
    ]);
    assert!(parse_rate_limit(at_bounds).is_ok());

    let at_floor = map(vec![
        ("max_events", Dynamic::from(1_i64)),
        ("window", Dynamic::from(MIN_WINDOW)),
    ]);
    assert!(parse_rate_limit(at_floor).is_ok());
}

// spec: HTTP#rate-limiting
#[test]
fn rate_limit_names_a_misspelled_key_rather_than_the_field_it_displaced() {
    let typo = map(vec![
        ("max_event", Dynamic::from(10_i64)),
        ("window", Dynamic::from("1s")),
    ]);
    let err = parse_rate_limit(typo).expect_err("a misspelled key must throw");
    let msg = err.to_string();
    assert!(
        msg.contains("max_event") && !msg.contains("requires"),
        "the error should name the key that was not recognised, got: {msg}"
    );
}

// spec: HTTP#resolution
#[test]
fn an_inherited_limit_stays_the_services_however_many_routes_take_it() {
    let service = ProxySettings {
        rate_limit: limit(1000, 1.0),
        ..Default::default()
    };
    // Two routes inheriting the same declaration. Both report the service as
    // the declaring level, which is what names them one budget rather than
    // one each: were it otherwise, a service declaring 1000/s and serving
    // three routes would let a client spend 3000/s against its pods, and
    // adding a fourth route would raise that again.
    for route in [ProxySettings::default(), ProxySettings::default()] {
        let rl = resolve(&service, Some(&route))
            .rate_limit
            .expect("inherited");
        assert_eq!(rl.scope, RateLimitScope::Service);
        assert_eq!(rl.settings.max_events, 1000);
    }

    // A route declaring its own is that route's budget, so it is scoped to it.
    let own = ProxySettings {
        rate_limit: limit(10, 1.0),
        ..Default::default()
    };
    let rl = resolve(&service, Some(&own)).rate_limit.expect("own");
    assert_eq!(rl.scope, RateLimitScope::Route);
}

// ---------------------------------------------------------------------------
// Header manipulation
// ---------------------------------------------------------------------------

fn headers(script: &str) -> HeaderSettings {
    let map: Map = rhai::Engine::new()
        .eval::<rhai::Dynamic>(script)
        .expect("script evaluates")
        .try_cast()
        .expect("script yields a map");
    parse_headers(map).expect("declaration is accepted")
}

fn headers_err(script: &str) -> String {
    let map: Map = rhai::Engine::new()
        .eval::<rhai::Dynamic>(script)
        .expect("script evaluates")
        .try_cast()
        .expect("script yields a map");
    parse_headers(map)
        .expect_err("declaration is refused")
        .to_string()
}

fn op(rules: &HeaderRules, name: &str) -> Option<HeaderOp> {
    rules
        .iter()
        .find(|(k, _)| k.as_str().eq_ignore_ascii_case(name))
        .map(|(_, v)| v.clone())
}

// spec: HTTP#header-operations
#[test]
fn both_directions_carry_their_own_operations() {
    let h = headers(
        r#"#{
            request: #{ replace: #{ "Host": "central.internal" } },
            response: #{ replace: #{ "Cache-Control": "no-store" } },
        }"#,
    );
    assert_eq!(
        op(&h.request, "host"),
        Some(HeaderOp::Replace(vec!["central.internal".into()]))
    );
    // The directions are independent: an operation declared in one does not
    // leak into the other.
    assert_eq!(op(&h.request, "cache-control"), None);
    assert_eq!(
        op(&h.response, "cache-control"),
        Some(HeaderOp::Replace(vec!["no-store".into()]))
    );
}

// spec: HTTP#header-operations
#[test]
fn a_declaration_naming_no_direction_is_refused() {
    assert!(headers_err(r#"#{}"#).contains("requires `request`"));
    // A typo is reported as the invented key it is, rather than as a config
    // that named no direction at all.
    let e = headers_err(r#"#{ requests: #{ remove: ["Server"] } }"#);
    assert!(e.contains("unknown") && e.contains("requests"), "{e}");
}

// spec: HTTP#header-operations
#[test]
fn a_direction_naming_no_operation_is_refused() {
    let e = headers_err(r#"#{ response: #{} }"#);
    assert!(e.contains("requires `replace`, `add`, or `remove`"), "{e}");
}

// spec: HTTP#header-operations
#[test]
fn a_value_is_a_string_or_an_array_of_them() {
    // Several values is the case `Set-Cookie` needs, since several cookies
    // cannot be folded into one header.
    let h = headers(
        r#"#{ response: #{ add: #{
            "Set-Cookie": ["a=1", "b=2"],
            "X-One": "just-one",
        } } }"#,
    );
    assert_eq!(
        op(&h.response, "set-cookie"),
        Some(HeaderOp::Add(vec!["a=1".into(), "b=2".into()]))
    );
    // A bare string is the one-element case of the same thing, so the two
    // forms produce the same shape rather than two kinds of value.
    assert_eq!(
        op(&h.response, "x-one"),
        Some(HeaderOp::Add(vec!["just-one".into()]))
    );
}

// spec: HTTP#header-operations
#[test]
fn an_empty_array_is_refused_rather_than_read_as_a_removal() {
    let e = headers_err(r#"#{ response: #{ replace: #{ "X-Thing": [] } } }"#);
    assert!(e.contains("use `remove`"), "{e}");
    let e = headers_err(r#"#{ response: #{ remove: [] } }"#);
    assert!(e.contains("must not be empty"), "{e}");
}

// spec: HTTP#header-operations
#[test]
fn a_second_value_for_a_request_field_that_takes_one_is_refused() {
    let declared = |direction: &str, op: &str, name: &str, value: &str| {
        format!(r#"#{{ {direction}: #{{ {op}: #{{ "{name}": {value} }} }} }}"#)
    };
    for name in ["Host", "host", "User-Agent", "Early-Data"] {
        let e = headers_err(&declared("request", "replace", name, r#"["a", "b"]"#));
        assert!(e.contains("carries only one"), "{name}: {e}");
        // Adding asks for a value beside the one the request may carry.
        for value in [r#""a""#, r#"["a", "b"]"#] {
            let e = headers_err(&declared("request", "add", name, value));
            assert!(e.contains("use `replace`"), "{name}: {e}");
        }
        headers(&declared("request", "replace", name, r#"["a"]"#));
        headers(&declared("request", "replace", name, r#""a""#));
        // A response gives these names no meaning of their own.
        headers(&declared("response", "replace", name, r#"["a", "b"]"#));
        headers(&declared("response", "add", name, r#""a""#));
    }
    for name in ["X-Forwarded-For", "Forwarded", "Via"] {
        headers(&declared("request", "replace", name, r#"["a", "b"]"#));
        headers(&declared("request", "add", name, r#""a""#));
    }
}

// spec: HTTP#header-operations
#[test]
fn leaving_out_a_field_the_proxy_would_make_up_is_refused() {
    let removing =
        |direction: &str, name: &str| format!(r#"#{{ {direction}: #{{ remove: ["{name}"] }} }}"#);
    for (direction, name) in [
        ("request", "Host"),
        ("request", "host"),
        ("response", "Content-Type"),
        ("response", "content-type"),
    ] {
        let e = headers_err(&removing(direction, name));
        assert!(e.contains("use `replace`"), "{direction} {name}: {e}");
    }
    for value in ["", " "] {
        let e = headers_err(&format!(
            r#"#{{ request: #{{ replace: #{{ "Host": "{value}" }} }} }}"#
        ));
        assert!(e.contains("no value"), "{value:?}: {e}");
    }
    // Each is the other direction's to supply, or is supplied rightly.
    for (direction, name) in [
        ("request", "Content-Type"),
        ("response", "Host"),
        ("response", "Date"),
        ("request", "User-Agent"),
    ] {
        headers(&removing(direction, name));
    }
}

// spec: HTTP#header-operations
#[test]
fn a_value_carrying_a_line_ending_is_refused() {
    // Otherwise the value ends its own header and begins another of the
    // declaration's choosing, which is header injection by declaration.
    for (value, named) in [
        (r#""a\r\nX-Evil: yes""#, "carriage return"),
        (r#""a\nX-Evil: yes""#, "line feed"),
    ] {
        let e = headers_err(&format!(
            r#"#{{ response: #{{ replace: #{{ "X-Thing": {value} }} }} }}"#
        ));
        assert!(e.contains(named), "{e}");
    }
}

// spec: HTTP#header-operations
#[test]
fn a_value_carrying_any_other_control_character_is_refused() {
    // The line endings are the injection vector, but the rest are no more
    // writable onto the wire: whatever writes the message rejects or mangles
    // them, long after the declaration was accepted.
    for c in ['\0', '\x0b', '\x0c', '\x1f', '\x7f'] {
        let value = format!("a{c}b");
        assert!(
            header_value(value, "at").is_err(),
            "{c:?} must not be accepted in a header value"
        );
    }
    // A horizontal tab is part of a field value, so it stays acceptable.
    assert!(header_value("a\tb".to_string(), "at").is_ok());
    // As does anything above ASCII, which is obs-text.
    assert!(header_value("café".to_string(), "at").is_ok());
}

// spec: HTTP#header-operations
#[test]
fn a_value_carrying_a_brace_is_refused() {
    // The proxy substitutes a braced word naming its own state — including
    // its environment — so a value carrying one would reach the other side as
    // something other than what was declared.
    for value in ["{env.SECRET}", "{http.request.header.Authorization}", "a{b"] {
        let e = headers_err(&format!(
            r#"#{{ response: #{{ replace: #{{ "X-Thing": "{value}" }} }} }}"#
        ));
        assert!(e.contains("placeholder"), "{value}: {e}");
    }
}

// spec: HTTP#header-operations
#[test]
fn a_wildcard_in_a_name_is_refused() {
    // `*` is a token character, so it passes the field-name grammar, but a
    // proxy reads it in a removal as a wildcard: `*` alone would discard every
    // header on the message, including the ones refused by name above.
    for name in ["*", "X-*", "*-Suffix"] {
        for script in [
            format!(r#"#{{ response: #{{ remove: ["{name}"] }} }}"#),
            format!(r#"#{{ response: #{{ replace: #{{ "{name}": "x" }} }} }}"#),
        ] {
            let e = headers_err(&script);
            assert!(e.contains("no wildcard form"), "{name}: {e}");
        }
    }
}

// spec: HTTP#header-operations
#[test]
fn a_direction_past_the_operation_bound_is_refused() {
    let ops = |n: usize| {
        let names: Vec<String> = (0..n).map(|i| format!(r#""X-H{i}""#)).collect();
        format!(r#"#{{ response: #{{ remove: [{}] }} }}"#, names.join(", "))
    };
    // The bound itself is still a declaration an app could mean.
    assert_eq!(headers(&ops(MAX_HEADER_OPS)).response.len(), MAX_HEADER_OPS);
    let e = headers_err(&ops(MAX_HEADER_OPS + 1));
    assert!(e.contains("more than the"), "{e}");
}

// spec: HTTP#header-operations
#[test]
fn a_value_past_the_length_bound_is_refused() {
    let value = |n: usize| {
        format!(
            r#"#{{ response: #{{ replace: #{{ "X-Thing": "{}" }} }} }}"#,
            "a".repeat(n)
        )
    };
    assert!(headers(&value(MAX_HEADER_VALUE_CHARS)).response.len() == 1);
    let e = headers_err(&value(MAX_HEADER_VALUE_CHARS + 1));
    assert!(e.contains("at most"), "{e}");
}

// spec: HTTP#header-operations
#[test]
fn a_name_outside_the_http_token_characters_is_refused() {
    for name in ["X Thing", "X:Thing", "X\u{e9}"] {
        let e = headers_err(&format!(r#"#{{ response: #{{ remove: ["{name}"] }} }}"#));
        assert!(e.contains("not valid in an HTTP field name"), "{name}: {e}");
    }
    assert!(headers_err(r#"#{ response: #{ remove: [""] } }"#).contains("must not be empty"));
}

// spec: HTTP#header-operations
#[test]
fn the_headers_the_proxy_owns_are_refused() {
    // Keep-alive is the one an app would legitimately reach for, and is
    // served without being asked for; the rest would corrupt the exchange.
    for name in [
        "Connection",
        "keep-alive",
        "Transfer-Encoding",
        "Upgrade",
        "TE",
        "Trailer",
        "Proxy-Authenticate",
        "Proxy-Authorization",
        "Content-Length",
    ] {
        let e = headers_err(&format!(
            r#"#{{ response: #{{ replace: #{{ "{name}": "x" }} }} }}"#
        ));
        assert!(e.contains("belongs to the proxy"), "{name}: {e}");
    }
}

// spec: HTTP#header-operations
#[test]
fn one_name_may_not_carry_two_operations() {
    let e = headers_err(r#"#{ response: #{ replace: #{ "X-A": "1" }, remove: ["X-A"] } }"#);
    assert!(e.contains("more than one operation"), "{e}");
    // Case does not make it a different header, so the contradiction is
    // caught however each was spelled.
    let e = headers_err(r#"#{ response: #{ add: #{ "X-A": "1" }, remove: ["x-a"] } }"#);
    assert!(e.contains("more than one operation"), "{e}");
}

// spec: HTTP#header-operations
#[test]
fn a_name_keeps_the_spelling_it_was_given() {
    let h = headers(r#"#{ response: #{ remove: ["X-Powered-By"] } }"#);
    assert_eq!(
        h.response.clone().into_grouped().remove,
        vec!["X-Powered-By".to_string()]
    );
}

fn with_headers(h: HeaderSettings) -> ProxySettings {
    ProxySettings {
        headers: h,
        ..Default::default()
    }
}

// spec: HTTP#resolution
#[test]
fn a_route_overrides_only_the_headers_it_names() {
    let service = with_headers(headers(
        r#"#{ response: #{ replace: #{
            "Cache-Control": "no-store",
            "X-Service": "kept",
        } } }"#,
    ));
    let route = with_headers(headers(
        r#"#{ response: #{ replace: #{
            "Cache-Control": "public, max-age=31536000",
        } } }"#,
    ));

    let r = resolve(&service, Some(&route)).headers;
    // The header the route named takes the route's value...
    assert_eq!(
        op(&r.response, "cache-control"),
        Some(HeaderOp::Replace(vec!["public, max-age=31536000".into()]))
    );
    // ...and the one only the service named is still in force, so a route
    // does not have to restate the service's headers to add one of its own.
    assert_eq!(
        op(&r.response, "x-service"),
        Some(HeaderOp::Replace(vec!["kept".into()]))
    );
}

// spec: HTTP#resolution
#[test]
fn a_route_may_override_with_a_different_operation() {
    // The route's operation replaces the service's outright rather than
    // combining with it: the header ends up removed, not set-then-removed.
    let service = with_headers(headers(r#"#{ response: #{ add: #{ "X-A": "1" } } }"#));
    let route = with_headers(headers(r#"#{ response: #{ remove: ["X-A"] } }"#));
    let r = resolve(&service, Some(&route)).headers;
    assert_eq!(op(&r.response, "x-a"), Some(HeaderOp::Remove));
}

// spec: HTTP#resolution
#[test]
fn an_override_is_recognised_whatever_the_case() {
    // HTTP field names are case-insensitive, so a route spelling a header
    // differently from the service must still override it rather than
    // resolving to two operations for what is one header on the wire.
    let service = with_headers(headers(r#"#{ request: #{ replace: #{ "Host": "a" } } }"#));
    let route = with_headers(headers(r#"#{ request: #{ replace: #{ "host": "b" } } }"#));
    let r = resolve(&service, Some(&route)).headers;
    assert_eq!(r.request.len(), 1);
    assert_eq!(
        op(&r.request, "host"),
        Some(HeaderOp::Replace(vec!["b".into()]))
    );
    // The spelling reported is the one that won, not the one it displaced.
    assert_eq!(
        r.request
            .clone()
            .into_grouped()
            .replace
            .keys()
            .next()
            .unwrap(),
        "host"
    );
}

// spec: HTTP#resolution
#[test]
fn a_route_declaring_no_headers_inherits_the_services() {
    let service = with_headers(headers(r#"#{ response: #{ remove: ["Server"] } }"#));
    let r = resolve(&service, Some(&ProxySettings::default())).headers;
    assert_eq!(op(&r.response, "server"), Some(HeaderOp::Remove));
    assert_eq!(resolve(&service, None).headers, service.headers);
}

// spec: HTTP#resolution
#[test]
fn headers_do_not_disturb_the_other_settings() {
    // Each setting resolves on its own: declaring headers on a route must not
    // reset the compression or limit it inherits.
    let service = ProxySettings {
        rate_limit: limit(10, 1.0),
        compress: enabled(CompressSettings {
            minimum_length: Some(2048),
            ..Default::default()
        }),
        ..Default::default()
    };
    let route = with_headers(headers(r#"#{ response: #{ remove: ["Server"] } }"#));
    let r = resolve(&service, Some(&route));
    assert_eq!(r.rate_limit.expect("inherited").settings.max_events, 10);
    assert_eq!(r.compress.expect("inherited").minimum_length, 2048);
    assert_eq!(op(&r.headers.response, "server"), Some(HeaderOp::Remove));
}

// spec: HTTP#header-operations
#[test]
fn the_encoding_the_proxy_applied_is_refused() {
    // The handler's response operations run after compression has named the
    // encoding, so a route renaming or removing it would ship a compressed
    // body advertised as something no client can decode.
    for script in [
        r#"#{ response: #{ replace: #{ "Content-Encoding": "identity" } } }"#,
        r#"#{ response: #{ remove: ["content-encoding"] } }"#,
    ] {
        let e = headers_err(script);
        assert!(e.contains("belongs to the proxy"), "{e}");
    }
    // Content-Type is the app's to set: the proxy reads it to decide what to
    // compress but does not own it.
    assert!(
        headers(r#"#{ response: #{ replace: #{ "Content-Type": "text/plain" } } }"#)
            .response
            .len()
            == 1
    );
}

// spec: HTTP#header-operations
#[test]
fn an_empty_operation_map_is_refused() {
    // As much a no-op as an empty `remove`, which already throws: a
    // declaration that looks like it shapes headers must not do nothing.
    for script in [
        r#"#{ response: #{ replace: #{} } }"#,
        r#"#{ response: #{ add: #{} } }"#,
    ] {
        let e = headers_err(script);
        assert!(e.contains("must not be empty"), "{e}");
    }
}

// spec: HTTP#header-operations
#[test]
fn a_name_past_the_length_bound_is_refused() {
    let name = |n: usize| format!(r#"#{{ response: #{{ remove: ["{}"] }} }}"#, "x".repeat(n));
    assert_eq!(headers(&name(MAX_HEADER_NAME_CHARS)).response.len(), 1);
    let e = headers_err(&name(MAX_HEADER_NAME_CHARS + 1));
    assert!(e.contains("at most"), "{e}");
}

// spec: HTTP#header-operations
#[test]
fn an_operation_past_the_value_count_bound_is_refused() {
    // The operation count alone does not bound the declaration: one name may
    // carry an array, so the array is bounded too.
    let values = |n: usize| {
        let vs: Vec<String> = (0..n).map(|i| format!(r#""v{i}""#)).collect();
        format!(
            r#"#{{ response: #{{ add: #{{ "Set-Cookie": [{}] }} }} }}"#,
            vs.join(", ")
        )
    };
    assert_eq!(headers(&values(MAX_HEADER_VALUES_PER_OP)).response.len(), 1);
    let e = headers_err(&values(MAX_HEADER_VALUES_PER_OP + 1));
    assert!(e.contains("one header may carry"), "{e}");
}

// spec: HTTP#header-operations
#[test]
fn layering_lets_a_later_declaration_add_without_discarding() {
    // What a second `headers()` call does. Per name the later one wins; the
    // headers it does not name survive.
    let mut settings =
        headers(r#"#{ response: #{ replace: #{ "Cache-Control": "no-store", "X-Keep": "1" } } }"#);
    settings.layer_over(headers(
        r#"#{
            response: #{ replace: #{ "Cache-Control": "public" } },
            request: #{ remove: ["X-Internal"] },
        }"#,
    ));
    assert_eq!(
        op(&settings.response, "cache-control"),
        Some(HeaderOp::Replace(vec!["public".into()]))
    );
    assert_eq!(
        op(&settings.response, "x-keep"),
        Some(HeaderOp::Replace(vec!["1".into()]))
    );
    // A direction only the later call named is added rather than replacing
    // the other direction's operations.
    assert_eq!(op(&settings.request, "x-internal"), Some(HeaderOp::Remove));
}
