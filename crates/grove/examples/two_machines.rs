//! Connects two machines and rotates their stealth secret, for trying the mesh
//! on a real network.
//!
//! On each machine, name a directory to keep its files in and the address to
//! listen on. This makes the files and shows the node's ID:
//!
//! ```sh
//! cargo run -p grove --example two_machines -- /tmp/mesh 0.0.0.0:6374
//! ```
//!
//! Copy the `secret` file from one machine to the other. Then run it on both
//! again with the ID of the other node, and on one of them with its address too:
//!
//! ```sh
//! cargo run -p grove --example two_machines -- /tmp/mesh 0.0.0.0:6374 <ID> [<address>]
//! ```
//!
//! Pressing Enter rotates the secret, whatever is on the line. Nothing learnt while running is
//! kept, so start both again after that.

use std::{
    env,
    error::Error,
    fs,
    io::{self, Write},
    net::{SocketAddr, UdpSocket},
    path::Path,
    sync::Arc,
    time::Duration,
};

use grove::{
    id::{MeshId, NodeId},
    key::{IdentityKey, generate_identity_seed},
    node::{Config, Event, Events, Node},
    secret::StealthSecret,
    state::MemoryState,
    trust::{CannotTell, NodeType, Standing, Trust},
};
use tokio::io::{AsyncBufReadExt, BufReader};

const MESH: MeshId = MeshId::from_bytes(*b"example of grove");
const RETRY: Duration = Duration::from_secs(5);

/// Trusts two nodes, both of them hosts that sign.
struct Pair([NodeId; 2]);

impl Trust for Pair {
    fn standing(&self, node: NodeId) -> Result<Standing, CannotTell> {
        Ok(match self.0.contains(&node) {
            true => Standing::Trusted(NodeType {
                host: true,
                signer: true,
            }),
            false => Standing::NotTrusted,
        })
    }

    fn trusted(&self) -> Result<Vec<NodeId>, CannotTell> {
        Ok(self.0.to_vec())
    }
}

/// The key in a file, which is made where there is none.
fn key_file(path: &Path, new: &[u8; 32]) -> Result<[u8; 32], Box<dyn Error>> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    match options.open(path) {
        Ok(mut file) => file.write_all(new)?,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let key = fs::read(path)?;
    key.try_into()
        .map_err(|_| format!("{} does not hold 32 bytes", path.display()).into())
}

async fn keep_connected(node: Node, peer: NodeId, address: SocketAddr) {
    loop {
        match node.connect(Some(peer), &[address]).await {
            Ok(connection) => {
                println!("connected to {} at {}", connection.peer(), address);
                connection.closed().await;
                println!("the connection ended");
            }
            Err(error) => println!("could not connect: {error}"),
        }
        tokio::time::sleep(RETRY).await;
    }
}

async fn show_events(mut events: Events) {
    while let Some(event) = events.next().await {
        match event {
            Event::Connected(connection) => println!(
                "{} connected from {}",
                connection.peer(),
                connection.remote_address()
            ),
            Event::IdentityShared(node) => println!("another machine is running as {node}"),
        }
    }
}

async fn show_secrets(node: Node) {
    let mut shown = Vec::new();
    loop {
        let accepted = node.accepted_secrets();
        if accepted != shown {
            println!("accepts, the current one first: {accepted:?}");
            shown = accepted;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<_> = env::args().skip(1).collect();
    let (directory, listen, peer) = match arguments.as_slice() {
        [directory, listen, peer @ ..] if peer.len() <= 2 => (Path::new(directory), listen, peer),
        _ => return Err(
            "give a directory, an address to listen on, and then the other node's ID and address"
                .into(),
        ),
    };

    fs::create_dir_all(directory)?;
    let seed = key_file(&directory.join("identity"), &generate_identity_seed())?;
    let secret = key_file(
        &directory.join("secret"),
        StealthSecret::generate().as_bytes(),
    )?;
    let identity = IdentityKey::from_seed(&seed);
    let this = identity.node_id();
    println!("this node is {this}");
    let Some((peer, address)) = peer.split_first() else {
        return Ok(());
    };
    let peer: NodeId = peer.parse()?;

    let (node, events) = Node::start_on(
        UdpSocket::bind(listen.parse::<SocketAddr>()?)?,
        Config {
            mesh: MESH,
            identities: vec![identity],
            addresses: Vec::new(),
            state: Arc::new(MemoryState::default()),
            trust: Arc::new(Pair([this, peer])),
        },
    )?;
    node.hold_secret(0, StealthSecret::from_bytes(secret))?;
    tokio::spawn(show_events(events));
    tokio::spawn(show_secrets(node.clone()));
    if let Some(address) = address.first() {
        tokio::spawn(keep_connected(node.clone(), peer, address.parse()?));
    }

    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while lines.next_line().await?.is_some() {
        match node.rotate_secret() {
            Ok(secret) => println!("rotated to {secret:?}"),
            Err(error) => println!("could not rotate: {error}"),
        }
    }
    node.close().await;
    Ok(())
}
