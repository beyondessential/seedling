-- spec: CHAIN#strategy-identifiers
-- Every way of getting a certificate is a strategy in one chain, and a policy
-- or a site ingress's mode pins a hostname to one of them.

-- `acme` meant "whatever the runtime chooses" and now means DNS-01 alone, so
-- the site ingresses that had it follow the chain.
UPDATE site_ingresses SET tls_provider = 'auto' WHERE tls_provider = 'acme';

-- The first DNS provider used to bring a `*` policy with it, written in the
-- same transaction. It would now keep every public name from every other
-- strategy. Any other `*` policy is the operator's.
DELETE FROM tls_policies
 WHERE hostname = '*'
   AND strategy = 'acme_dns'
   AND EXISTS (
       SELECT 1 FROM tls_dns_providers AS provider
        WHERE provider.name = tls_policies.dns_provider
          AND provider.created_at = tls_policies.updated_at
   );

-- A `manual` policy has had no effect since certificates were matched by the
-- names they carry.
DELETE FROM tls_policies WHERE strategy = 'manual';

-- spec: TLS#policies
-- An exact policy on an internal name can name only the internal CA, which no
-- stored policy does.
DELETE FROM tls_policies
 WHERE hostname NOT GLOB '*[*]*'
   AND (
       instr(hostname, '.') = 0
       OR instr(hostname, ':') > 0
       OR hostname NOT GLOB '*[^0-9.]*'
       OR lower(hostname) GLOB '*.localhost'
       OR lower(hostname) GLOB '*.local'
       OR lower(hostname) GLOB '*.internal'
   );

CREATE TABLE tls_policies_new (
    hostname     TEXT PRIMARY KEY,
    strategy     TEXT NOT NULL
        CHECK (strategy IN ('internal', 'canopy', 'acme', 'http01')),
    -- The one provider DNS-01 may use, or NULL for whichever covers the name.
    dns_provider TEXT REFERENCES tls_dns_providers(name) ON DELETE RESTRICT,
    updated_at   INTEGER NOT NULL,
    CHECK (strategy = 'acme' OR dns_provider IS NULL)
);
-- Patterns match whatever their case, so of two that differ only in it the
-- newer stands.
INSERT INTO tls_policies_new (hostname, strategy, dns_provider, updated_at)
SELECT lower(hostname),
       CASE strategy WHEN 'acme_dns' THEN 'acme' ELSE strategy END,
       dns_provider,
       updated_at
  FROM tls_policies
 WHERE true
 ORDER BY updated_at DESC
ON CONFLICT(hostname) DO NOTHING;
DROP TABLE tls_policies;
ALTER TABLE tls_policies_new RENAME TO tls_policies;

CREATE TRIGGER backup_config_tls_policies_insert AFTER INSERT ON tls_policies
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_tls_policies_update AFTER UPDATE ON tls_policies
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_tls_policies_delete AFTER DELETE ON tls_policies
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

-- A position was an index into the chain, which can now change length under it.
-- The chains it indexed held at most Canopy and then the proxy, and a hostname
-- recorded at a strategy its chain does not hold moves to the one after it.
CREATE TABLE tls_chain_state_new (
    hostname            TEXT PRIMARY KEY,
    replacing_cert_id   INTEGER,
    replacing_not_after INTEGER,
    strategy            TEXT NOT NULL
        CHECK (strategy IN ('tailscale', 'internal', 'canopy', 'acme', 'http01')),
    strategy_since      INTEGER NOT NULL,
    open_order_since    INTEGER,
    last_error          TEXT,
    retry_not_before    INTEGER,
    updated_at          INTEGER NOT NULL,
    csr_rejected        INTEGER NOT NULL DEFAULT 0
);
INSERT INTO tls_chain_state_new
    (hostname, replacing_cert_id, replacing_not_after, strategy, strategy_since,
     open_order_since, last_error, retry_not_before, updated_at, csr_rejected)
SELECT hostname, replacing_cert_id, replacing_not_after,
       CASE step WHEN 0 THEN 'canopy' ELSE 'http01' END, step_since,
       open_order_since, last_error, retry_not_before, updated_at, csr_rejected
  FROM tls_chain_state;
DROP TABLE tls_chain_state;
ALTER TABLE tls_chain_state_new RENAME TO tls_chain_state;

-- The strategy that made the attempt, NULL for attempts made before it was
-- recorded.
ALTER TABLE tls_cert_attempts ADD COLUMN strategy TEXT;

-- spec: TLS#dns-providers
-- The names of the zones last read under the provider's current credentials, as
-- a JSON array, or NULL when none has been.
ALTER TABLE tls_dns_providers ADD COLUMN zones TEXT;
ALTER TABLE tls_dns_providers ADD COLUMN zones_read_at INTEGER;

-- What a provider holds is read, not configured.
DROP TRIGGER backup_config_tls_dns_providers_update;
CREATE TRIGGER backup_config_tls_dns_providers_update
AFTER UPDATE OF name, kind, config_ciphertext ON tls_dns_providers
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;
