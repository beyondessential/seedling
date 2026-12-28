-- The links whose peers expose no such service to this host.
CREATE TABLE refused_link (
    node     BLOB NOT NULL,
    port     INTEGER NOT NULL,
    protocol TEXT NOT NULL,
    PRIMARY KEY (node, port, protocol)
);
