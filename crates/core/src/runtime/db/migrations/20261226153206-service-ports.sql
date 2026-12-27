-- spec: SVC#assigned-ports
-- The port assigned to each named service whose script gives it none. A row
-- stays for as long as its app is registered, whether or not the definition
-- still declares the service.
CREATE TABLE service_ports (
    app     TEXT    NOT NULL,
    service TEXT    NOT NULL,
    port    INTEGER NOT NULL,
    PRIMARY KEY (app, service),
    UNIQUE (app, port)
);
