//! The statements the runtime runs on a cluster, as its superuser, to bring
//! an app's Postgres database into the state the app's definition and
//! [PGDA](../../../../.workhorse/specs/runtime/postgres/databases.md) call for.
//!
//! Every method answers what it found as well as what it did, so that a pass
//! changes nothing on a database that is already as it should be.

use std::path::Path;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::{Digest as _, Sha256};
use tokio_postgres::Client;

use super::probe;

/// Quote `name` as an SQL identifier.
pub fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Quote `value` as an SQL string literal.
///
/// The runtime's connections run with `standard_conforming_strings` on, the
/// default, under which a backslash in a literal is itself.
pub fn literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// The most iterations of a verifier that is recomputed.
///
/// PostgreSQL's default is 4096. A verifier is text a superuser can set to
/// anything, and each pass would redo its work, so a verifier past this is
/// taken not to match rather than recomputed.
const MAX_SCRAM_ITERATIONS: u32 = 1_000_000;

/// Whether `verifier`, a role's SCRAM-SHA-256 verifier as `pg_authid` holds
/// it, is the one `password` makes.
///
/// The check recomputes the verifier's stored key from the password with the
/// verifier's own salt and iteration count, so a password that is already set
/// is left as it is rather than set again.
// spec: PGDA#readiness
pub fn scram_matches(verifier: &str, password: &str) -> bool {
    let Some(rest) = verifier.strip_prefix("SCRAM-SHA-256$") else {
        return false;
    };
    let Some((params, keys)) = rest.split_once('$') else {
        return false;
    };
    let Some((iterations, salt)) = params.split_once(':') else {
        return false;
    };
    let Some((stored, _server)) = keys.split_once(':') else {
        return false;
    };
    let (Ok(iterations), Ok(salt), Ok(stored)) = (
        iterations.parse::<u32>(),
        STANDARD.decode(salt),
        STANDARD.decode(stored),
    ) else {
        return false;
    };
    if iterations == 0 || iterations > MAX_SCRAM_ITERATIONS {
        return false;
    }
    let salted = pbkdf2::pbkdf2_hmac_array::<Sha256, 32>(password.as_bytes(), &salt, iterations);
    let mut client_key = Hmac::<Sha256>::new_from_slice(&salted).expect("any key length");
    client_key.update(b"Client Key");
    let client_key = client_key.finalize().into_bytes();
    Sha256::digest(client_key).as_slice() == stored.as_slice()
}

/// The attributes of a role that the runtime sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleAttributes {
    pub login: bool,
    pub superuser: bool,
    pub create_db: bool,
    pub create_role: bool,
    pub replication: bool,
    pub bypass_rls: bool,
}

impl RoleAttributes {
    /// What an app's role is: able to log in, and nothing else.
    // spec: PGDA#roles
    pub const APP: Self = Self {
        login: true,
        superuser: false,
        create_db: false,
        create_role: false,
        replication: false,
        bypass_rls: false,
    };

    /// An app's role that its definition no longer declares.
    // spec: PGDA#readiness
    pub const RETIRED: Self = Self {
        login: false,
        ..Self::APP
    };

    fn clauses(self) -> String {
        let mut out = String::new();
        for (on, yes, no) in [
            (self.login, "LOGIN", "NOLOGIN"),
            (self.superuser, "SUPERUSER", "NOSUPERUSER"),
            (self.create_db, "CREATEDB", "NOCREATEDB"),
            (self.create_role, "CREATEROLE", "NOCREATEROLE"),
            (self.replication, "REPLICATION", "NOREPLICATION"),
            (self.bypass_rls, "BYPASSRLS", "NOBYPASSRLS"),
        ] {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(if on { yes } else { no });
        }
        out
    }
}

/// The statement that creates `role` with `attributes` and `password`.
pub fn create_role_sql(role: &str, attributes: RoleAttributes, password: &str) -> String {
    format!(
        "CREATE ROLE {} {} PASSWORD {}",
        ident(role),
        attributes.clauses(),
        literal(password)
    )
}

/// The statement that gives `role` `attributes`.
pub fn alter_role_sql(role: &str, attributes: RoleAttributes) -> String {
    format!("ALTER ROLE {} {}", ident(role), attributes.clauses())
}

/// A connection to one database of a cluster, as its superuser.
pub struct Session {
    client: Client,
}

type Result<T> = std::result::Result<T, String>;

fn failed(what: &str, e: tokio_postgres::Error) -> String {
    match e.as_db_error() {
        Some(db) => format!("{what}: {}", db.message()),
        None => format!("{what}: {e}"),
    }
}

impl Session {
    /// Connect to `dbname` of the cluster whose socket is in `socket_dir`.
    // spec: PGCL#reaching-a-cluster
    pub async fn connect(socket_dir: &Path, dbname: &str) -> Result<Self> {
        let client = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            probe::connect_to(socket_dir, dbname),
        )
        .await
        .map_err(|_| format!("connecting to {dbname} timed out"))?
        .map_err(|e| failed(&format!("connecting to {dbname}"), e))?;
        Ok(Self { client })
    }

    async fn flag(
        &self,
        what: &str,
        sql: &str,
        params: &[&(dyn tokio_postgres::types::ToSql + Sync)],
    ) -> Result<bool> {
        let row = self
            .client
            .query_one(sql, params)
            .await
            .map_err(|e| failed(what, e))?;
        Ok(row.get(0))
    }

    #[cfg(test)]
    pub(crate) async fn run_for_tests(&self, what: &str, sql: &str) -> Result<()> {
        self.run(what, sql).await
    }

    async fn run(&self, what: &str, sql: &str) -> Result<()> {
        self.client
            .batch_execute(sql)
            .await
            .map_err(|e| failed(what, e))
    }

    /// The first column of the first row `sql` answers, as text, for a test to
    /// compare.
    #[cfg(test)]
    pub async fn query_text(&self, sql: &str, param: &str) -> Option<String> {
        self.client
            .query_opt(sql, &[&param])
            .await
            .expect("the query runs")
            .and_then(|row| row.get::<_, Option<String>>(0))
    }

    /// Whether the cluster holds a database named `dbname`.
    pub async fn database_exists(&self, dbname: &str) -> Result<bool> {
        self.flag(
            "looking for a database",
            "SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)",
            &[&dbname],
        )
        .await
    }

    /// Whether the cluster holds a role named `role`.
    pub async fn role_exists(&self, role: &str) -> Result<bool> {
        self.flag(
            "looking for a role",
            "SELECT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = $1)",
            &[&role],
        )
        .await
    }

    /// The role that owns `dbname`, where the cluster holds it.
    pub async fn database_owner(&self, dbname: &str) -> Result<Option<String>> {
        let row = self
            .client
            .query_opt(
                "SELECT r.rolname FROM pg_database d JOIN pg_roles r ON r.oid = d.datdba \
                 WHERE d.datname = $1",
                &[&dbname],
            )
            .await
            .map_err(|e| failed("reading a database's owner", e))?;
        Ok(row.map(|row| row.get(0)))
    }

    /// Create `dbname` owned by `owner`.
    pub async fn create_database(&self, dbname: &str, owner: &str) -> Result<()> {
        self.run(
            "creating a database",
            &format!("CREATE DATABASE {} OWNER {}", ident(dbname), ident(owner)),
        )
        .await
    }

    /// Make `owner` own `dbname`.
    pub async fn set_database_owner(&self, dbname: &str, owner: &str) -> Result<()> {
        self.run(
            "changing a database's owner",
            &format!("ALTER DATABASE {} OWNER TO {}", ident(dbname), ident(owner)),
        )
        .await
    }

    /// The attributes of `role`, where the cluster holds it.
    pub async fn role_attributes(&self, role: &str) -> Result<Option<RoleAttributes>> {
        let row = self
            .client
            .query_opt(
                "SELECT rolcanlogin, rolsuper, rolcreatedb, rolcreaterole, rolreplication, \
                 rolbypassrls FROM pg_roles WHERE rolname = $1",
                &[&role],
            )
            .await
            .map_err(|e| failed("reading a role's attributes", e))?;
        Ok(row.map(|row| RoleAttributes {
            login: row.get(0),
            superuser: row.get(1),
            create_db: row.get(2),
            create_role: row.get(3),
            replication: row.get(4),
            bypass_rls: row.get(5),
        }))
    }

    /// Create `role` with `attributes` and `password`.
    pub async fn create_role(
        &self,
        role: &str,
        attributes: RoleAttributes,
        password: &str,
    ) -> Result<()> {
        self.run(
            "creating a role",
            &create_role_sql(role, attributes, password),
        )
        .await
    }

    /// Give `role` `attributes`.
    pub async fn set_role_attributes(&self, role: &str, attributes: RoleAttributes) -> Result<()> {
        self.run(
            "changing a role's attributes",
            &alter_role_sql(role, attributes),
        )
        .await
    }

    /// Whether `role`'s password is `password`. `None` where the role has no
    /// SCRAM password.
    // spec: PGDA#readiness
    pub async fn password_is(&self, role: &str, password: &str) -> Result<Option<bool>> {
        let row = self
            .client
            .query_opt(
                "SELECT rolpassword FROM pg_authid WHERE rolname = $1",
                &[&role],
            )
            .await
            .map_err(|e| failed("reading a role's password", e))?;
        Ok(row
            .and_then(|row| row.get::<_, Option<String>>(0))
            .map(|verifier| scram_matches(&verifier, password)))
    }

    /// Set `role`'s password to `password`.
    pub async fn set_password(&self, role: &str, password: &str) -> Result<()> {
        self.run(
            "setting a role's password",
            &format!("ALTER ROLE {} PASSWORD {}", ident(role), literal(password)),
        )
        .await
    }

    /// The roles `role` is a member of.
    pub async fn memberships(&self, role: &str) -> Result<Vec<String>> {
        let rows = self
            .client
            .query(
                "SELECT g.rolname FROM pg_auth_members m \
                 JOIN pg_roles g ON g.oid = m.roleid \
                 JOIN pg_roles r ON r.oid = m.member WHERE r.rolname = $1 ORDER BY g.rolname",
                &[&role],
            )
            .await
            .map_err(|e| failed("reading a role's memberships", e))?;
        Ok(rows.into_iter().map(|row| row.get(0)).collect())
    }

    /// Take `role` out of `group`.
    pub async fn revoke_membership(&self, group: &str, role: &str) -> Result<()> {
        self.run(
            "removing a role's membership",
            &format!("REVOKE {} FROM {}", ident(group), ident(role)),
        )
        .await
    }

    /// Whether every role may connect to `dbname`, as a database's default.
    pub async fn public_may_connect(&self, dbname: &str) -> Result<bool> {
        self.flag(
            "reading a database's privileges",
            "SELECT EXISTS (SELECT 1 FROM pg_database d, \
             aclexplode(coalesce(d.datacl, acldefault('d', d.datdba))) a \
             WHERE d.datname = $1 AND a.grantee = 0 AND a.privilege_type = 'CONNECT')",
            &[&dbname],
        )
        .await
    }

    /// Stop every role but the database's own from connecting to `dbname`.
    pub async fn revoke_public_connect(&self, dbname: &str) -> Result<()> {
        self.run(
            "restricting a database's connections",
            &format!("REVOKE CONNECT ON DATABASE {} FROM PUBLIC", ident(dbname)),
        )
        .await
    }

    /// Whether `role` may connect to `dbname`.
    pub async fn may_connect(&self, role: &str, dbname: &str) -> Result<bool> {
        self.flag(
            "reading a role's privileges",
            "SELECT has_database_privilege($1, $2, 'CONNECT')",
            &[&role, &dbname],
        )
        .await
    }

    /// Let `role` connect to `dbname`.
    pub async fn grant_connect(&self, dbname: &str, role: &str) -> Result<()> {
        self.run(
            "granting a role access to its database",
            &format!(
                "GRANT CONNECT ON DATABASE {} TO {}",
                ident(dbname),
                ident(role)
            ),
        )
        .await
    }

    /// The connection limit of `dbname`, `-1` for none.
    pub async fn connection_limit(&self, dbname: &str) -> Result<Option<i32>> {
        let row = self
            .client
            .query_opt(
                "SELECT datconnlimit FROM pg_database WHERE datname = $1",
                &[&dbname],
            )
            .await
            .map_err(|e| failed("reading a database's connection limit", e))?;
        Ok(row.map(|row| row.get(0)))
    }

    /// Limit the connections to `dbname` to `limit`.
    pub async fn set_connection_limit(&self, dbname: &str, limit: i32) -> Result<()> {
        self.run(
            "limiting a database's connections",
            &format!("ALTER DATABASE {} CONNECTION LIMIT {limit}", ident(dbname)),
        )
        .await
    }

    /// The extensions the cluster can create, those whose control files it
    /// can see.
    pub async fn available_extensions(&self) -> Result<Vec<String>> {
        let rows = self
            .client
            .query(
                "SELECT name FROM pg_available_extensions ORDER BY name",
                &[],
            )
            .await
            .map_err(|e| failed("listing the cluster's extensions", e))?;
        Ok(rows.into_iter().map(|row| row.get(0)).collect())
    }

    /// The extensions created in the database this session is connected to.
    pub async fn extensions(&self) -> Result<Vec<String>> {
        let rows = self
            .client
            .query("SELECT extname FROM pg_extension ORDER BY extname", &[])
            .await
            .map_err(|e| failed("listing a database's extensions", e))?;
        Ok(rows.into_iter().map(|row| row.get(0)).collect())
    }

    /// Create `extension` in the database this session is connected to.
    pub async fn create_extension(&self, extension: &str) -> Result<()> {
        self.run(
            "creating an extension",
            &format!("CREATE EXTENSION IF NOT EXISTS {}", ident(extension)),
        )
        .await
    }

    /// Make `owner` own every object in the database this session is
    /// connected to that an extension does not own: its schemas, relations,
    /// functions, types and large objects.
    // spec: PGDA#adoption-of-placed-databases
    pub async fn take_ownership(&self, owner: &str) -> Result<()> {
        let script = format!(
            r#"DO $adopt$
DECLARE
    new_owner text := {owner};
    owner_oid oid := (SELECT oid FROM pg_roles WHERE rolname = {owner});
    r record;
BEGIN
    FOR r IN
        SELECT n.nspname FROM pg_namespace n
        WHERE n.nspname NOT LIKE 'pg\_%' AND n.nspname <> 'information_schema'
          AND n.nspowner <> owner_oid
          AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_namespace'::regclass
                          AND d.objid = n.oid AND d.deptype = 'e')
    LOOP
        EXECUTE format('ALTER SCHEMA %I OWNER TO %I', r.nspname, new_owner);
    END LOOP;
    FOR r IN
        SELECT n.nspname, c.relname, CASE c.relkind
            WHEN 'v' THEN 'VIEW' WHEN 'm' THEN 'MATERIALIZED VIEW'
            WHEN 'S' THEN 'SEQUENCE' WHEN 'f' THEN 'FOREIGN TABLE' ELSE 'TABLE' END AS what
        FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname NOT LIKE 'pg\_%' AND n.nspname <> 'information_schema'
          AND c.relowner <> owner_oid AND c.relkind IN ('r', 'p', 'v', 'm', 'S', 'f')
          AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_class'::regclass
                          AND d.objid = c.oid AND d.deptype IN ('e', 'a', 'i'))
    LOOP
        EXECUTE format('ALTER %s %I.%I OWNER TO %I', r.what, r.nspname, r.relname, new_owner);
    END LOOP;
    FOR r IN
        SELECT p.oid::regprocedure::text AS signature, CASE p.prokind
            WHEN 'p' THEN 'PROCEDURE' WHEN 'a' THEN 'AGGREGATE' ELSE 'FUNCTION' END AS what
        FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace
        WHERE n.nspname NOT LIKE 'pg\_%' AND n.nspname <> 'information_schema'
          AND p.proowner <> owner_oid
          AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_proc'::regclass
                          AND d.objid = p.oid AND d.deptype = 'e')
    LOOP
        EXECUTE format('ALTER %s %s OWNER TO %I', r.what, r.signature, new_owner);
    END LOOP;
    FOR r IN
        SELECT n.nspname, t.typname, CASE t.typtype WHEN 'd' THEN 'DOMAIN' ELSE 'TYPE' END AS what
        FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace
        WHERE n.nspname NOT LIKE 'pg\_%' AND n.nspname <> 'information_schema'
          AND t.typowner <> owner_oid AND t.typtype IN ('d', 'e', 'r', 'm')
          AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_type'::regclass
                          AND d.objid = t.oid AND d.deptype = 'e')
    LOOP
        EXECUTE format('ALTER %s %I.%I OWNER TO %I', r.what, r.nspname, r.typname, new_owner);
    END LOOP;
    FOR r IN SELECT oid FROM pg_largeobject_metadata WHERE lomowner <> owner_oid LOOP
        EXECUTE format('ALTER LARGE OBJECT %s OWNER TO %I', r.oid, new_owner);
    END LOOP;
END
$adopt$"#,
            owner = literal(owner)
        );
        self.run("taking over a database's objects", &script).await
    }

    /// Hand every object `from` owns in the database this session is
    /// connected to over to `to`.
    pub async fn reassign_owned(&self, from: &str, to: &str) -> Result<()> {
        self.run(
            "taking over a role's objects",
            &format!("REASSIGN OWNED BY {} TO {}", ident(from), ident(to)),
        )
        .await
    }

    /// The names of the databases `role` owns, other than `except`.
    pub async fn databases_owned_by(&self, role: &str) -> Result<Vec<String>> {
        let rows = self
            .client
            .query(
                "SELECT d.datname FROM pg_database d JOIN pg_roles r ON r.oid = d.datdba \
                 WHERE r.rolname = $1 ORDER BY d.datname",
                &[&role],
            )
            .await
            .map_err(|e| failed("listing the databases a role owns", e))?;
        Ok(rows.into_iter().map(|row| row.get(0)).collect())
    }

    /// Every database name the cluster holds.
    pub async fn databases(&self) -> Result<Vec<String>> {
        let rows = self
            .client
            .query(
                "SELECT datname FROM pg_database WHERE datallowconn ORDER BY datname",
                &[],
            )
            .await
            .map_err(|e| failed("listing a cluster's databases", e))?;
        Ok(rows.into_iter().map(|row| row.get(0)).collect())
    }
}

#[cfg(test)]
mod tests;
