use std::{net::Ipv6Addr, sync::Arc, time::Duration};

use jiff::Timestamp;
use seedling_protocol::{
    events::EventSenderWithActor,
    names::{AppName, ForwardId},
};
use tokio::{
    io::AsyncBufReadExt as _,
    sync::{mpsc, watch},
};

use super::{ForwardEntry, ForwardProto, end_forwards_of_app, end_undeclared_forwards};
use crate::oi::test_support::{TestOi, loopback};

fn tcp_forward(
    oi: &TestOi,
    app: &str,
    service: &str,
    port: u16,
    target_port: u16,
) -> (ForwardId, watch::Receiver<bool>) {
    let (stop_tx, stop_rx) = watch::channel(false);
    let forward_id = ForwardId::generate();
    let (app, service) = (AppName::new(app).unwrap(), service.to_owned());
    let _ = target_port;
    oi.state
        .forwards
        .lock()
        .register(1, |forward_key| ForwardEntry {
            forward_id,
            forward_key,
            conn_id: 1,
            app,
            service,
            port,
            proto: ForwardProto::Tcp,
            target_addr: Ipv6Addr::LOCALHOST,
            opened_at: Timestamp::now(),
            actor: None,
            stop_tx,
            udp_tx: None,
            status_tx: mpsc::channel(4).0,
            udp_dropped: 0,
        })
        .unwrap();
    (forward_id, stop_rx)
}

// spec: FWD#forward-lifetime
#[test]
fn every_forward_of_an_app_that_leaves_installed_ends_and_other_apps_keep_theirs() {
    let oi = TestOi::new();
    let (_, gone) = tcp_forward(&oi, "demo", "db", 5432, 0);
    let (_, kept) = tcp_forward(&oi, "other", "db", 5432, 0);

    end_forwards_of_app(&oi.state, "demo");
    assert!(*gone.borrow(), "the forward did not end");
    assert!(!*kept.borrow(), "another app's forward ended");
    assert_eq!(oi.state.forwards.lock().count(), 1);
}

// spec: FWD#forward-lifetime
#[test]
fn a_new_resource_graph_ends_only_the_forwards_it_leaves_with_nowhere_to_go() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        serde_json::json!({
            "app": "demo",
            "script": r#"
                let db = app.service("database", 5432);
                app.deployment("pgdb").image("docker.io/library/postgres:16").tcp(5432, db);
                let dns = app.service("dns", 53);
                app.deployment("resolver").image("docker.io/library/unbound:1").udp(53, dns);
                app.service("web", 80).http();
            "#,
        }),
    )
    .unwrap();
    let forward = |service: &str, port| tcp_forward(&oi, "demo", service, port, 0).1;
    let kept = [forward("database", 5432), forward("web", 80)];
    let gone = forward("queue", 5432);
    let moved = forward("database", 9999);
    let other_protocol = forward("dns", 53);

    end_undeclared_forwards(&oi.state, "demo");
    assert!(kept.iter().all(|stop| !*stop.borrow()));
    assert!(*gone.borrow(), "the service is not declared");
    assert!(*moved.borrow(), "the service has another port");
    assert!(
        *other_protocol.borrow(),
        "the service does not carry the protocol"
    );
}

// spec: FWD#requesting-a-forward
#[test]
fn a_forward_names_a_service_and_takes_its_port() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        serde_json::json!({
            "app": "demo",
            "script": r#"
                app.service("web", 80).http();
                app.service("unbound", 5432);
            "#,
        }),
    )
    .unwrap();
    oi.install("demo");
    let start = |service: &'static str, proto: &'static str| {
        let state = Arc::clone(&oi.state);
        oi.block_on(async move {
            let link = loopback().await;
            let (mut client_send, client_recv) = link.client.open_bi().await.unwrap();
            client_send.write_all(b"x").await.unwrap();
            let (send, recv) = link.server.accept_bi().await.unwrap();
            let request = serde_json::json!({
                "method": "/forwards/start",
                "params": { "app": "demo", "service": service, "proto": proto },
            });
            let events = EventSenderWithActor::new(state.event_tx.clone(), Default::default());
            let session = tokio::spawn(super::session::forward_port_session(
                link.server.clone(),
                send,
                recv,
                serde_json::to_vec(&request).unwrap(),
                Arc::clone(&state),
                events,
            ));
            let mut lines = tokio::io::BufReader::new(client_recv).lines();
            let answer = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
                .await
                .expect("an answer")
                .unwrap()
                .expect("a line");
            let ports: Vec<u16> = {
                let forwards = state.forwards.lock().list(None);
                forwards.iter().map(|f| f.port).collect()
            };
            client_send.finish().unwrap();
            tokio::time::timeout(Duration::from_secs(5), session)
                .await
                .expect("the session ends with its request")
                .unwrap();
            let answer: serde_json::Value = serde_json::from_str(&answer).unwrap();
            (answer["error"]["code"].as_str().map(str::to_owned), ports)
        })
    };

    assert_eq!(start("web", "tcp"), (None, vec![80]));
    let refused = (Some("not_found".to_owned()), vec![]);
    assert_eq!(start("web", "udp"), refused);
    assert_eq!(start("unbound", "tcp"), refused, "no pod binds it");
    assert_eq!(start("nope", "tcp"), refused);
}

// spec: FWD#tcp-tunnelling
#[test]
fn a_stream_naming_no_live_forward_is_reset_not_finished() {
    let oi = TestOi::new();
    oi.block_on(async {
        let link = loopback().await;
        let (mut client_send, mut client_recv) = link.client.open_bi().await.unwrap();
        client_send.write_all(b"x").await.unwrap();
        let (send, recv) = link.server.accept_bi().await.unwrap();

        super::session::handle_forward_stream(
            (send, recv),
            ForwardId::generate().to_string(),
            Vec::new(),
            Arc::clone(&oi.state),
        )
        .await;

        let read = tokio::time::timeout(Duration::from_secs(5), client_recv.read_to_end(1024))
            .await
            .expect("the stream was neither reset nor finished");
        assert!(
            matches!(
                read,
                Err(noq::ReadToEndError::Read(noq::ReadError::Reset(_)))
            ),
            "a finished stream reads as a complete transfer: {read:?}"
        );
    });
}

// spec: FWD#forward-lifetime
#[test]
fn a_tunnelled_connection_ends_with_its_forward() {
    let oi = TestOi::new();
    oi.block_on(async {
        let service = tokio::net::TcpListener::bind("[::1]:0").await.unwrap();
        let port = service.local_addr().unwrap().port();
        // The service accepts and then holds the connection open.
        let held = tokio::spawn(async move {
            let (conn, _) = service.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(30)).await;
            drop(conn);
        });

        let (forward_id, _) = tcp_forward(&oi, "demo", "db", port, port);
        // Aim the forward at the listener's port.
        let link = loopback().await;
        let (mut client_send, mut client_recv) = link.client.open_bi().await.unwrap();
        client_send.write_all(b"x").await.unwrap();
        let (send, recv) = link.server.accept_bi().await.unwrap();

        let state = Arc::clone(&oi.state);
        let relay = tokio::spawn(async move {
            super::session::handle_forward_stream(
                (send, recv),
                forward_id.to_string(),
                Vec::new(),
                state,
            )
            .await;
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            !relay.is_finished(),
            "the relay ended before its forward did"
        );

        end_forwards_of_app(&oi.state, "demo");
        tokio::time::timeout(Duration::from_secs(5), relay)
            .await
            .expect("the relay outlived its forward")
            .unwrap();
        let read = client_recv.read_to_end(1024).await;
        assert!(
            read.is_err(),
            "the tunnelled connection was finished, not cut"
        );
        held.abort();
    });
}
