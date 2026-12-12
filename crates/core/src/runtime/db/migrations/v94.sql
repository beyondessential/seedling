-- The ID range each range holder's containers map their IDs 0 to 65535 onto,
-- recorded before the holder's first container is created. `record_name` is
-- the name the range is published under in the host's user database,
-- recorded before the publication is written; `published` is set once it has
-- been. `released` is set once no unit or container of the holder exists: the
-- publication is then removed, and the row deleted after it.
CREATE TABLE id_ranges (
    base        INTEGER PRIMARY KEY,
    holder_kind TEXT    NOT NULL,
    holder_id   TEXT    NOT NULL,
    record_name TEXT    NOT NULL UNIQUE,
    published   INTEGER NOT NULL DEFAULT 0,
    released    INTEGER NOT NULL DEFAULT 0,
    UNIQUE (holder_kind, holder_id)
);
