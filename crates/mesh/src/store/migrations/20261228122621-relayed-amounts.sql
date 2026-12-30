-- spec: MPRC#relayed-amounts
-- How much this host has carried for each two nodes, in steps of time.
CREATE TABLE relayed_amount (
    from_ms INTEGER NOT NULL,
    -- The two in order of their IDs.
    one     BLOB NOT NULL,
    other   BLOB NOT NULL,
    bytes   INTEGER NOT NULL,
    PRIMARY KEY (from_ms, one, other)
);
