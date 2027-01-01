use clap::Parser;
use seedling_protocol::mesh::{
    Node, NodeSummary, PathUse, RelaySettings, Relaying, Removal, RemovalState,
};

use super::*;
use crate::output::written;

#[derive(Parser)]
struct TestCli {
    #[command(subcommand)]
    command: MeshCommand,
}

fn parses(args: &str) -> bool {
    TestCli::try_parse_from(["t"].into_iter().chain(args.split_whitespace())).is_ok()
}

fn node(id: &str, description: Option<&str>) -> NodeSummary {
    NodeSummary {
        node_id: id.into(),
        mesh_name: format!("{id}.mesh.internal"),
        description: description.map(str::to_owned),
        node_type: Some(NodeType::HostSigner),
        dormant: false,
    }
}

// spec: CLI#mesh
#[test]
fn a_removal_is_made_only_with_the_review_it_was_agreed_from() {
    assert!(parses("remove n --revoked --keep a --keep b --undo c"));
    assert!(parses("remove n --retired --keep-all --undo-all"));
    assert!(parses("remove n --yes --review r"));
    assert!(!parses("remove n --yes"));
    assert!(!parses("remove n --retired --revoked"));
    assert!(!parses("remove n --revoked --keep a --keep-all"));
}

#[test]
fn a_description_is_given_or_taken_away() {
    assert!(parses("describe Clinic"));
    assert!(parses("describe --clear"));
    assert!(!parses("describe"));
    assert!(!parses("describe Clinic --clear"));
}

// spec: CLI#mesh
#[test]
fn a_ticket_goes_alone_to_standard_output() {
    let issued: IssuedInvite = serde_json::from_value(json!({
        "invite_id": "i", "node_type": "host_member", "held_for": null,
        "issued_at": "2026-12-26T00:00:00Z", "expires_at": "2026-12-27T00:00:00Z",
        "ticket": "seedling-ticket-1.abc",
    }))
    .unwrap();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    show::ticket(&issued, &mut out, &mut err).unwrap();
    assert_eq!(out, b"seedling-ticket-1.abc\n");
    let err = String::from_utf8(err).unwrap();
    assert!(err.contains("2026-12-27T00:00:00Z") && err.contains("host member"));
    assert!(!err.contains("abc"));
}

fn nodes<const N: usize>(nodes: [Node; N]) -> String {
    let listed = NodesResult {
        nodes: nodes.into(),
        unlisted: 0,
    };
    written(|out| show::nodes(&listed, out))
}

fn entry(route: &str, change: Value) -> Node {
    let mut entry = json!({
        "node_id": "n", "mesh_name": "n.mesh.internal", "description": "Clinic",
        "node_type": "host_signer", "dormant": false, "mesh_address": "fd6d:6573:6800::1",
        "route": route, "last_connected_at": "2026-12-25T10:00:00Z",
        "last_heard_at": "2026-12-26T00:00:00Z",
        "admitted_by": node("c", Some("Central")), "admitted_by_revoked": false,
        "addresses": ["clinic.example"], "relays": [],
    });
    let changes = change.as_object().unwrap().clone();
    entry.as_object_mut().unwrap().extend(changes);
    serde_json::from_value(entry).unwrap()
}

// spec: CLI#mesh
#[test]
fn a_node_that_is_idle_is_not_shown_as_out_of_reach() {
    let shown = |node| nodes([node]);
    assert_eq!(
        shown(entry("idle", json!({}))),
        "\
Clinic (n.mesh.internal)  host signer  idle, last connected 2026-12-25T10:00:00Z
    last heard from 2026-12-26T00:00:00Z
    let in by Central (c.mesh.internal)
    fd6d:6573:6800::1  n
    also tried at clinic.example
"
    );
    let gone = shown(entry(
        "none",
        json!({"dormant": true, "admitted_by_revoked": true, "last_connected_at": null}),
    ));
    for said in ["unreachable, never connected", "30 days", "lost or stolen"] {
        assert!(gone.contains(said), "{gone}");
    }
}

// spec: CLI#mesh
#[test]
fn a_node_that_another_version_keeps_apart_is_not_shown_as_out_of_reach() {
    let shown = |change| nodes([entry("none", change)]);
    let unread = shown(json!({"unread": true, "node_type": null}));
    assert!(unread.contains("has to be upgraded first"), "{unread}");
    let apart = shown(json!({"incompatible": true}));
    assert!(apart.contains("does not work with"), "{apart}");
    for shown in [unread, apart] {
        assert!(!shown.contains("unreachable"), "{shown}");
    }
}

// spec: CLI#mesh
#[test]
fn a_node_that_another_version_keeps_apart_is_marked_while_idle_or_dormant() {
    let shown = |route, change| nodes([entry(route, change)]);
    let idle = shown("idle", json!({"incompatible": true}));
    assert!(
        idle.contains("idle, version does not work with this server's, last connected"),
        "{idle}"
    );
    let dormant = shown("none", json!({"incompatible": true, "dormant": true}));
    for said in ["does not work with", "30 days"] {
        assert!(dormant.contains(said), "{dormant}");
    }
    assert!(!dormant.contains("unreachable"), "{dormant}");
    let unread = shown("idle", json!({"unread": true, "node_type": null}));
    assert!(unread.contains("has to be upgraded first"), "{unread}");
    assert!(!unread.contains("idle"), "{unread}");
}

// spec: CLI#mesh
// spec: MSHM#listing-nodes
#[test]
fn a_node_kept_off_a_network_comes_with_the_command_that_allows_it() {
    let shown = |route, change| nodes([entry(route, change)]);
    let command = "seedling-ctl mesh addresses n clinic.example <address>";
    let over = |address: &str, network: &str| json!({"address": address, "network": network});
    let tailscale = over("100.64.0.22", "tailscale");
    let containers = over("[2001:db8::1]:7000", "containers");
    let over_tailscale = "which lead over Tailscale\n        100.64.0.22\n";
    let to_containers = "which lead to this server's own containers\n        [2001:db8::1]:7000\n";

    let both = json!({"addresses_left_out": [containers, tailscale.clone()]});
    let both = shown("none", both);
    for said in [over_tailscale, to_containers, command] {
        assert!(both.contains(said), "{said} in {both}");
    }

    let one = shown("none", json!({"addresses_left_out": [tailscale]}));
    assert!(one.contains(over_tailscale), "{one}");
    assert!(!one.contains("containers"), "{one}");

    let none = shown("none", json!({}));
    assert!(!none.contains("not tried"), "{none}");
    assert!(!none.contains("mesh addresses"), "{none}");
}

// spec: CLI#mesh
#[test]
fn a_relayed_node_comes_with_its_relays_in_order() {
    let relays = [node("a", Some("Facility A")), node("c", None)];
    let mut relayed = entry("relayed", json!({ "relays": relays }));
    let first = "Clinic (n.mesh.internal)  host signer  connected through \
                 Facility A (a.mesh.internal), c.mesh.internal";
    let shown = nodes([relayed.clone()]);
    assert!(shown.starts_with(&format!("{first}\n")), "{shown}");
    // spec: MSHM#listing-nodes
    relayed.relays_unlisted = 4;
    let shown = nodes([relayed]);
    assert!(
        shown.starts_with(&format!("{first} and 4 more\n")),
        "{shown}"
    );
}

// spec: CLI#mesh
// spec: MSHM#long-lists
#[test]
fn what_the_server_had_no_room_for_is_counted() {
    let mut listed = NodesResult {
        nodes: vec![entry("direct", json!({}))],
        unlisted: 1234,
    };
    let shown = written(|out| show::nodes(&listed, out));
    assert!(shown.ends_with("\nand 1234 more\n"), "{shown}");
    listed.nodes.clear();
    let shown = written(|out| show::nodes(&listed, out));
    assert_eq!(shown, "and 1234 more\n");

    let left = LeaveResult {
        told: Some(vec![node("c", None)]),
        told_unlisted: 2,
    };
    let shown = written(|out| show::told(&left, "this server has left", out));
    assert!(shown.ends_with(": c.mesh.internal and 2 more\n"), "{shown}");
}

fn pair(one: &str, usage: PathUse, rate: u64, carried: u64) -> RelayedPair {
    RelayedPair {
        nodes: [node(one, Some("Facility")), node("c", None)],
        usage,
        rate,
        carried,
    }
}

// spec: CLI#mesh
#[test]
fn relaying_is_shown_with_its_limit_and_its_pairs() {
    let shown = |enabled, limit, rate, pairs: &[RelayedPair]| {
        let relaying = Relaying {
            settings: RelaySettings { enabled, limit },
            rate,
        };
        written(|out| show::relaying(&relaying, pairs, out))
    };
    let pairs = [
        pair("a", PathUse::InUse, 2_940_000, 3 << 20),
        pair("b", PathUse::Backup, 0, 100),
    ];
    assert_eq!(
        shown(true, Some(10_000_000), 3_400_000, &pairs),
        "\
Relaying is on, 3.4 Mbit/s of 10 Mbit/s.
This server is relaying between:
    Facility (a.mesh.internal) and c.mesh.internal  2.9 Mbit/s, 3.0 MiB in the last 24 hours
    Facility (b.mesh.internal) and c.mesh.internal  backup, 100 B in the last 24 hours
"
    );
    let first = |shown: String| shown.lines().next().unwrap().to_owned();
    let on = first(shown(true, None, 12_300, &pairs));
    assert_eq!(on, "Relaying is on, 12.3 kbit/s.");
    assert_eq!(first(shown(false, None, 0, &[])), "Relaying is off.");
    let off = first(shown(false, Some(500_000), 0, &[]));
    assert_eq!(off, "Relaying is off, with a limit of 500 kbit/s while on.");
    assert!(shown(true, None, 0, &[]).contains("no other nodes"));
    for (bits, said) in [
        (999, "999 bit/s"),
        (999_940, "999.9 kbit/s"),
        (999_960, "1 Mbit/s"),
        (999_960_000, "1 Gbit/s"),
    ] {
        let line = first(shown(true, None, bits, &[]));
        assert_eq!(line, format!("Relaying is on, {said}."));
    }

    let stopping = written(|out| show::cut_off(&pairs, out));
    for said in ["cut off", "a.mesh.internal", "b.mesh.internal"] {
        assert!(stopping.contains(said), "{stopping}");
    }
}

// spec: CLI#mesh
#[test]
fn a_limit_is_given_in_megabits_or_taken_away() {
    let limit = |given: &str| {
        let parsed = TestCli::try_parse_from(["t", "relaying", "limit", given]).ok()?;
        match parsed.command {
            MeshCommand::Relaying {
                command: Some(RelayingCommand::Limit { limit, .. }),
            } => Some(limit),
            _ => panic!("another command"),
        }
    };
    for (given, bits) in [
        ("10", Some(Some(10_000_000))),
        ("2.9", Some(Some(2_900_000))),
        ("0.5", Some(Some(500_000))),
        ("--clear", Some(None)),
        ("0", None),
        ("-1", None),
        ("0.0000001", None),
        ("inf", None),
        ("NaN", None),
        ("fast", None),
    ] {
        assert_eq!(limit(given), bits, "{given}");
    }
    assert!(!parses("relaying limit"));
    assert!(!parses("relaying limit 10 --clear"));
    assert!(parses("relaying"));
    assert!(parses("relaying off"));
}

// spec: CLI#mesh
#[test]
fn a_removal_awaiting_an_operator_comes_with_the_command_that_confirms_it() {
    let removal = |state| Removal {
        node: node("old", None),
        state,
        signers: vec![node("c", Some("Central"))],
        signers_unlisted: 0,
        reason: Some(Reason::Revoked),
        keep: vec!["a".into(), "b".into()],
        undo: vec!["d".into()],
        choices_unlisted: 0,
    };
    let shown = |removal| {
        let listed = RemovalsResult {
            removals: vec![removal],
            unlisted: 0,
        };
        written(|out| show::removals(&listed, out))
    };
    let pending = removal(RemovalState::Pending);
    assert_eq!(
        shown(pending.clone()),
        "\
Central (c.mesh.internal) has removed old.mesh.internal, as lost or stolen.
    host signer  old
    This server still trusts it, until you remove it here too.
    To keep it, run: seedling-ctl mesh removals dismiss old
    To remove it here too, run: seedling-ctl mesh remove old --revoked --keep a --keep b --undo d
"
    );
    let removed = shown(removal(RemovalState::Removed));
    assert!(!removed.contains("run:"), "{removed}");

    // spec: MSHM#listing-removals
    let cut = shown(Removal {
        signers_unlisted: 2,
        choices_unlisted: 30,
        ..pending
    });
    for said in [
        "(c.mesh.internal) and 2 more have removed",
        "leaves out 30 more",
    ] {
        assert!(cut.contains(said), "{cut}");
    }
}

// spec: CLI#mesh
#[test]
fn a_review_shows_what_becomes_of_everything_in_it() {
    let mut review: Review = serde_json::from_value({
        let of = |id: &str, more: Value| {
            let mut of = serde_json::to_value(node(id, None)).unwrap();
            let more = more.as_object().unwrap().clone();
            of.as_object_mut().unwrap().extend(more);
            of
        };
        let signer = node("s", Some("Stolen"));
        json!({
            "review": "r", "node": signer, "node_is_unread": false,
            "unread": [of("u", json!({"node_type": null}))],
            "admitted": [
                of("a", json!({"admitted_by": signer, "kept": true})),
                of("b", json!({"admitted_by": node("a", None), "kept": false})),
            ],
            "admitted_unlisted": 0, "removed_unlisted": 0,
            "removed": [
                of("c", json!({"removed_by": signer, "undone": true, "trusted_after": true})),
                of("d", json!({"removed_by": signer, "undone": true, "trusted_after": false})),
                of("e", json!({"removed_by": signer, "undone": false, "trusted_after": false})),
            ],
        })
    })
    .unwrap();
    let shown = |review: &Review, keep: &[&str]| {
        let choices = Choices {
            reason: Some(Reason::Revoked),
            keep: keep.iter().map(|&id| id.into()).collect(),
            undo: vec!["c".into(), "d".into()],
        };
        let by = Some(NodeType::HostSigner);
        written(|out| show::review(review, by, &choices, out))
    };
    assert_eq!(
        shown(&review, &["a"]),
        "\
This server cuts off Stolen (s.mesh.internal) at once. \
Each other server does once its own operator confirms. It needs a new invite to come back.
Lost or stolen: choose which of the nodes it let in stay, with --keep or --keep-all.
Nodes it let in with a newer version, which stay only where another server lets them in again:
    u.mesh.internal  unknown type  u
Nodes it let in:
    stays: a.mesh.internal  host signer  a
    removed: b.mesh.internal  host signer, let in by a.mesh.internal  b
Nodes it removed, to undo with --undo or --undo-all:
    comes back: c.mesh.internal  host signer  c
    stays removed, by another node as well: d.mesh.internal  host signer  d
    stays removed: e.mesh.internal  host signer  e
"
    );

    // spec: MSHM#long-lists
    review.unread_unlisted = 4;
    review.admitted_unlisted = 5;
    review.removed_unlisted = 6;
    let cut = shown(&review, &["a"]);
    for said in [
        "  u\n    and 4 more\n",
        "  b\n    removed: 5 more\n",
        "  e\n    stays removed: 6 more\n",
    ] {
        assert!(cut.contains(said), "{cut}");
    }
    let cut = shown(&review, &["a", "y", "z"]);
    let said = "  b\n    removed: 3 more\n    and 2 more\n";
    assert!(cut.contains(said), "{cut}");
}

// spec: CLI#mesh
#[test]
fn a_node_of_unknown_type_with_no_reason_given_is_said_to_count_as_lost_or_stolen() {
    let shown = |node_type, admitted: Value, reason| {
        let mut of = serde_json::to_value(node("n", None)).unwrap();
        of["node_type"] = node_type;
        let review: Review = serde_json::from_value(json!({
            "review": "r", "node": of, "node_is_unread": of["node_type"].is_null(),
            "unread": [], "admitted": admitted, "removed": [],
            "admitted_unlisted": 0, "removed_unlisted": 0,
        }))
        .unwrap();
        let choices = Choices {
            reason,
            ..Choices::default()
        };
        let by = Some(NodeType::HostSigner);
        written(|out| show::review(&review, by, &choices, out))
    };
    let counts = "It counts as lost or stolen unless --retired is given.";
    let alone = "o node that this server trusts goes with it.\n";
    let none = json!([]);
    let unknown = shown(Value::Null, none.clone(), None);
    assert!(unknown.contains(&format!("{counts} N{alone}")), "{unknown}");
    for reason in [None, Some(Reason::Revoked)] {
        let unknown = shown(Value::Null, none.clone(), reason);
        assert!(unknown.contains(alone), "{unknown}");
        assert!(!unknown.contains("--keep"), "{unknown}");
    }

    let mut let_in = serde_json::to_value(node("a", None)).unwrap();
    let_in["admitted_by"] = serde_json::to_value(node("n", None)).unwrap();
    let_in["kept"] = json!(false);
    for other in [
        shown(Value::Null, none, Some(Reason::Retired)),
        shown(json!("host_signer"), json!([let_in]), Some(Reason::Revoked)),
    ] {
        assert!(!other.contains("unless --retired"), "{other}");
        assert!(!other.contains(alone), "{other}");
    }
}

// spec: CLI#mesh
// spec: MTRU#retired-and-revoked-signers
#[test]
fn what_a_node_that_cannot_be_read_did_is_said_to_be_settled_elsewhere() {
    let signer = Some(NodeType::DeviceSigner);
    let (retired, revoked) = (Some(Reason::Retired), Some(Reason::Revoked));
    for (node_type, is_unread, reason, is_said) in [
        (None, true, revoked, true),
        (None, true, None, true),
        (None, true, retired, false),
        (signer, true, revoked, true),
        (signer, true, retired, false),
        (signer, false, revoked, false),
        (Some(NodeType::DeviceMember), true, None, false),
    ] {
        let review = Review {
            node: NodeSummary {
                node_type,
                ..node("n", None)
            },
            node_is_unread: is_unread,
            ..review_of_nothing()
        };
        let choices = Choices {
            reason,
            ..Choices::default()
        };
        let by = Some(NodeType::HostSigner);
        let shown = written(|out| show::review(&review, by, &choices, out));
        let said = "not settled here. A server on a newer version can settle it";
        assert_eq!(shown.contains(said), is_said, "{shown}");
    }
}

fn review_of_nothing() -> Review {
    Review {
        review: "r".into(),
        node: node("n", None),
        node_is_unread: false,
        unread: vec![],
        unread_unlisted: 0,
        admitted: vec![],
        admitted_unlisted: 0,
        removed: vec![],
        removed_unlisted: 0,
    }
}

// spec: UI#mesh
#[test]
fn what_a_removal_does_depends_on_who_removes_what() {
    let shown = |of: NodeType, by| {
        let review = Review {
            node: NodeSummary {
                node_type: Some(of),
                ..node("n", None)
            },
            ..review_of_nothing()
        };
        written(|out| show::review(&review, Some(by), &Choices::default(), out))
    };
    let device = shown(NodeType::DeviceMember, NodeType::HostSigner);
    assert!(device.contains("from the whole mesh"), "{device}");
    let host = shown(NodeType::HostMember, NodeType::HostSigner);
    assert!(host.contains("its own operator confirms"), "{host}");
    let alone = shown(NodeType::HostSigner, NodeType::HostMember);
    assert!(alone.contains("no other node does"), "{alone}");
}

// spec: CLI#mesh
#[test]
fn hosts_to_agree_to_are_listed_with_how_to_agree() {
    let joined = JoinResult {
        outcome: JoinOutcome::Unconfirmed,
        node: node("c", Some("Central")),
        hosts: vec![node("c", Some("Central")), node("far", None)],
        hosts_unlisted: 0,
        devices: 3,
        removed: vec![],
        removed_unlisted: 0,
    };
    let shown = written(|out| show::joined(&joined, out));
    // A server coming back to its own mesh is asked too, so nothing is said of
    // two meshes becoming one.
    assert!(!shown.contains("one mesh"), "{shown}");
    for said in ["would come to trust", "far.mesh.internal", "other mesh: 3"] {
        assert!(shown.contains(said), "{shown}");
    }
    let how = show::how_to_confirm(&joined, &[]);
    assert!(how.contains("Nothing has changed"));
    assert!(how.contains("mesh join <ticket> --confirm c --confirm far"));
    // spec: MSHM#joining
    let joined = JoinResult {
        hosts_unlisted: 7,
        ..joined
    };
    let shown = written(|out| show::joined(&joined, out));
    assert!(shown.contains("  far\n    and 7 more\n"), "{shown}");
    let before = ["near", "far.mesh.internal"].map(String::from);
    let how = show::how_to_confirm(&joined, &before);
    assert!(how.contains("be shown the rest"), "{how}");
    assert!(
        how.ends_with(" --confirm near --confirm c --confirm far"),
        "{how}"
    );
    let joined = JoinResult {
        outcome: JoinOutcome::Joined,
        hosts: vec![node("far", None)],
        hosts_unlisted: 0,
        devices: 0,
        removed: vec![node("old", Some("Old"))],
        ..joined
    };
    assert_eq!(
        written(|out| show::joined(&joined, out)),
        "\
This server and Central (c.mesh.internal) have let each other in.
This server now trusts:
    far.mesh.internal  far
This server has removed these, since Central (c.mesh.internal) had:
    Old (old.mesh.internal)  old
"
    );
}

// spec: CLI#mesh
#[test]
fn leaving_says_who_heard() {
    let told = |told| {
        let left = LeaveResult {
            told,
            told_unlisted: 0,
        };
        written(|out| show::told(&left, "this server has left", out))
    };
    assert!(told(Some(vec![node("c", None)])).contains("c.mesh.internal"));
    assert!(told(Some(vec![])).contains("unreachable"));
    assert!(told(None).contains("another machine"));
}

#[test]
fn what_a_node_says_of_itself_cannot_drive_the_terminal() {
    let shown = nodes([entry("direct", json!({"description": "a\u{1b}[2J\nb"}))]);
    assert!(shown.starts_with("a\\u{1b}[2J\\nb ("), "{shown}");
}
