//! Joins two machines into one mesh and rotates its stealth secret, for trying
//! the mesh on a real network.
//!
//! On one machine, name the address to listen on and the address the other
//! machine reaches it at. This prints a ticket:
//!
//! ```sh
//! cargo run -p grove --example two_machines -- 0.0.0.0:6374 192.0.2.1:6374
//! ```
//!
//! On the other, give the ticket in place of the second address:
//!
//! ```sh
//! cargo run -p grove --example two_machines -- 0.0.0.0:6374 <ticket>
//! ```
//!
//! Pressing Enter rotates the secret, whatever is on the line. Nothing is kept
//! once it ends, so start both again after that.

use std::{
    env,
    error::Error,
    net::{SocketAddr, UdpSocket},
    sync::Arc,
    time::Duration,
};

use grove::{
    key::{IdentityKey, generate_identity_seed},
    node::{Announces, Config, Event, Node, Offer, SystemResolver, begin},
    state::{Asker, MemoryState},
    ticket::Ticket,
    trust::NodeType,
};
use tokio::io::{AsyncBufReadExt, BufReader};

/// A node with its state in memory, on one socket for as long as this runs.
struct Machine {
    socket: UdpSocket,
    seed: [u8; 32],
    state: Arc<MemoryState>,
    announces: Announces,
}

impl Machine {
    /// Start the node, as itself in whichever mesh it is in now.
    fn start(&self) -> Result<(Node, grove::node::Events), Box<dyn Error>> {
        let config = Config {
            identities: vec![IdentityKey::from_seed(&self.seed)],
            announces: self.announces.clone(),
            state: self.state.clone(),
            resolver: Arc::new(SystemResolver),
            networks: vec![],
            finds_hosts: true,
        };
        let started = Node::start_on(self.socket.try_clone()?, config)?;
        println!("in the mesh {}", started.0.mesh());
        Ok(started)
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<_> = env::args().skip(1).collect();
    let [listen, other] = &arguments[..] else {
        return Err("give an address to listen on, and then a ticket or this machine's own address as others reach it".into());
    };
    let own: Option<SocketAddr> = other.parse().ok();

    let machine = Machine {
        socket: UdpSocket::bind(listen.parse::<SocketAddr>()?)?,
        seed: *generate_identity_seed(),
        state: Arc::new(MemoryState::default()),
        announces: Announces {
            addresses: own.into_iter().collect(),
            ..Announces::default()
        },
    };
    let identity = IdentityKey::from_seed(&machine.seed);
    println!("this node is {}", identity.node_id());
    begin(&*machine.state, &identity)?;
    let (mut node, mut events) = machine.start()?;

    if own.is_some() {
        let offer = Offer {
            node_type: NodeType::HOST_SIGNER,
            lasts: Offer::SHORTEST,
            places: vec![],
        };
        let (_, ticket) = node.issue_ticket(offer, &Asker::NOBODY)?;
        println!("{}", *ticket.to_text());
    } else {
        let ticket: Ticket = other.parse()?;
        let joined = node
            .redeem(&ticket, NodeType::HOST_SIGNER, &Asker::NOBODY)
            .await?;
        println!("{:?} with {}", joined.outcome, joined.node);
    }

    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut looked = tokio::time::interval(Duration::from_millis(200));
    let mut shown = Vec::new();
    loop {
        tokio::select! {
            event = events.next() => match event {
                Some(Event::Connected(connection)) => println!(
                    "connected to {} at {}",
                    connection.peer(),
                    connection.remote_address()
                ),
                Some(Event::IdentityShared(node)) => {
                    println!("another machine is running as {node}");
                }
                Some(Event::Moved(_)) => {
                    node.close().await;
                    (node, events) = machine.start()?;
                }
                None => return Ok(()),
            },
            line = lines.next_line() => {
                if line?.is_none() {
                    break;
                }
                match node.rotate_secret(&Asker::NOBODY) {
                    Ok(secret) => println!("rotated to {secret:?}"),
                    Err(error) => println!("could not rotate: {error}"),
                }
            }
            _ = looked.tick() => {
                let accepted = node.accepted_secrets();
                if accepted != shown {
                    println!("accepts, the current one first: {accepted:?}");
                    shown = accepted;
                }
            }
        }
    }
    node.close().await;
    Ok(())
}
