-- The host's Canopy registration, held while it is enrolled. One row at most.
--
-- `registration_id` is local to this host and fresh for each registration, so
-- a write made for one registration never lands on the one that replaced it.
-- `device_key_ciphertext` is the device key's PKCS #8 PEM sealed under the
-- secret key. `registered_at` is when the registration was made,
-- `last_contact_at` when Canopy last answered a request made under it, and the
-- `report_*` columns the outcome of the latest status report made under it.
-- Timestamps are RFC 3339.
CREATE TABLE canopy_registration (
    singleton             INTEGER PRIMARY KEY DEFAULT 1 CHECK (singleton = 1),
    registration_id       TEXT NOT NULL,
    server_id             TEXT NOT NULL,
    device_id             TEXT NOT NULL,
    api_url               TEXT NOT NULL,
    device_key_ciphertext BLOB NOT NULL,
    registered_at         TEXT NOT NULL,
    last_contact_at       TEXT,
    report_at             TEXT,
    report_ok             INTEGER,
    report_error          TEXT
);

-- Canopy access, the server identifier resolved through an offering client and
-- the missing-offer timing went with the relay.
DROP TABLE canopy_settings;
ALTER TABLE canopy_apps DROP COLUMN since;

-- The missing-offer fault went with the relay, and nothing files or clears it
-- any more, so any still active would stay on the fault list for good. A
-- report failure recorded under the relay is in the same position: it clears
-- on a successful report or on discarding a stored registration, and a host
-- that has yet to enrol does neither. Retire both; the rows stay as history.
UPDATE faults
SET cleared_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
WHERE cleared_at IS NULL
  AND kind IN ('canopy_offer_absent', 'canopy_report_failed');
