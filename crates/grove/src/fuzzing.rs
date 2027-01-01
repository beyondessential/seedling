//! The decoders that take what another node sends, for the fuzzer to call.
//!
//! None may panic, whatever it is given. Where something has to hold for all
//! that a decoder takes, it is asserted here.

use std::sync::LazyLock;

use crate::{
    address::{DnsName, MeshName, Place},
    beacon::Beacon,
    cbor, certificate,
    key::{Algorithm, IdentityKey, MeshKey},
    node::{
        AdmissionAnswer, AdmissionRequest, Head, Signers, Summary, decode_buckets, decode_named,
        decode_retired,
    },
    relaying::wire::{Change, PathAnswer, PathRequest, decode_use},
    secret::StealthSecret,
    service::{
        Answer, Asked, Datagram, Protocol, Query, Refusal,
        compression::{Block, Decompressor, HEAD, MAX_BLOCK},
        decode_offered,
    },
    statement::{Content, Statement, encode_passed, sign_body},
    ticket::Ticket,
    transport::{inspect_first_packet, read_connection_id},
};

static IDENTITY: LazyLock<IdentityKey> = LazyLock::new(|| IdentityKey::from_seed(&[1; 32]));
static MESH_KEY: LazyLock<MeshKey> = LazyLock::new(|| MeshKey::generate(Algorithm::EcdsaP384));

fn block_on<T>(future: impl Future<Output = T>) -> T {
    static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime with no input or output")
    });
    RUNTIME.block_on(future)
}

pub fn cbor(data: &[u8]) {
    let deterministic = cbor::is_deterministic(data);
    let mut stream = data;
    let read = block_on(cbor::read_item(&mut stream, data.len()));
    if deterministic {
        assert_eq!(
            read.unwrap().unwrap(),
            data,
            "a stream gives the whole item"
        );
        let mut decoder = minicbor::Decoder::new(data);
        decoder.skip().unwrap();
        assert_eq!(decoder.position(), data.len());
    }
    let _ = decode_retired(data);
}

/// A signed statement with the fields that every statement has, followed by what
/// the fuzzer made up. It could never find a signature, or the ID of the signer.
fn signed(data: &[u8]) -> Option<Vec<u8>> {
    let [kind, more, fields @ ..] = data else {
        return None;
    };
    let body = cbor::encode(|out| {
        out.map(2 + u64::from(*more))?
            .u8(1)?
            .u8(*kind)?
            .u8(3)?
            .bytes(IDENTITY.node_id().as_bytes())?;
        out.writer_mut().extend_from_slice(fields);
        Ok(())
    });
    Some(sign_body(&IDENTITY, &body))
}

pub fn statement(data: &[u8]) {
    let _ = Statement::verify(data, IDENTITY.public());
    let _ = Statement::verify(&sign_body(&IDENTITY, data), IDENTITY.public());
    let Some(signed) = signed(data) else {
        return;
    };
    if let Ok(statement) = Statement::verify(&signed, IDENTITY.public()) {
        assert_eq!(statement.encoded(), signed);
        assert_eq!(statement.signer(), IDENTITY.node_id());
        if statement.understood().is_some() {
            let mut content = statement.regardless_of_limits().clone();
            // A node writes only what it can read.
            if let Content::Membership(said) = &mut content {
                said.unread.clear();
            }
            let again = Statement::sign(&IDENTITY, content.clone());
            assert_eq!(*again.regardless_of_limits(), content);
            let read = Statement::verify(again.encoded(), IDENTITY.public()).unwrap();
            assert_eq!(
                *read.regardless_of_limits(),
                content,
                "what is written reads the same"
            );
        }
    }
}

pub fn certificate(data: &[u8]) {
    let _ = certificate::read(data, None);
}

pub fn certificate_extension(data: &[u8]) {
    let read = |extension| {
        let certificate = certificate::holding(&MESH_KEY, extension);
        let _ = certificate::read(&certificate, None);
    };
    read(data.to_vec());
    if let Some(signed) = signed(data) {
        read(encode_passed(Some(IDENTITY.public().encoded()), &signed));
    }
}

pub fn statement_stream(data: &[u8]) {
    let mut stream = data;
    let mut signers = Signers::default();
    while let Ok(Some(passed)) = block_on(cbor::read_item(&mut stream, data.len())) {
        if signers.read(&passed).is_err() {
            break;
        }
    }
}

/// The three items of a held statements stream.
pub fn held_statements(data: &[u8]) {
    let summary = Summary::decode(data);
    assert_eq!(
        Summary::decode(&summary.encode()).encode(),
        summary.encode()
    );
    let _ = decode_buckets(Some(data));
    let _ = decode_named(Some(data));
}

pub fn admission(data: &[u8]) {
    let _ = AdmissionRequest::decode(data);
    let _ = AdmissionAnswer::decode(data);
    let _ = Head::decode(data);
}

pub fn ticket(data: &[u8]) {
    if let Ok(text) = std::str::from_utf8(data)
        && let Ok(ticket) = text.parse::<Ticket>()
    {
        assert!(ticket.to_text().parse() == Ok(ticket));
    }
    // The fuzzer would be long in finding the text around the map.
    if let Ok(ticket) = Ticket::decode(data) {
        assert!(ticket.to_text().parse() == Ok(ticket));
    }
}

/// What an operator types.
pub fn typed(data: &[u8]) {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    if let Ok(place) = text.parse::<Place>() {
        assert_eq!(place.to_string().parse(), Ok(place));
    }
    if let Ok(name) = text.parse::<DnsName>() {
        assert_eq!(name.to_string().parse(), Ok(name));
    }
    if let Ok(name) = text.parse::<MeshName>() {
        assert_eq!(name.to_string().parse(), Ok(name));
    }
}

pub fn beacon(data: &[u8]) {
    let _ = Beacon::open(&StealthSecret::from_bytes([3; 32]), data);
}

pub fn first_packet(data: &[u8]) {
    let mut datagram = data.to_vec();
    datagram.resize(data.len().max(1200), 0);
    inspect_first_packet(&datagram);
}

pub fn connection_id(data: &[u8]) {
    read_connection_id(data);
    // The version is one that no fuzzer would come upon for a while.
    if let [first, rest @ ..] = data {
        read_connection_id(&[&[*first, 0, 0, 0, 1], rest].concat());
    }
}

/// What nodes say to each other on the way to a service.
pub fn service(data: &[u8]) {
    for protocol in [Protocol::Tcp, Protocol::Udp] {
        let _ = Asked::decode(data, protocol);
        if let Some(answer) = Answer::decode(data, protocol) {
            // No node of this version leaves the name out of any other answer. It is
            // missing here where the result or the name was one not known here.
            // spec: MWIR#connection-requests
            let needs_no_name = matches!(
                answer.result,
                Err(Refusal::NotOffered | Refusal::NotUnderstood)
            );
            if answer.name.is_some() || needs_no_name {
                let again = Answer::decode(&answer.encode(), protocol);
                assert_eq!(again, Some(answer));
            }
        }
    }
    if let Some(query) = Query::decode(data) {
        assert_eq!(Query::decode(&query.encode()), Some(query));
    }
    let _ = decode_offered(data);
    if let Some(datagram) = Datagram::decode(data) {
        assert_eq!(datagram.encode(), data);
    }
}

/// What nodes say to each other of routes and paths.
pub fn relaying(data: &[u8]) {
    if let Ok(change) = Change::decode(data) {
        let mut again = Change::default();
        for map in change.encode() {
            let map = Change::decode(&map).unwrap();
            again.relay_cost = again.relay_cost.or(map.relay_cost);
            again.routes.extend(map.routes);
            again.gone.extend(map.gone);
        }
        assert_eq!(again, change, "what is written reads the same");
    }
    if let Ok(request) = PathRequest::decode(data) {
        assert_eq!(PathRequest::decode(&request.encode()), Ok(request));
    }
    if let Some(answer) = PathAnswer::decode(data) {
        assert_eq!(PathAnswer::decode(&answer.encode()), Some(answer));
    }
    let _ = decode_use(data);
}

pub fn compressed_traffic(mut data: &[u8]) {
    let mut decompressor = Decompressor::default();
    let mut traffic = vec![0; MAX_BLOCK];
    while let Some((head, rest)) = data.split_first_chunk::<HEAD>() {
        let Ok(block) = decompressor.begin(*head) else {
            return;
        };
        let (Block::Plain(len) | Block::Compressed(len)) = block;
        let Some((mut block_data, rest)) = rest.split_at_checked(len) else {
            return;
        };
        while matches!(block, Block::Compressed(_)) {
            let Ok(len) = decompressor.decompress(&mut block_data, &mut traffic) else {
                return;
            };
            if block_data.is_empty() && len < traffic.len() {
                break;
            }
        }
        data = rest;
    }
}
