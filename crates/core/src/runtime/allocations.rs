//! What the runtime allots to an app beyond what its script says, and keeps
//! for it: the names and passwords of its Postgres databases, and the ports of
//! its services.
//!
//! An evaluation reads them through the allocations installed on its thread,
//! the way it reads the app seed, because a script hands these values to its
//! workloads. What an evaluation proposes is recorded only by the commit that
//! adopts its resource graph; an evaluation whose graph is thrown away takes
//! its proposals with it.

use std::{cell::RefCell, rc::Rc};

use seedling_protocol::names::AppName;

use crate::runtime::{
    db::Db,
    postgres::{
        databases,
        declarations::Declarations,
        names::{self, Names},
    },
    secrets::Cipher,
    service_ports::{self, Ports},
};

/// The allocations for one evaluation of one app.
#[derive(Debug)]
pub struct Allocations {
    // spec: PGDA#allocation
    pub postgres: Names,
    // spec: SVC#assigned-ports
    pub ports: Ports,
}

impl Allocations {
    /// The allocations for an evaluation with no host to allocate from, such
    /// as a client checking a definition.
    // spec: PGDB#connection-details
    pub fn placeholders() -> Self {
        Self {
            postgres: Names::placeholders(),
            ports: Ports::default(),
        }
    }

    /// The allocations for evaluating `app`'s definition on this host, over
    /// what is recorded.
    // spec: PGDA#allocation
    // spec: SVC#assigned-ports
    pub fn recorded(db: &Db, cipher: &Cipher, app: &AppName) -> rusqlite::Result<Self> {
        Ok(Self {
            postgres: databases::names(db, cipher, app)?,
            ports: Ports::new(service_ports::recorded(db, app)?),
        })
    }

    /// What this evaluation held, for the evaluated app to keep.
    pub fn held(&self) -> Held {
        Held {
            postgres: self.postgres.held(),
            ports: self.ports.held(),
        }
    }
}

/// What one evaluation held of its app's allocations: what was recorded when
/// it ran, and what it proposed.
///
/// Kept with the evaluated app, so that the commit adopting the evaluation
/// records exactly what it proposed, and so that running the app's script
/// again to recover its closures hands them the values its resources were
/// declared with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Held {
    pub postgres: names::Held,
    pub ports: service_ports::Held,
}

impl Held {
    /// Install what the evaluation held, proposals included, for running the
    /// script again or one of its closures.
    pub fn install(&self) -> Frame {
        Frame::install(Rc::new(Allocations {
            postgres: self.postgres.names(),
            ports: Ports::new(self.ports.all()),
        }))
    }
}

/// What an evaluation leaves to record of its app's allocations, by the one
/// commit that adopts the evaluation.
#[derive(Debug, Clone, Default)]
pub struct Recording {
    pub postgres: databases::Recording,
    pub ports: service_ports::Held,
}

impl Recording {
    /// What `app`'s evaluation leaves to record, `succeeded` saying whether the
    /// evaluation ran to the end.
    pub fn of(app: &crate::defs::app::App, succeeded: bool) -> Self {
        Self {
            postgres: databases::Recording::of(app, succeeded),
            ports: app
                .allocations
                .as_ref()
                .map(|held| held.ports.clone())
                .unwrap_or_default(),
        }
    }

    /// Whether recording this changes anything, given what is recorded of the
    /// app's declarations of Postgres databases.
    pub fn is_needed(&self, recorded: &Declarations) -> bool {
        !self.ports.proposals().is_empty() || self.postgres.is_needed(recorded)
    }

    /// Record it for `app`, in the caller's transaction.
    pub fn record(&self, db: &Db, cipher: &Cipher, app: &AppName) -> Result<(), RecordError> {
        self.postgres.record(db, cipher, app)?;
        // spec: SVC#assigned-ports
        match service_ports::record(db, app, self.ports.proposals())? {
            Some(service) => Err(RecordError::Taken {
                what: format!("the port assigned to service '{service}'"),
            }),
            None => Ok(()),
        }
    }

    /// Record it for `app` in a commit of its own, all of it or none.
    pub fn record_all(&self, db: &Db, cipher: &Cipher, app: &AppName) -> Result<(), RecordError> {
        let tx = db.conn.unchecked_transaction()?;
        self.record(db, cipher, app)?;
        tx.commit()?;
        Ok(())
    }
}

/// Why what an evaluation proposed could not be recorded.
#[derive(Debug)]
pub enum RecordError {
    /// Something the evaluation proposed was taken between its proposal and
    /// this commit.
    // spec: PGDA#allocation
    Taken { what: String },
    /// The database or the cipher failed.
    Failed(rusqlite::Error),
}

impl std::fmt::Display for RecordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Taken { what } => write!(f, "{what} was taken meanwhile"),
            Self::Failed(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for RecordError {}

impl From<databases::RecordError> for RecordError {
    fn from(e: databases::RecordError) -> Self {
        match e {
            databases::RecordError::NameTaken { name } => Self::Taken {
                what: format!("the Postgres name '{name}'"),
            },
            databases::RecordError::Failed(e) => Self::Failed(e),
        }
    }
}

impl From<rusqlite::Error> for RecordError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Failed(e)
    }
}

/// Discard everything recorded for `app`.
pub fn delete_app(db: &Db, app: &AppName) -> rusqlite::Result<()> {
    databases::delete_app(db, app)?;
    service_ports::delete_app(db, app)
}

thread_local! {
    /// The allocations installed for the evaluation running on this thread.
    static INSTALLED: RefCell<Option<Rc<Allocations>>> = const { RefCell::new(None) };
}

/// Allocations installed for as long as the frame lives.
pub struct Frame {
    previous: Option<Rc<Allocations>>,
}

impl Frame {
    pub fn install(allocations: Rc<Allocations>) -> Self {
        let previous = INSTALLED.with(|n| n.borrow_mut().replace(allocations));
        Self { previous }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        INSTALLED.with(|n| *n.borrow_mut() = self.previous.take());
    }
}

/// The allocations installed for this evaluation.
///
/// An evaluation with none installed was not set up to be allotted anything,
/// and saying so is the whole answer: a value invented here would be written
/// into a workload's configuration.
pub fn installed() -> Result<Rc<Allocations>, String> {
    INSTALLED
        .with(|n| n.borrow().clone())
        .ok_or_else(|| "no allocations are available to this evaluation".to_owned())
}
