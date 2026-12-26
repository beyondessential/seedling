-- The outcome of the latest report for each source the runtime sends reported
-- checks under, other than the sources the Seedling and host reports carry,
-- made under the registration `registration_id`. An outcome goes once no
-- report is due for its source, and with the registration.
CREATE TABLE canopy_source_reports (
    registration_id TEXT    NOT NULL,
    source          TEXT    NOT NULL,
    at              TEXT    NOT NULL,
    ok              INTEGER NOT NULL,
    error           TEXT,
    PRIMARY KEY (registration_id, source)
);
