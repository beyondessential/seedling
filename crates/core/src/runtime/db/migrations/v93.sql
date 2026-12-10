-- The NAT64 translator's network device and the routes through it, recorded
-- before the runtime creates them and cleared once a teardown has confirmed
-- they are gone. A device or route is the translator's own only while this
-- row names it.
CREATE TABLE nat64_translator (
    singleton INTEGER PRIMARY KEY DEFAULT 1 CHECK (singleton = 1),
    link      TEXT    NOT NULL,
    routes    TEXT    NOT NULL
);
