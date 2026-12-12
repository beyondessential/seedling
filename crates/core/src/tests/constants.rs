use super::*;

use crate::defs::{enums::Priority, resource::Resource};

// spec: CONST#host-constants
#[test]
fn available_threads_is_positive() {
    run_test_script_app(
        r#"
        if AVAILABLE_THREADS <= 0 { throw "AVAILABLE_THREADS must be positive non-zero"; }
    "#,
    );
}

// spec: CONST#host-constants
#[test]
fn available_threads_usable_in_scale() {
    run_test_script_app(
        r#"
        app.deployment("workers")
            .scale(1..=AVAILABLE_THREADS);
    "#,
    );
}

// spec: CONST#host-constants
#[test]
fn available_memory_is_positive() {
    run_test_script_app(
        r#"
        if AVAILABLE_MEMORY <= 0 { throw "AVAILABLE_MEMORY must be positive non-zero"; }
    "#,
    );
}

// spec: CONST#host-constants
#[test]
fn cpu_architecture_is_nonempty_string() {
    run_test_script_app(
        r#"
        if type_of(CPU_ARCHITECTURE) != "string" {
            throw "CPU_ARCHITECTURE must be a string";
        }
        if CPU_ARCHITECTURE == "" {
            throw "CPU_ARCHITECTURE must not be empty";
        }
    "#,
    );
}

// spec: CONST#host-constants
#[test]
fn host_has_ipv4_is_bool() {
    run_test_script_app(
        r#"
        if type_of(HOST_HAS_IPV4) != "bool" {
            throw "HOST_HAS_IPV4 must be a bool";
        }
    "#,
    );
}

// spec: CONST#host-constants
#[test]
fn host_has_ipv6_is_bool() {
    run_test_script_app(
        r#"
        if type_of(HOST_HAS_IPV6) != "bool" {
            throw "HOST_HAS_IPV6 must be a bool";
        }
    "#,
    );
}

// spec: CONST#host-constants
#[test]
fn nat64_active_is_bool() {
    run_test_script_app(
        r#"
        if type_of(NAT64_ACTIVE) != "bool" {
            throw "NAT64_ACTIVE must be a bool";
        }
    "#,
    );
}

// spec: CONST#host-constants
#[test]
fn has_snapshots_is_bool() {
    run_test_script_app(
        r#"
        if type_of(HAS_SNAPSHOTS) != "bool" {
            throw "HAS_SNAPSHOTS must be a bool";
        }
    "#,
    );
}

// spec: CONST#host-constants
#[test]
fn node_name_is_string() {
    run_test_script_app(
        r#"
        if type_of(NODE_NAME) != "string" {
            throw "NODE_NAME must be a string";
        }
    "#,
    );
}

// spec: CONST#host-constants
#[test]
fn timezone_is_nonempty_string() {
    run_test_script_app(
        r#"
        if type_of(TIMEZONE) != "string" {
            throw "TIMEZONE must be a string";
        }
        if TIMEZONE == "" {
            throw "TIMEZONE must not be empty";
        }
    "#,
    );
}

// spec: CONST#host-constants
#[test]
fn proxy_source_subnets_are_ipv6_subnets() {
    run_test_script_app(
        r#"
        if PROXY_SOURCE_SUBNETS.is_empty() {
            throw "PROXY_SOURCE_SUBNETS must not be empty";
        }
        for subnet in PROXY_SOURCE_SUBNETS {
            if subnet.family() != 6 {
                throw "PROXY_SOURCE_SUBNETS must hold IPv6 subnets";
            }
        }
        let proxy = PROXY_SOURCE_SUBNETS[0];
        if !proxy.contains(std::parse_ip_address("fd5e:0:0:ff00::2")) {
            throw "PROXY_SOURCE_SUBNETS must hold the proxy's addresses";
        }
        if `${proxy}` != "fd5e:0:0:ff00::/64" {
            throw `PROXY_SOURCE_SUBNETS reads as ${proxy}`;
        }
    "#,
    );
}

// spec: CONST#host-constants
#[test]
fn proxy_source_subnets_are_the_hosts_own() {
    let host = crate::sysconst::SystemFacts {
        proxy_source_subnets: vec!["fd5e:1234:5678:ff00::/64".parse().unwrap()],
        ..facts()
    };
    let constants = crate::defs::constants(&host).expect("the constants are read");
    let subnets = constants["PROXY_SOURCE_SUBNETS"]
        .clone()
        .try_cast::<rhai::Array>()
        .expect("an array");
    let subnets: Vec<ipnet::IpNet> = subnets
        .into_iter()
        .map(|value| {
            ipnet::IpNet::from(
                value
                    .try_cast::<crate::defs::ip::IpSubnet>()
                    .expect("an IpSubnet"),
            )
        })
        .collect();
    assert_eq!(
        subnets,
        vec!["fd5e:1234:5678:ff00::/64".parse::<ipnet::IpNet>().unwrap()]
    );
}

// spec: CONST#onupdate
#[test]
fn on_update_rolling() {
    let app = run_test_script_app(
        r#"
        app.deployment("web")
            .on_update(OnUpdate.Rolling);
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == defs::resource::ResourceKind::Deployment && &*id.name == "web")
        .unwrap();
    if let defs::resource::Resource::Deployment(dep) = &def.resources[id] {
        let dep_def = dep.def.lock();
        assert!(matches!(dep_def.on_update, defs::enums::OnUpdate::Rolling));
    } else {
        panic!("expected Deployment");
    }
}

// spec: CONST#onupdate
#[test]
fn on_update_replace() {
    let app = run_test_script_app(
        r#"
        app.deployment("web")
            .on_update(OnUpdate.Replace);
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == defs::resource::ResourceKind::Deployment && &*id.name == "web")
        .unwrap();
    if let defs::resource::Resource::Deployment(dep) = &def.resources[id] {
        let dep_def = dep.def.lock();
        assert!(matches!(dep_def.on_update, defs::enums::OnUpdate::Replace));
    } else {
        panic!("expected Deployment");
    }
}

// spec: CONST#onterminate
#[test]
fn on_terminate_recreate() {
    let app = run_test_script_app(
        r#"
        app.deployment("web")
            .on_terminate(OnTerminate.Recreate);
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == defs::resource::ResourceKind::Deployment && &*id.name == "web")
        .unwrap();
    if let defs::resource::Resource::Deployment(dep) = &def.resources[id] {
        let dep_def = dep.def.lock();
        assert!(matches!(
            dep_def.on_terminate,
            defs::enums::OnTerminate::Recreate
        ));
    } else {
        panic!("expected Deployment");
    }
}

// spec: CONST#onexit
#[test]
fn on_exit_restart() {
    let app = run_test_script_app(
        r#"
        app.deployment("web")
            .image("docker.io/library/nginx:latest")
            .on_exit(OnExit.Restart);
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == defs::resource::ResourceKind::Deployment && &*id.name == "web")
        .unwrap();
    if let defs::resource::Resource::Deployment(dep) = &def.resources[id] {
        let dep_def = dep.def.lock();
        let pod = dep_def.pod.lock();
        let container = pod.container.lock();
        assert!(matches!(
            container.on_exit,
            Some(defs::enums::OnExit::Restart)
        ));
    } else {
        panic!("expected Deployment");
    }
}

// spec: CONST#onexit
#[test]
fn on_exit_terminate() {
    let app = run_test_script_app(
        r#"
        app.deployment("web")
            .image("docker.io/library/nginx:latest")
            .on_exit(OnExit.Terminate);
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == defs::resource::ResourceKind::Deployment && &*id.name == "web")
        .unwrap();
    if let defs::resource::Resource::Deployment(dep) = &def.resources[id] {
        let dep_def = dep.def.lock();
        let pod = dep_def.pod.lock();
        let container = pod.container.lock();
        assert!(matches!(
            container.on_exit,
            Some(defs::enums::OnExit::Terminate)
        ));
    } else {
        panic!("expected Deployment");
    }
}

// spec: CONST#onexit
#[test]
fn on_exit_restart_on_failure() {
    let app = run_test_script_app(
        r#"
        app.deployment("web")
            .image("docker.io/library/nginx:latest")
            .on_exit(OnExit.RestartOnFailure);
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == defs::resource::ResourceKind::Deployment && &*id.name == "web")
        .unwrap();
    if let defs::resource::Resource::Deployment(dep) = &def.resources[id] {
        let dep_def = dep.def.lock();
        let pod = dep_def.pod.lock();
        let container = pod.container.lock();
        assert!(matches!(
            container.on_exit,
            Some(defs::enums::OnExit::RestartOnFailure)
        ));
    } else {
        panic!("expected Deployment");
    }
}

// spec: CONST#resourcetype
#[test]
fn resource_type_enum_variants_accessible() {
    run_test_script_app(
        r#"
        let _p = ResourceType.Parameter;
        let _s = ResourceType.Service;
        let _h = ResourceType.HttpService;
        let _i = ResourceType.Ingress;
        let _d = ResourceType.Deployment;
        let _j = ResourceType.Job;
        let _v = ResourceType.Volume;
        let _ev = ResourceType.ExternalVolume;
        let _a = ResourceType.Action;
    "#,
    );
}

// spec: CONST#priority
#[test]
fn priority_exposes_the_four_levels() {
    run_test_script_app(
        r#"
        for level in ["Critical", "Elevated", "Normal", "Low"] {
            if !Priority.contains(level) {
                throw "Priority is missing " + level;
            }
        }
    "#,
    );
}

// spec: DEP#priority
#[test]
fn deployment_accepts_every_priority_level() {
    let app = run_test_script_app(
        r#"
        app.deployment("api").image("docker.io/library/nginx:1").priority(Priority.Critical);
        app.deployment("sync").image("docker.io/library/nginx:1").priority(Priority.Elevated);
        app.deployment("web").image("docker.io/library/nginx:1").priority(Priority.Normal);
        app.deployment("batch").image("docker.io/library/nginx:1").priority(Priority.Low);
    "#,
    );
    let def = app.def.load();
    let levels: std::collections::BTreeMap<String, Priority> = def
        .resources
        .iter()
        .filter_map(|(id, r)| match r {
            Resource::Deployment(d) => Some((id.name.as_str().to_owned(), d.def.lock().priority)),
            _ => None,
        })
        .collect();
    assert_eq!(levels["api"], Priority::Critical);
    assert_eq!(levels["sync"], Priority::Elevated);
    assert_eq!(levels["web"], Priority::Normal);
    assert_eq!(levels["batch"], Priority::Low);
}

// spec: DEP#priority
#[test]
fn a_deployment_that_declares_no_priority_is_normal() {
    let app = run_test_script_app(r#"app.deployment("web").image("docker.io/library/nginx:1");"#);
    let def = app.def.load();
    let (_, resource) = def
        .resources
        .iter()
        .find(|(id, _)| id.name.as_str() == "web")
        .expect("deployment should exist");
    let Resource::Deployment(d) = resource else {
        panic!("expected a deployment");
    };
    assert_eq!(d.def.lock().priority, Priority::Normal);
}

// spec: DEP#priority
// Priority is declared on Deployments only, so the method does not exist on a
// Job and calling it is an evaluation error rather than a silent no-op.
#[test]
fn priority_is_not_available_on_a_job() {
    let err = run_test_script_err(
        r#"app.job("migrate").image("docker.io/library/nginx:1").priority(Priority.Critical);"#,
    );
    let msg = err.to_string();
    assert!(
        msg.contains("priority") && msg.contains("Job"),
        "error should name the unavailable method and the type it is missing from, got: {msg}"
    );
}

// spec: DEP#priority
#[test]
fn priority_is_chainable_with_other_builders() {
    let app = run_test_script_app(
        r#"
        app.deployment("api")
            .image("docker.io/library/nginx:1")
            .priority(Priority.Critical)
            .scale(2);
    "#,
    );
    let def = app.def.load();
    let (_, resource) = def
        .resources
        .iter()
        .find(|(id, _)| id.name.as_str() == "api")
        .expect("deployment should exist");
    let Resource::Deployment(d) = resource else {
        panic!("expected a deployment");
    };
    let d = d.def.lock();
    assert_eq!(d.priority, Priority::Critical);
    assert_eq!(*d.scale.start(), 2);
}

fn facts() -> crate::sysconst::SystemFacts {
    crate::sysconst::SystemFacts {
        available_threads: Some(4),
        available_memory: Ok(1 << 30),
        node_name: Ok("host".to_owned()),
        ..crate::sysconst::SystemFacts::default()
    }
}

// spec: CONST#host-constants
#[test]
fn undetermined_memory_fails_the_evaluation() {
    let undetermined = crate::sysconst::SystemFacts {
        available_memory: Err("no meminfo".to_owned()),
        ..facts()
    };
    let err = crate::defs::constants(&undetermined).expect_err("the evaluation fails");
    assert!(err.contains("AVAILABLE_MEMORY"), "{err}");
}

// spec: CLI#check-host-constants
#[test]
fn undetermined_memory_is_left_out_where_only_a_read_fails() {
    let undetermined = crate::sysconst::SystemFacts {
        available_memory: Err("no meminfo".to_owned()),
        undetermined: crate::sysconst::Undetermined::FailsRead,
        ..facts()
    };
    let constants = crate::defs::constants(&undetermined).expect("the constants are read");
    assert!(!constants.contains_key("AVAILABLE_MEMORY"));
    assert_eq!(
        constants["NODE_NAME"].clone().into_string().unwrap(),
        "host"
    );
}

// spec: CONST#host-constants
#[test]
fn an_undetermined_node_name_fails_the_evaluation() {
    let undetermined = crate::sysconst::SystemFacts {
        node_name: Err("no hostname".to_owned()),
        ..facts()
    };
    let err = crate::defs::constants(&undetermined).expect_err("the evaluation fails");
    assert!(err.contains("NODE_NAME"), "{err}");
}

// spec: CONST#host-constants
#[test]
fn undetermined_threads_read_as_one() {
    let undetermined = crate::sysconst::SystemFacts {
        available_threads: None,
        ..facts()
    };
    let constants = crate::defs::constants(&undetermined).expect("the constants are read");
    assert_eq!(constants["AVAILABLE_THREADS"].as_int(), Ok(1));
    assert_eq!(
        constants["NODE_NAME"].clone().into_string().unwrap(),
        "host"
    );
}

// spec: CONST#constant-lifetime
#[test]
fn a_function_reads_constants_and_enums() {
    let app = run_test_script_app(
        r#"
        fn half() { AVAILABLE_MEMORY / 2 }
        fn critical() { Priority.Critical }
        fn idle() { IDLE_CMD }
        if half() * 2 != AVAILABLE_MEMORY { throw "half"; }
        if idle() != IDLE_CMD { throw "idle"; }
        let f = || [1].map(|v| TIMEZONE);
        if f.call()[0] != TIMEZONE { throw "closure"; }
        app.deployment("api").image("docker.io/library/nginx:1").priority(critical());
    "#,
    );
    let def = app.def.load();
    let priority = def.resources.values().find_map(|r| match r {
        Resource::Deployment(d) => Some(d.def.lock().priority),
        _ => None,
    });
    assert_eq!(priority, Some(Priority::Critical));
}

// spec: CONST#constant-lifetime
#[test]
fn a_variable_or_parameter_shadows_a_constant() {
    run_test_script_app(
        r#"
        fn given(AVAILABLE_THREADS) { AVAILABLE_THREADS }
        fn local() { let NODE_NAME = "inner"; NODE_NAME }
        if given(-3) != -3 { throw "parameter"; }
        if local() != "inner" { throw "local"; }
        let TIMEZONE = "Mars/Olympus";
        if TIMEZONE != "Mars/Olympus" { throw "top level"; }
    "#,
    );
}

// spec: CONST#constant-lifetime
#[test]
fn a_constant_cannot_be_changed() {
    for script in [
        "AVAILABLE_THREADS = 5;",
        "fn f() { AVAILABLE_THREADS += 1; } f();",
        "IDLE_CMD.push(\"x\");",
        "fn f() { IDLE_CMD[0] = \"x\"; } f();",
    ] {
        let err = run_test_script_err(script);
        let message = err.to_string();
        assert!(
            message.contains("constant") || message.contains("Constant"),
            "{script}: {message}"
        );
    }
}
