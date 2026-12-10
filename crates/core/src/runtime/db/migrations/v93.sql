-- The NAT64 translator's network device, recorded before the runtime creates
-- it and cleared once a teardown has confirmed it is gone. A device, and the
-- addresses and routes on it, are the translator's own only while this row
-- names it.
CREATE TABLE nat64_translator (
    singleton INTEGER PRIMARY KEY DEFAULT 1 CHECK (singleton = 1),
    link      TEXT    NOT NULL
);
