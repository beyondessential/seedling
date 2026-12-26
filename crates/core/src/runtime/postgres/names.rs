//! The names and passwords a Postgres database and its roles hold on a
//! cluster, and the proposals an evaluation makes for those it meets without.
//!
//! An evaluation reads them through the allocation installed on its thread,
//! the way it reads the app seed, because the connection details a script
//! hands its workloads are these values. What an evaluation proposes is
//! recorded only by the commit that adopts its resource graph; an evaluation
//! whose graph is thrown away takes its proposals with it.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::Rng as _;

/// PostgreSQL's identifier limit, in bytes.
// spec: PGDA#allocation
const IDENTIFIER_LIMIT: usize = 63;

/// How far the suffixes that make a name free are tried.
///
/// A host holding a thousand names built from one app and database name is
/// not a collision to work around but a sign something is wrong, and a name
/// no suffix can free is reported rather than searched for forever.
// spec: PGDA#allocation
const SUFFIX_LIMIT: u32 = 1000;

/// The app name a check with no host builds its placeholder names from.
// spec: PGDB#connection-details
const PLACEHOLDER_APP: &str = "app";

/// The password a check with no host gives every role.
///
/// Fixed, so that a validator reading a connection URI sees the same value on
/// every run rather than one that differs between two checks of one bundle.
// spec: PGDB#connection-details
const PLACEHOLDER_PASSWORD: &str = "0000000000000000000000";

/// A Postgres database's role, as a declaration names it: `None` is the
/// owner role, which no declaration names.
pub type RoleKey = Option<String>;

/// The database and role a name belongs to, within one app.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    /// The Postgres database's name in the app's definition.
    pub database: String,
    /// The role, or `None` for the owner role.
    pub role: RoleKey,
}

impl Key {
    pub fn database(database: impl Into<String>) -> Self {
        Self {
            database: database.into(),
            role: None,
        }
    }

    pub fn role(database: impl Into<String>, role: impl Into<String>) -> Self {
        Self {
            database: database.into(),
            role: Some(role.into()),
        }
    }
}

/// What the runtime holds for one role of one Postgres database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Allocation {
    /// The database's name on the cluster, which every role of it shares.
    pub dbname: String,
    /// The role's name on the cluster.
    pub role_name: String,
    /// The role's password.
    pub password: String,
}

/// The names and passwords an app's Postgres databases hold, and the
/// proposals made for those that hold none.
///
/// Installed for one evaluation of one app. `app` is `None` where there is no
/// host to allocate from, such as a client checking a definition, and every
/// value is then a placeholder of the same form rather than a proposal.
// spec: PGDA#allocation
#[derive(Debug)]
pub struct Names {
    app: Option<String>,
    recorded: BTreeMap<Key, Allocation>,
    /// Every database name recorded on the host, held databases' included.
    taken_databases: BTreeSet<String>,
    /// Every role name recorded on the host, held databases' included.
    taken_roles: BTreeSet<String>,
    proposed: RefCell<BTreeMap<Key, Allocation>>,
}

impl Names {
    /// The allocation for an app on a host, over what the runtime has
    /// recorded.
    pub fn new(
        app: impl Into<String>,
        recorded: BTreeMap<Key, Allocation>,
        taken_databases: BTreeSet<String>,
        taken_roles: BTreeSet<String>,
    ) -> Self {
        Self {
            app: Some(app.into()),
            recorded,
            taken_databases,
            taken_roles,
            proposed: RefCell::new(BTreeMap::new()),
        }
    }

    /// The allocation for an evaluation with no host to allocate from, which
    /// gives placeholder values of the same form.
    // spec: PGDB#connection-details
    pub fn placeholders() -> Self {
        Self {
            app: None,
            recorded: BTreeMap::new(),
            taken_databases: BTreeSet::new(),
            taken_roles: BTreeSet::new(),
            proposed: RefCell::new(BTreeMap::new()),
        }
    }

    /// What this evaluation proposed, for the commit that adopts its resource
    /// graph to record.
    // spec: PGDA#allocation
    pub fn proposals(&self) -> BTreeMap<Key, Allocation> {
        self.proposed.borrow().clone()
    }

    /// What this evaluation held, for the evaluated app to keep.
    pub fn held(&self) -> Held {
        Held {
            app: self.app.clone(),
            recorded: self.recorded.clone(),
            proposed: self.proposals(),
        }
    }

    /// The values for `key`: those recorded for it, those already proposed
    /// for it in this evaluation, or a fresh proposal.
    // spec: PGDA#allocation
    pub fn get(&self, key: &Key) -> Result<Allocation, Unallocatable> {
        if let Some(recorded) = self.recorded.get(key) {
            return Ok(recorded.clone());
        }
        if let Some(proposed) = self.proposed.borrow().get(key) {
            return Ok(proposed.clone());
        }
        let allocation = self.propose(key)?;
        self.proposed
            .borrow_mut()
            .insert(key.clone(), allocation.clone());
        Ok(allocation)
    }

    /// A fresh proposal for `key`, over the names already taken.
    fn propose(&self, key: &Key) -> Result<Allocation, Unallocatable> {
        let Some(app) = self.app.as_deref() else {
            return Ok(Allocation {
                dbname: build(&[PLACEHOLDER_APP, &key.database]),
                role_name: self.placeholder_role_name(key),
                password: PLACEHOLDER_PASSWORD.to_owned(),
            });
        };
        // spec: PGDA#allocation
        // Every role of one database shares the database's name, so a role
        // reached before the database itself takes the database key's
        // proposal rather than making one of its own.
        let dbname = match &key.role {
            None => self.free(build(&[app, &key.database]), Taken::Database)?,
            Some(_) => self.get(&Key::database(&key.database))?.dbname,
        };
        // The owner role's name is the database's, allocated apart from it so
        // that a database name and a role name of the same text do not have
        // to be free together.
        let role_name = match &key.role {
            None => self.free(build(&[app, &key.database]), Taken::Role)?,
            Some(role) => self.free(build(&[app, &key.database, role]), Taken::Role)?,
        };
        Ok(Allocation {
            dbname,
            role_name,
            password: password(),
        })
    }

    fn placeholder_role_name(&self, key: &Key) -> String {
        match &key.role {
            None => build(&[PLACEHOLDER_APP, &key.database]),
            Some(role) => build(&[PLACEHOLDER_APP, &key.database, role]),
        }
    }

    /// `name`, or the first name after it that no record and no earlier
    /// proposal of this evaluation holds.
    ///
    /// Suffixing escapes a name another record holds, and a reserved name of
    /// its own, but not a reserved prefix, which every suffixed candidate
    /// keeps. Such a name has no free form, and that is the answer.
    // spec: PGDA#allocation
    fn free(&self, name: String, taken: Taken) -> Result<String, Unallocatable> {
        if !self.is_taken(&name, taken) {
            return Ok(name);
        }
        for suffix in 2..=SUFFIX_LIMIT {
            let candidate = with_suffix(&name, suffix);
            if !self.is_taken(&candidate, taken) {
                return Ok(candidate);
            }
        }
        Err(Unallocatable { name, taken })
    }

    /// Whether `name` is a recorded name, or one proposed earlier in this
    /// evaluation.
    // spec: PGDA#allocation
    fn is_taken(&self, name: &str, taken: Taken) -> bool {
        let proposed = self.proposed.borrow();
        match taken {
            Taken::Database => {
                crate::reserved::is_reserved_postgres_database(name)
                    || self.taken_databases.contains(name)
                    || proposed.values().any(|a| a.dbname == name)
            }
            Taken::Role => {
                crate::reserved::is_reserved_postgres_role(name)
                    || self.taken_roles.contains(name)
                    || proposed.values().any(|a| a.role_name == name)
            }
        }
    }
}

/// What one evaluation held of its app's allocation: the values recorded when
/// it ran, and those it proposed.
///
/// Kept with the evaluated app, so that the commit adopting the evaluation
/// records exactly what it proposed, and so that running the app's script
/// again to recover its closures hands them the values its resources were
/// declared with.
// spec: PGDA#allocation
// spec: PGDB#connection-details
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Held {
    app: Option<String>,
    recorded: BTreeMap<Key, Allocation>,
    proposed: BTreeMap<Key, Allocation>,
}

impl Held {
    /// What the evaluation proposed, for the commit that adopts it to record.
    pub fn proposals(&self) -> &BTreeMap<Key, Allocation> {
        &self.proposed
    }

    /// The allocation for running the script again: every value the
    /// evaluation held, proposals included, given back as they were.
    pub fn names(&self) -> Names {
        let Some(app) = &self.app else {
            return Names::placeholders();
        };
        let mut recorded = self.recorded.clone();
        recorded.extend(self.proposed.clone());
        Names::new(app.clone(), recorded, BTreeSet::new(), BTreeSet::new())
    }
}

/// Which of the two name spaces a name is checked against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Taken {
    Database,
    Role,
}

impl Taken {
    fn noun(self) -> &'static str {
        match self {
            Self::Database => "database",
            Self::Role => "role",
        }
    }
}

/// A name the runtime cannot allocate: every form of it is reserved or
/// already held.
// spec: PGDA#allocation
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unallocatable {
    name: String,
    taken: Taken,
}

impl std::fmt::Display for Unallocatable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "no Postgres {} name is free for '{}': every name built from it is reserved or \
             already held",
            self.taken.noun(),
            self.name
        )
    }
}

/// `parts` joined and made into a PostgreSQL identifier: lowercased, with
/// every character outside `a-z`, `0-9` and `_` replaced by `_`, and
/// shortened to the identifier limit.
// spec: PGDA#allocation
pub fn build(parts: &[&str]) -> String {
    let joined = parts.join("_");
    let mut name: String = joined
        .chars()
        .map(|c| {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    truncate(&mut name, IDENTIFIER_LIMIT);
    name
}

/// `name` with `suffix` on the end, shortened so that the whole still fits
/// the identifier limit.
fn with_suffix(name: &str, suffix: u32) -> String {
    with_tail(name, &format!("_{suffix}"))
}

/// `name` with `tail` on the end, shortened so that the whole still fits the
/// identifier limit.
fn with_tail(name: &str, tail: &str) -> String {
    let mut head = name.to_owned();
    truncate(&mut head, IDENTIFIER_LIMIT - tail.len());
    format!("{head}{tail}")
}

/// The first name for something held that `taken` does not hold, built from
/// `parts` as a recorded name is and marked and numbered as held.
///
/// The names tried are all different and `taken` answers for finitely many
/// names, so the search ends.
// spec: PGDA#held-databases
pub fn held(parts: &[&str], taken: impl Fn(&str) -> bool) -> String {
    let base = build(parts);
    (1u64..)
        .map(|n| with_tail(&base, &format!("_held_{n}")))
        .find(|name| !taken(name))
        .expect("the search ends at the first name that is free")
}

/// Shorten `name` to at most `limit` bytes.
///
/// Every character it holds is ASCII by the time this is called, so a byte
/// count is a character count and no boundary can be split.
fn truncate(name: &mut String, limit: usize) {
    if name.len() > limit {
        name.truncate(limit);
    }
}

/// A password of 128 bits from the system's cryptographically secure random
/// number generator, in characters that need no encoding in a connection URI.
// spec: PGDA#allocation
fn password() -> String {
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

thread_local! {
    /// The allocation installed for the evaluation running on this thread.
    static NAMES: RefCell<Option<std::rc::Rc<Names>>> = const { RefCell::new(None) };
}

/// Install `names` for as long as the returned frame lives.
pub struct NamesFrame {
    previous: Option<std::rc::Rc<Names>>,
}

impl NamesFrame {
    pub fn install(names: std::rc::Rc<Names>) -> Self {
        let previous = NAMES.with(|n| n.borrow_mut().replace(names));
        Self { previous }
    }
}

impl Drop for NamesFrame {
    fn drop(&mut self) {
        NAMES.with(|n| *n.borrow_mut() = self.previous.take());
    }
}

/// The allocation installed for this evaluation, if any.
pub fn installed() -> Option<std::rc::Rc<Names>> {
    NAMES.with(|n| n.borrow().clone())
}

/// The values for `key`, from the evaluation's allocation.
///
/// An evaluation with none installed was not set up to declare Postgres
/// databases, and saying so is the whole answer: a name invented here would
/// read as a cluster's and be written into a workload's configuration.
// spec: PGDB#connection-details
pub fn get(key: &Key) -> Result<Allocation, String> {
    match installed() {
        Some(names) => names.get(key).map_err(|e| e.to_string()),
        None => Err("no Postgres name allocation is available to this evaluation".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: PGDA#allocation
    #[test]
    fn a_name_is_built_from_the_app_and_database_names() {
        assert_eq!(build(&["shop", "orders"]), "shop_orders");
        assert_eq!(build(&["Shop-Front", "orders"]), "shop_front_orders");
        assert_eq!(
            build(&["shop", "orders", "reporting"]),
            "shop_orders_reporting"
        );
    }

    // spec: PGDA#allocation
    #[test]
    fn a_name_is_shortened_to_the_identifier_limit() {
        let long = "a".repeat(80);
        assert_eq!(build(&[&long, "orders"]).len(), IDENTIFIER_LIMIT);
    }

    // spec: PGDA#allocation
    #[test]
    fn a_suffixed_name_still_fits_the_identifier_limit() {
        let name = "a".repeat(IDENTIFIER_LIMIT);
        let suffixed = with_suffix(&name, 2);
        assert_eq!(suffixed.len(), IDENTIFIER_LIMIT);
        assert!(suffixed.ends_with("_2"));
    }

    // spec: PGDA#held-databases
    #[test]
    fn a_held_name_is_free_and_fits_the_identifier_limit() {
        assert_eq!(held(&["shop", "orders"], |_| false), "shop_orders_held_1");
        assert_eq!(
            held(&["shop", "orders"], |name| name == "shop_orders_held_1"),
            "shop_orders_held_2"
        );
        let long = "a".repeat(IDENTIFIER_LIMIT);
        let first = held(&[&long], |_| false);
        let second = held(&[&long], |name| name == first);
        assert_eq!(first.len(), IDENTIFIER_LIMIT);
        assert_eq!(second.len(), IDENTIFIER_LIMIT);
        assert_ne!(first, second);
        assert!(second.ends_with("_held_2"), "{second}");
    }

    // spec: PGDA#allocation
    #[test]
    fn a_taken_database_name_is_suffixed() {
        let names = Names::new(
            "shop",
            BTreeMap::new(),
            BTreeSet::from(["shop_orders".to_owned()]),
            BTreeSet::new(),
        );
        assert_eq!(
            names
                .get(&Key::database("orders"))
                .expect("a name is free")
                .dbname,
            "shop_orders_2"
        );
    }

    // spec: PGDA#allocation
    #[test]
    fn a_name_proposed_earlier_in_the_same_evaluation_is_taken() {
        let names = Names::new("shop", BTreeMap::new(), BTreeSet::new(), BTreeSet::new());
        // The owner role of `db_reporting` and the `reporting` role of `db`
        // build the same name, so the second one proposed is suffixed.
        let first = names
            .get(&Key::database("db-reporting"))
            .expect("a name is free")
            .role_name;
        let second = names
            .get(&Key::role("db", "reporting"))
            .expect("a name is free")
            .role_name;
        assert_eq!(first, "shop_db_reporting");
        assert_eq!(second, "shop_db_reporting_2");
    }

    // spec: PGDA#allocation
    #[test]
    fn every_role_of_a_database_shares_its_database_name() {
        let names = Names::new("shop", BTreeMap::new(), BTreeSet::new(), BTreeSet::new());
        let owner = names.get(&Key::database("orders")).expect("a name is free");
        let role = names
            .get(&Key::role("orders", "reporting"))
            .expect("a name is free");
        assert_eq!(owner.dbname, role.dbname);
        assert_ne!(owner.role_name, role.role_name);
        assert_ne!(owner.password, role.password);
    }

    // spec: PGDA#allocation
    #[test]
    fn roles_reached_before_their_database_share_its_database_name() {
        let names = Names::new("shop", BTreeMap::new(), BTreeSet::new(), BTreeSet::new());
        let etl = names
            .get(&Key::role("orders", "etl"))
            .expect("a name is free");
        let reporting = names
            .get(&Key::role("orders", "reporting"))
            .expect("a name is free");
        let owner = names.get(&Key::database("orders")).expect("a name is free");
        assert_eq!(owner.dbname, "shop_orders");
        assert_eq!(etl.dbname, owner.dbname);
        assert_eq!(reporting.dbname, owner.dbname);
    }

    // spec: PGDA#allocation
    // spec: IDN#reserved-names
    #[test]
    fn a_name_no_suffix_frees_from_a_reserved_prefix_is_refused() {
        let names = Names::new("pg", BTreeMap::new(), BTreeSet::new(), BTreeSet::new());
        let refused = names
            .get(&Key::database("orders"))
            .expect_err("every role name built from `pg` is reserved");
        assert!(refused.to_string().contains("pg_orders"), "{refused}");
        assert!(names.proposals().is_empty());
    }

    // spec: PGDA#allocation
    #[test]
    fn a_recorded_allocation_is_given_back_unchanged() {
        let recorded = BTreeMap::from([(
            Key::database("orders"),
            Allocation {
                dbname: "kept_name".to_owned(),
                role_name: "kept_role".to_owned(),
                password: "kept_password".to_owned(),
            },
        )]);
        let names = Names::new("shop", recorded, BTreeSet::new(), BTreeSet::new());
        let got = names.get(&Key::database("orders")).expect("a name is free");
        assert_eq!(got.dbname, "kept_name");
        assert_eq!(got.password, "kept_password");
        assert!(names.proposals().is_empty());
    }

    // spec: PGDA#allocation
    #[test]
    fn a_proposal_is_given_back_unchanged_within_one_evaluation() {
        let names = Names::new("shop", BTreeMap::new(), BTreeSet::new(), BTreeSet::new());
        let first = names.get(&Key::database("orders")).expect("a name is free");
        let second = names.get(&Key::database("orders")).expect("a name is free");
        assert_eq!(first, second);
        assert_eq!(names.proposals().len(), 1);
    }

    // spec: PGDB#connection-details
    #[test]
    fn running_the_script_again_gives_back_what_the_evaluation_held() {
        let recorded = BTreeMap::from([(
            Key::database("orders"),
            Allocation {
                dbname: "shop_orders".into(),
                role_name: "shop_orders".into(),
                password: "recorded".into(),
            },
        )]);
        let names = Names::new("shop", recorded, BTreeSet::new(), BTreeSet::new());
        let owner = names.get(&Key::database("orders")).expect("a name is free");
        let reporting = names
            .get(&Key::role("orders", "reporting"))
            .expect("a name is free");
        let held = names.held();
        assert_eq!(held.proposals().len(), 1);

        let again = held.names();
        assert_eq!(again.get(&Key::database("orders")), Ok(owner));
        assert_eq!(again.get(&Key::role("orders", "reporting")), Ok(reporting));
        assert!(again.proposals().is_empty());
    }

    // spec: PGDB#connection-details
    #[test]
    fn placeholders_are_the_same_on_every_run_and_propose_nothing() {
        let first = Names::placeholders();
        let second = Names::placeholders();
        let key = Key::role("orders", "reporting");
        assert_eq!(first.get(&key), second.get(&key));
        let got = first.get(&key).expect("a placeholder is free");
        assert_eq!(got.dbname, "app_orders");
        assert_eq!(got.role_name, "app_orders_reporting");
        assert_eq!(got.password.len(), password().len());
    }

    // spec: PGDA#allocation
    #[test]
    fn a_password_is_128_bits_in_uri_safe_characters() {
        let password = password();
        assert_eq!(URL_SAFE_NO_PAD.decode(&password).unwrap().len(), 16);
        assert!(
            password
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
        assert_ne!(password, super::password());
    }
}
