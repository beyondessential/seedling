//! The Postgres databases a script declares, their roles, and the connection
//! details it hands its workloads.

use std::collections::BTreeSet;

use rhai::{CustomType, EvalAltResult, TypeBuilder};

use super::{
    Freezable, Holder, Port,
    resource::{Resource, ResourceKind, ResourceName},
    take::take_int_in_range,
};
use crate::runtime::barrier::runtime::is_in_action_closure;
use crate::runtime::postgres::names;

/// The port a Postgres database that sets none is reached at.
// spec: PGDB#builder-methods
pub const DEFAULT_PORT: Port = Port::from_u16(5432);

/// The major version a Postgres database that sets none requires.
// spec: PGDB#builder-methods
pub const DEFAULT_MIN_MAJOR: u32 = 18;

/// The oldest major version a Postgres database may require.
// spec: PGDB#builder-methods
const OLDEST_MAJOR: i64 = 18;

/// The connections a Postgres database that declares none takes.
// spec: PGDB#builder-methods
pub const DEFAULT_CONNECTIONS: Connections = Connections { min: 1, max: 20 };

/// The host every mount is reached at.
// spec: PGDB#connection-details
pub const MOUNT_HOST: &str = "localmount";

/// How many connections a Postgres database needs, and how many its roles
/// may hold open at once.
// spec: PGDB#builder-methods
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Connections {
    pub min: u32,
    pub max: u32,
}

/// What a script declares of one Postgres database.
// spec: PGDB#declaration
#[derive(Debug, Clone)]
pub struct PostgresDatabaseDef {
    /// The oldest major version a cluster may run to hold it.
    // spec: PGDB#builder-methods
    pub min_major: u32,
    /// The extensions it needs, by the name of their control file.
    // spec: PGDB#builder-methods
    pub extensions: BTreeSet<String>,
    /// The connections it needs and may hold open.
    // spec: PGDB#builder-methods
    pub connections: Connections,
    /// The port a pod that mounts it reaches it at.
    // spec: PGDB#builder-methods
    pub port: Port,
    /// Its additional roles, by the name the declaration gives them.
    // spec: PGDB#roles
    pub roles: BTreeSet<String>,
    // spec: BSL#descriptions
    pub description: Option<String>,
}

impl Default for PostgresDatabaseDef {
    fn default() -> Self {
        Self {
            min_major: DEFAULT_MIN_MAJOR,
            extensions: BTreeSet::new(),
            connections: DEFAULT_CONNECTIONS,
            port: DEFAULT_PORT,
            roles: BTreeSet::new(),
            description: None,
        }
    }
}

/// A Postgres database an app declares.
// spec: PGDB#declaration
#[derive(Debug, Clone)]
pub struct PostgresDatabase {
    pub name: ResourceName,
    pub def: Holder<PostgresDatabaseDef>,
    pub frozen: bool,
}

impl super::Freezable for PostgresDatabase {
    // spec: APP#static-resource-immutability
    fn is_frozen(&self) -> bool {
        // A Postgres database has no anonymous form, so every one is static
        // and immutable inside an action closure.
        self.frozen || is_in_action_closure()
    }
}

impl super::app::StaticResource for PostgresDatabase {
    const KIND: ResourceKind = ResourceKind::PostgresDatabase;

    fn from_resource(resource: &Resource) -> Option<&Self> {
        match resource {
            Resource::PostgresDatabase(db) => Some(db),
            _ => None,
        }
    }

    fn freeze(&mut self) {
        self.frozen = true;
    }
}

impl PostgresDatabase {
    pub fn new(name: ResourceName) -> Self {
        Self {
            name,
            def: Default::default(),
            frozen: false,
        }
    }

    /// The database's recorded name, or the name proposed for it by this
    /// evaluation.
    // spec: PGDB#connection-details
    pub fn dbname(&self) -> Result<String, Box<EvalAltResult>> {
        Ok(names::get(&names::Key::database(self.name.as_str()))?.dbname)
    }

    /// The owner role.
    // spec: PGDB#roles
    pub fn owner(&self) -> PostgresRole {
        PostgresRole {
            database: self.clone(),
            role: None,
        }
    }

    /// Declare the additional role `name`, or return it where it is already
    /// declared.
    // spec: PGDB#roles
    fn declare_role(&self, name: &str) -> PostgresRole {
        self.def.lock().roles.insert(name.to_owned());
        PostgresRole {
            database: self.clone(),
            role: Some(name.to_owned()),
        }
    }
}

/// A role of a Postgres database: its owner, or one the script declares.
// spec: PGDB#roles
#[derive(Debug, Clone)]
pub struct PostgresRole {
    pub database: PostgresDatabase,
    /// The role's name in the declaration, or `None` for the owner role.
    pub role: Option<String>,
}

impl PostgresRole {
    fn key(&self) -> names::Key {
        names::Key {
            database: self.database.name.as_str().to_owned(),
            role: self.role.clone(),
        }
    }

    /// The role's recorded name, or the name proposed for it by this
    /// evaluation.
    // spec: PGDB#connection-details
    pub fn name(&self) -> Result<String, Box<EvalAltResult>> {
        Ok(names::get(&self.key())?.role_name)
    }

    /// The role's password.
    ///
    /// A sensitive value, which the evaluation records so that it is withheld
    /// wherever it would otherwise be reported.
    // spec: PGDB#connection-details
    // spec: SEC#sensitive-value
    pub fn password(&self) -> Result<String, Box<EvalAltResult>> {
        let password = names::get(&self.key())?.password;
        crate::runtime::seeds::record_derived([password.as_bytes()]);
        Ok(password)
    }

    /// A connection URI naming the role, its password, the mount host, and
    /// the database's port and recorded name.
    // spec: PGDB#connection-details
    pub fn url(&self) -> Result<String, Box<EvalAltResult>> {
        let allocation = names::get(&self.key())?;
        crate::runtime::seeds::record_derived([allocation.password.as_bytes()]);
        let port = self.database.def.lock().port;
        Ok(format!(
            "postgresql://{user}:{password}@{host}:{port}/{dbname}",
            user = encode(&allocation.role_name),
            password = encode(&allocation.password),
            host = MOUNT_HOST,
            port = port.get(),
            dbname = encode(&allocation.dbname),
        ))
    }
}

/// `value` with every character the connection URI syntax requires to be
/// encoded percent-encoded.
// spec: PGDB#connection-details
fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        // The unreserved set of RFC 3986, which a URI carries as it stands.
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The extension name rules.
// spec: PGDB#builder-methods
fn take_extension_name(name: &str) -> Result<String, Box<EvalAltResult>> {
    let ok = (1..=63).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
    if ok {
        Ok(name.to_owned())
    } else {
        Err(format!(
            "extension name must be between 1 and 63 characters of lowercase letters, digits, \
             '_' and '-', got {name:?}"
        )
        .into())
    }
}

impl CustomType for PostgresDatabase {
    fn build(mut builder: TypeBuilder<Self>) {
        builder
            .with_name("PostgresDatabase")
            // spec: PGDB#builder-methods
            .with_fn(
                "min_major",
                |this: &mut Self, major: i64| -> Result<Self, Box<EvalAltResult>> {
                    let major = take_int_in_range::<u32>(
                        "major",
                        major,
                        OLDEST_MAJOR..=i64::from(u32::MAX),
                    )?;
                    this.ensure_unfrozen()?;
                    this.def.lock().min_major = major;
                    Ok(this.clone())
                },
            )
            // spec: PGDB#builder-methods
            .with_fn(
                "extension",
                |this: &mut Self, name: &str| -> Result<Self, Box<EvalAltResult>> {
                    let name = take_extension_name(name)?;
                    this.ensure_unfrozen()?;
                    this.def.lock().extensions.insert(name);
                    Ok(this.clone())
                },
            )
            // spec: PGDB#builder-methods
            .with_fn(
                "connections",
                |this: &mut Self, min: i64, max: i64| -> Result<Self, Box<EvalAltResult>> {
                    let min = take_int_in_range::<u32>("min", min, 1..=i64::from(u32::MAX))?;
                    let max = take_int_in_range::<u32>("max", max, 1..=i64::from(u32::MAX))?;
                    if min > max {
                        return Err(format!(
                            "`min` must be no greater than `max`, got min {min} and max {max}"
                        )
                        .into());
                    }
                    this.ensure_unfrozen()?;
                    this.def.lock().connections = Connections { min, max };
                    Ok(this.clone())
                },
            )
            // spec: PGDB#builder-methods
            .with_fn(
                "port",
                |this: &mut Self, port: i64| -> Result<Self, Box<EvalAltResult>> {
                    let port = Port::new(port)?;
                    this.ensure_unfrozen()?;
                    this.def.lock().port = port;
                    Ok(this.clone())
                },
            )
            // spec: BSL#descriptions
            .with_fn(
                "description",
                |this: &mut Self, desc: &str| -> Result<Self, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    this.def.lock().description = Some(desc.to_owned());
                    Ok(this.clone())
                },
            )
            // spec: PGDB#roles
            .with_fn("owner", |this: &mut Self| -> PostgresRole { this.owner() })
            // spec: PGDB#roles
            .with_fn(
                "role",
                |this: &mut Self, name: &str| -> Result<PostgresRole, Box<EvalAltResult>> {
                    super::validate_name(name)?;
                    super::app::ensure_not_validating()?;
                    if is_in_action_closure() {
                        if !this.def.lock().roles.contains(name) {
                            return Err(format!(
                                "no role named '{name}' is declared on Postgres database '{}'",
                                this.name
                            )
                            .into());
                        }
                        return Ok(PostgresRole {
                            database: this.clone(),
                            role: Some(name.to_owned()),
                        });
                    }
                    this.ensure_unfrozen()?;
                    Ok(this.declare_role(name))
                },
            )
            // spec: PGDB#connection-details
            .with_fn(
                "dbname",
                |this: &mut Self| -> Result<String, Box<EvalAltResult>> { this.dbname() },
            )
            // spec: PGDB#connection-details
            .with_fn("host", |_this: &mut Self| -> String {
                MOUNT_HOST.to_owned()
            })
            // spec: PGDB#connection-details
            .with_fn("port", |this: &mut Self| -> i64 {
                i64::from(this.def.lock().port.get())
            })
            // spec: PGDB#connection-details
            .with_fn(
                "url",
                |this: &mut Self| -> Result<String, Box<EvalAltResult>> { this.owner().url() },
            );
    }
}

impl CustomType for PostgresRole {
    fn build(mut builder: TypeBuilder<Self>) {
        builder
            .with_name("PostgresRole")
            // spec: PGDB#connection-details
            .with_fn(
                "name",
                |this: &mut Self| -> Result<String, Box<EvalAltResult>> { this.name() },
            )
            // spec: PGDB#connection-details
            .with_fn(
                "password",
                |this: &mut Self| -> Result<String, Box<EvalAltResult>> { this.password() },
            )
            // spec: PGDB#connection-details
            .with_fn(
                "url",
                |this: &mut Self| -> Result<String, Box<EvalAltResult>> { this.url() },
            );
    }
}

/// A Postgres database a pod mounts, as `pod.mount(db)` takes it.
// spec: PGDB#mounting
#[derive(Debug, Clone)]
pub struct PostgresMount {
    pub database: ResourceName,
    /// The database's declaration, shared with it, so that a port set after
    /// the mount is the one the mount is reached at.
    def: Holder<PostgresDatabaseDef>,
}

impl PostgresMount {
    /// The port the pod reaches the database at: the database's own, as the
    /// definition leaves it.
    // spec: PGDB#mounting
    pub fn port(&self) -> Port {
        self.def.lock().port
    }
}

impl From<&PostgresDatabase> for PostgresMount {
    fn from(db: &PostgresDatabase) -> Self {
        Self {
            database: db.name.clone(),
            def: std::sync::Arc::clone(&db.def),
        }
    }
}
