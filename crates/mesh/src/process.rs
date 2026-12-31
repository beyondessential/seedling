//! The mesh process: a node kept running whatever happens around it, and what
//! the runtime is told of it.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use grove::{
    address::{Excluded, LocalAddress, NamedPort, Place},
    id::NodeId,
    key::IdentityKey,
    node::{Announces, Config, Event, Events, Limits, Node, RelaySettings, SystemResolver},
};
use jiff::Timestamp;
use seedling_core::runtime::{
    mesh::control::{Told, ToldResult},
    retry::Backoff,
};
use seedling_linux::mesh_networks::ExcludedBy;
use seedling_protocol::mesh::ExcludedNetwork;
use tokio::sync::{Notify, RwLock, mpsc, watch};
use tracing::{debug, error, info, warn};

use crate::{
    connections::ConnectionLog,
    files::{Directory, Fault, Kept},
    forms,
    link::{Arrived, Link},
    networks::{Held, HostRoutes},
    port::Port,
    relaying::{Relayed, SAVE_EVERY},
    store::{LinkTo, Unlocked},
    targets::Turns,
};

mod answers;
mod blocked;
mod refusals;
mod searching;
mod services;
mod watching;

/// How long to wait before looking again at files that couldn't be read, or
/// opening a port that couldn't be opened, at first and at most.
const AGAIN: (Duration, Duration) = (Duration::from_secs(5), Duration::from_secs(5 * 60));

/// How long to wait for the host's addresses before starting without them.
const TO_READ: Duration = Duration::from_secs(5);

/// How long a node that stops waits for its peers to hear of it.
const TO_CLOSE: Duration = Duration::from_secs(5);

/// How long a node that was leaving when it was cut off looks for its peers
/// before it leaves without them.
// spec: MSHM#leaving
const TO_LEAVE: Duration = Duration::from_secs(30);

/// How long another machine goes on counting as sharing an identity after it
/// was last seen.
// spec: FLT#mesh-faults
const SHARED_FOR: Duration = Duration::from_secs(24 * 60 * 60);

/// A node and where it keeps its state.
struct Live {
    store: Arc<Unlocked>,
    node: Node,
    relayed: Relayed,
}

impl Live {
    // spec: MPRC#relayed-amounts
    fn save_relayed(&self) {
        let now = SystemTime::now();
        self.relayed.count(self.node.take_relayed(), now);
        self.relayed.save(&self.store.store, now);
    }
}

/// How this process is getting on.
#[derive(Clone)]
enum State {
    /// There is nothing here, and the runtime has yet to say whether there
    /// ought to be.
    Waiting,
    /// There is a node here that can't be taken up.
    Stopped(Fault),
    Running(Arc<Live>),
}

pub struct Process {
    started_at: Timestamp,
    directory: Directory,
    port: Port,
    state: watch::Sender<State>,
    /// What the runtime last said. Nothing where it's not known what that was.
    told: Mutex<Option<Told>>,
    /// Nothing until they have been read.
    held: watch::Receiver<Option<Held>>,
    excluded_by: watch::Sender<ExcludedBy>,
    /// Goes off when a node has started, for what changed while it was being
    /// made.
    owed: Notify,
    /// The peers whose hosts answer at an address where their mesh ports don't.
    blocked: Mutex<BTreeMap<NodeId, SocketAddr>>,
    /// Goes off when anything the runtime is told of may have changed.
    stirred: watch::Sender<()>,
    /// Held alone by whatever takes the host out of its mesh. Anything else that
    /// changes something shares it.
    changing: RwLock<()>,
    /// Held while one node makes way for another.
    starting: tokio::sync::Mutex<()>,
    /// Held to tell the process something, which is taken in one at a time.
    telling: tokio::sync::Mutex<()>,
    /// How much is under way that needs the port open.
    listening: Mutex<usize>,
    link: Link,
    log: ConnectionLog,
    turns: Turns,
    /// The links that their peers refuse.
    // spec: MSVC#links
    refused: Mutex<BTreeSet<LinkTo>>,
}

// spec: MPRC#excluded-interfaces
fn excluded_by(told: &Told) -> ExcludedBy {
    ExcludedBy {
        container_networks: told.container_networks.clone(),
        tailnet_addresses: told.tailnet_addresses.clone(),
    }
}

/// Keeps the port open for as long as it lasts.
struct Listening<'a>(&'a Process);

impl Drop for Listening<'_> {
    fn drop(&mut self) {
        *self.0.listening.lock().unwrap() -= 1;
        self.0.stir();
    }
}

impl Process {
    /// Take up the node in a directory. `held` follows the host's addresses,
    /// excluding the interfaces that this tells by `excluded_by`. Containers'
    /// traffic comes and goes by `link`.
    pub fn new(
        directory: Directory,
        port: Port,
        held: watch::Receiver<Option<Held>>,
        excluded_by: watch::Sender<ExcludedBy>,
        link: Link,
        log: ConnectionLog,
    ) -> Arc<Self> {
        Arc::new(Self {
            started_at: Timestamp::now(),
            directory,
            port,
            state: watch::Sender::new(State::Waiting),
            told: Mutex::default(),
            held,
            excluded_by,
            owed: Notify::new(),
            blocked: Mutex::default(),
            stirred: watch::Sender::new(()),
            changing: RwLock::new(()),
            starting: tokio::sync::Mutex::new(()),
            telling: tokio::sync::Mutex::new(()),
            listening: Mutex::default(),
            link,
            log,
            turns: Turns::default(),
            refused: Mutex::default(),
        })
    }

    /// Run until the program ends, answering nothing by itself. `clients` are
    /// those that arrive over the link.
    pub async fn run(self: Arc<Self>, clients: mpsc::Receiver<Arrived>) {
        self.look().await;
        tokio::join!(
            self.keep_port(),
            self.follow_networks(),
            self.look_again(),
            self.watch_for_blocks(),
            self.take_clients(clients),
            self.ask_again(),
            self.follow_traffic(),
            self.keep_relayed(),
        );
    }

    /// Close every connection, telling the other ends that it's for a while.
    pub async fn stop(&self) {
        if let State::Running(live) = self.state() {
            close(&live.node).await;
            live.save_relayed();
        }
        self.link.finish().await;
        self.log.finish().await;
    }

    fn stir(&self) {
        self.stirred.send_replace(());
    }

    fn state(&self) -> State {
        self.state.borrow().clone()
    }

    fn become_(&self, state: State) {
        self.state.send_replace(state);
        self.stir();
    }

    fn told(&self) -> Option<Told> {
        self.told.lock().unwrap().clone()
    }

    fn is_sealed(&self) -> bool {
        self.told().is_none_or(|told| told.sealed)
    }

    /// See what is in the directory, and go on from there. Does nothing while a
    /// node is running.
    // spec: MPRC#unreadable-state
    async fn look(self: &Arc<Self>) {
        let _starting = self.starting.lock().await;
        if matches!(self.state(), State::Running(_)) {
            return;
        }
        match self.take_up().await {
            Ok(true) => {}
            Ok(false) => self.become_(State::Waiting),
            Err(fault) => self.fail(fault),
        }
    }

    fn fail(&self, fault: Fault) {
        error!("cannot go on: {fault}");
        self.become_(State::Stopped(fault));
    }

    /// Run what is in the directory, or begin what isn't, and say whether there
    /// was enough to go on.
    async fn take_up(self: &Arc<Self>) -> Result<bool, Fault> {
        let told = self.told();
        let sealed = told.as_ref().map(|told| told.sealed);
        let found = self.blocking(move |own| own.directory.open(sealed)).await?;
        let kept = match (found, &told) {
            (Some(kept), _) => kept,
            (None, None) => return Ok(false),
            (None, Some(told)) if told.begun => return Err(Fault::missing_state()),
            // spec: MJN#meshes-of-one
            (None, Some(told)) => {
                let sealed = told.sealed;
                let begun = self.blocking(move |own| own.directory.begin(sealed)).await;
                begun.map_err(Fault::of_beginning)?
            }
        };
        self.start(kept, told).await
    }

    /// Do something that waits on the disk or on a key store.
    async fn blocking<T: Send + 'static>(
        self: &Arc<Self>,
        wait: impl FnOnce(&Self) -> T + Send + 'static,
    ) -> T {
        let own = self.clone();
        let waited = tokio::task::spawn_blocking(move || wait(&own)).await;
        waited.unwrap_or_else(|panicked| std::panic::resume_unwind(panicked.into_panic()))
    }

    /// Start the node that was found, unless nobody has ever said what it's to
    /// go by.
    async fn start(self: &Arc<Self>, kept: Kept, told: Option<Told>) -> Result<bool, Fault> {
        let Kept { store, keys } = kept;
        // spec: MPRC#direction
        let told = match told {
            Some(told) => store.store.hold_told(&told).map(|()| Some(told)),
            None => store.store.told(),
        };
        let Some(told) = told.map_err(Fault::of_state)? else {
            return Ok(false);
        };
        // What it first announces would otherwise be that it is nowhere.
        let mut held = self.held.clone();
        let excluded = excluded_by(&told);
        self.hold(told);
        let read = held.wait_for(|held| {
            let held = held.as_ref();
            held.is_some_and(|held| held.besides == excluded)
        });
        if !matches!(tokio::time::timeout(TO_READ, read).await, Ok(Ok(_))) {
            warn!("the host's addresses are not known yet");
        }
        self.run_node(Arc::new(store), keys)?;
        Ok(true)
    }

    fn hold(&self, told: Told) {
        // spec: MPRC#excluded-interfaces
        self.excluded_by.send_if_modified(|excluded| {
            let now = excluded_by(&told);
            let changed = *excluded != now;
            *excluded = now;
            changed
        });
        *self.told.lock().unwrap() = Some(told);
        self.lead();
    }

    fn run_node(
        self: &Arc<Self>,
        store: Arc<Unlocked>,
        keys: Vec<IdentityKey>,
    ) -> Result<(), Fault> {
        *self.refused.lock().unwrap() = store.store.refused_links().map_err(Fault::of_state)?;
        let config = Config {
            identities: keys,
            announces: self.announces(),
            state: store.clone(),
            resolver: Arc::new(SystemResolver),
            networks: self.networks(),
            excluded: self.excluded(),
            routes: Arc::new(HostRoutes),
            finds_hosts: true,
            relaying: self.relaying(),
            limits: Limits::default(),
        };
        let (node, events) = Node::start(self.port.socket(), config).map_err(Fault::of_state)?;
        self.directory.sweep(&store.store);
        node.try_also(self.given());
        info!(node = %node.identities()[0], alone = node.is_alone(), "in a mesh");
        let live = Arc::new(Live {
            store,
            node,
            relayed: Relayed::default(),
        });
        self.offer(&live);
        self.become_(State::Running(live.clone()));
        // What changed while the node was being made reached none.
        self.owed.notify_one();
        tokio::spawn(self.clone().follow(live.clone(), events));
        tokio::spawn(self.clone().see_through(live));
        Ok(())
    }

    /// Put a node in the place of one that is no longer to run, unless that has
    /// been done.
    async fn restart(self: &Arc<Self>, former: &Arc<Live>) {
        let _starting = self.starting.lock().await;
        if !self.is_current(former) {
            return;
        }
        close(&former.node).await;
        let (store, sealed) = (former.store.clone(), self.is_sealed());
        let keys = {
            let store = store.clone();
            self.blocking(move |own| own.directory.keys(&store, sealed))
        };
        let started = keys.await.and_then(|keys| self.run_node(store, keys));
        if let Err(fault) = started {
            self.fail(fault);
        }
    }

    fn is_current(&self, live: &Arc<Live>) -> bool {
        matches!(&*self.state.borrow(), State::Running(current) if Arc::ptr_eq(current, live))
    }

    /// Act on what a node tells of, for as long as it's the one in use.
    async fn follow(self: Arc<Self>, live: Arc<Live>, mut events: Events) {
        let mut state = self.state.subscribe();
        let mut changes = live.node.changes();
        let mut reported = live.store.store.reported();
        while self.is_current(&live) {
            tokio::select! {
                event = events.recv() => match event {
                    // spec: MIDN#shared-identities
                    Some(Event::IdentityShared(node)) => {
                        error!(%node, "another machine uses an identity of this host");
                        if let Err(error) = live.store.store.note_shared(node, SystemTime::now()) {
                            error!("could not note that an identity is shared: {error}");
                        }
                        self.stir();
                    }
                    Some(Event::Connected(connection)) => {
                        debug!(peer = %connection.peer(), "connected");
                    }
                    Some(Event::Requested(request)) => {
                        tokio::spawn(self.clone().serve(live.clone(), request));
                    }
                    Some(Event::TurnedAway(turned_away)) => self.turned_away(&live, turned_away),
                    None => return,
                },
                Ok(()) = changes.changed() => self.stir(),
                Ok(()) = reported.changed() => self.stir(),
                Ok(()) = state.changed() => {}
            }
        }
    }

    /// Finish what an operator asked for and this process was stopped in the
    /// middle of.
    // spec: MSHM#leaving
    async fn see_through(self: Arc<Self>, live: Arc<Live>) {
        let departing = match live.store.store.departing() {
            Ok(departing) if departing.is_empty() => return,
            Ok(departing) => departing,
            Err(error) => {
                error!("cannot tell whether this host was leaving its mesh: {error}");
                return;
            }
        };
        let _changing = self.changing.write().await;
        if !self.is_current(&live) {
            return;
        }
        info!("finishing a departure that was cut off");
        let node = &live.node;
        let mut changes = node.changes();
        // One peer is enough, since each passes it on.
        let met = async {
            while !node.is_alone() && node.connections().is_empty() {
                if changes.changed().await.is_err() {
                    return;
                }
            }
        };
        if tokio::time::timeout(TO_LEAVE, met).await.is_err() {
            warn!("leaving without having met any peer to tell");
        }
        let primary = live.node.identities()[0];
        let leaving = departing.iter().find(|(node, _)| *node == primary);
        let done = match leaving {
            Some((_, asked_by)) => self.leave(&live, asked_by).await.map(drop),
            None => {
                let mut done = Ok(());
                for (node, asked_by) in &departing {
                    done = done.and(self.give_up(&live, *node, asked_by).await.map(drop));
                }
                done
            }
        };
        if let Err(error) = done {
            error!("could not finish a departure: {}", error.message);
        }
    }

    /// Whether another machine has shown itself under an identity of late.
    // spec: FLT#mesh-faults
    fn shared(&self, live: &Live) -> Vec<NodeId> {
        let shared = live.store.store.shared().unwrap_or_else(|error| {
            error!("cannot tell whether an identity is shared: {error}");
            BTreeMap::new()
        });
        let recent = |at: &SystemTime| at.elapsed().is_ok_and(|since| since < SHARED_FOR);
        let identities = live.node.identities().into_iter();
        identities
            .filter(|node| shared.get(node).is_some_and(recent))
            .collect()
    }

    // spec: MPRC#direction
    async fn tell(self: &Arc<Self>, told: Told) -> Result<ToldResult, String> {
        let _telling = self.telling.lock().await;
        let live = match self.state() {
            State::Running(live) => live,
            State::Waiting | State::Stopped(_) => {
                *self.told.lock().unwrap() = Some(told);
                self.look().await;
                return Ok(ToldResult::default());
            }
        };
        let before = self.told();
        if before.as_ref() == Some(&told) {
            return Ok(ToldResult::default());
        }
        let sealed = told.sealed;
        if before.is_none_or(|before| before.sealed != sealed) {
            // spec: MIDN#identity-keys
            let nodes = live.node.identities();
            let changed = self.blocking(move |own| own.directory.change_form(&nodes, sealed));
            changed.await.map_err(|fault| {
                let problem = format!("could not change how a key is kept: {fault}");
                error!("{problem}");
                problem
            })?;
        }
        let held = live.store.store.hold_told(&told);
        held.map_err(|error| error.to_string())?;
        self.hold(told);
        self.forget_links(&live);
        let closed = self.offer(&live);
        live.node.try_also(self.given());
        live.node.set_relaying(self.relaying());
        let announced = live.node.announce(self.announces());
        self.stir();
        announced.map_err(|error| error.to_string())?;
        Ok(ToldResult { closed })
    }

    /// What this host says of itself.
    fn announces(&self) -> Announces {
        let told = self.told().unwrap_or_default();
        let names = told
            .names
            .iter()
            .filter_map(|name| match forms::place(name) {
                Ok(Place::Name(name)) => Some(name),
                Ok(Place::Address(_)) | Err(_) => {
                    warn!(
                        name,
                        "was given something that is not a DNS name to announce"
                    );
                    None
                }
            });
        let description = told.description.as_ref().and_then(|text| {
            text.parse()
                .inspect_err(|error| warn!("was given a description it cannot announce: {error}"))
                .ok()
        });
        Announces {
            addresses: self
                .networks()
                .iter()
                .map(|held| SocketAddr::new(held.ip, self.port.number()))
                .collect(),
            names: names.collect::<Vec<NamedPort>>(),
            description,
        }
    }

    /// Where else to try each peer.
    // spec: MCON#finding-peers
    fn given(&self) -> BTreeMap<NodeId, Vec<Place>> {
        let told = self.told().unwrap_or_default();
        let given = told.addresses.iter().filter_map(|(node, places)| {
            match (node.parse(), forms::places(places)) {
                (Ok(node), Ok(places)) => Some((node, places)),
                _ => {
                    warn!(node, "was given addresses for a peer that cannot be read");
                    None
                }
            }
        });
        given.collect()
    }

    /// How this host is to relay for others.
    // spec: MRLY#relaying
    fn relaying(&self) -> RelaySettings {
        let told = self.told().unwrap_or_default().relaying;
        RelaySettings {
            enabled: told.enabled,
            limit: told.limit,
            cost: None,
        }
    }

    // spec: MPRC#relayed-amounts
    async fn keep_relayed(self: &Arc<Self>) {
        loop {
            tokio::time::sleep(SAVE_EVERY).await;
            if let State::Running(live) = self.state() {
                self.blocking(move |_| live.save_relayed()).await;
            }
        }
    }

    fn networks(&self) -> Vec<LocalAddress> {
        let held = self.held.borrow();
        let addresses = held.iter().flat_map(|held| &held.networks.addresses);
        addresses
            .map(|held| LocalAddress {
                interface: held.interface,
                ip: held.ip,
                prefix: held.prefix,
            })
            .collect()
    }

    /// The network that an interface is excluded for, where it still is.
    // spec: MPRC#excluded-interfaces
    fn network_of(&self, interface: u32) -> Option<ExcludedNetwork> {
        let held = self.held.borrow();
        let excluded = &held.as_ref()?.networks.excluded;
        excluded.interfaces.get(&interface).copied()
    }

    /// The network of the excluded interface that holds an address, if one does.
    // spec: MPRC#excluded-interfaces
    fn network_holding(&self, address: SocketAddr) -> Option<ExcludedNetwork> {
        let held = self.held.borrow();
        let excluded = &held.as_ref()?.networks.excluded;
        let ip = address.ip().to_canonical();
        excluded.addresses.get(&ip).copied()
    }

    fn excluded(&self) -> Excluded {
        let held = self.held.borrow();
        held.as_ref().map(Held::excluded).unwrap_or_default()
    }

    // spec: MPRC#network-changes
    async fn follow_networks(&self) {
        let mut held = self.held.clone();
        let mut backoff = Backoff::new(AGAIN.0, AGAIN.1);
        let mut again = None;
        loop {
            tokio::select! {
                Ok(()) = held.changed() => {}
                () = self.owed.notified() => {}
                () = tokio::time::sleep(again.unwrap_or_default()), if again.is_some() => {}
            }
            let taken = self.give_networks();
            self.stir();
            again = match taken {
                true => {
                    backoff.reset();
                    None
                }
                false => Some(backoff.failed()),
            };
        }
    }

    /// Have the running node, where there is one, go by the host's networks as
    /// they are now held, and say whether nothing is left for it to take up.
    fn give_networks(&self) -> bool {
        let State::Running(live) = self.state() else {
            return true;
        };
        let mut taken = true;
        // spec: MPRC#excluded-interfaces
        if let Err(error) = live.node.exclude(self.excluded()) {
            error!("could not announce this host's addresses anew: {error}");
            taken = false;
        }
        live.node.network_changed(self.networks());
        if let Err(error) = live.node.announce(self.announces()) {
            error!("could not announce this host's addresses: {error}");
            taken = false;
        }
        taken
    }

    /// Go on looking at what couldn't be taken up, since the key store it is
    /// sealed with may only have been out of reach, or the disk full.
    async fn look_again(self: &Arc<Self>) {
        let mut state = self.state.subscribe();
        let mut backoff = Backoff::new(AGAIN.0, AGAIN.1);
        loop {
            if !matches!(&*state.borrow_and_update(), State::Stopped(_)) {
                backoff.reset();
                if state.changed().await.is_err() {
                    return;
                }
                continue;
            }
            tokio::time::sleep(backoff.failed()).await;
            self.look().await;
        }
    }

    /// Have the port open for as long as the answer is kept.
    // spec: MJN#meshes-of-one
    fn listen(&self) -> io::Result<Listening<'_>> {
        *self.listening.lock().unwrap() += 1;
        let listening = Listening(self);
        self.settle_port()?;
        Ok(listening)
    }

    /// Open the port, or close it, as the node now needs.
    // spec: MJN#meshes-of-one
    fn settle_port(&self) -> io::Result<()> {
        let listening = self.listening.lock().unwrap();
        let answers = |live: &Live| {
            let node = &live.node;
            !node.is_alone() || !node.invites().is_empty()
        };
        let wanted = *listening > 0
            || matches!(&*self.state.borrow(), State::Running(live) if answers(live));
        match wanted {
            true => self.port.open(),
            false => {
                self.port.close();
                Ok(())
            }
        }
    }

    async fn keep_port(&self) {
        let mut stirred = self.stirred.subscribe();
        let mut backoff = Backoff::new(AGAIN.0, AGAIN.1);
        loop {
            match self.settle_port() {
                Ok(()) => {
                    backoff.reset();
                    if stirred.changed().await.is_err() {
                        return;
                    }
                }
                Err(error) => {
                    error!("cannot listen on the mesh port, and will try again: {error}");
                    tokio::time::sleep(backoff.failed()).await;
                }
            }
        }
    }
}

async fn close(node: &Node) {
    if tokio::time::timeout(TO_CLOSE, node.close()).await.is_err() {
        debug!("some peers did not hear that this node was stopping");
    }
}

#[cfg(test)]
mod tests;
