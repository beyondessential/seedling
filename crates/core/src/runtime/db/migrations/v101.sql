-- The events the host has published, as the event feed carries them, kept for
-- clients to read back until garbage collection deletes them.
CREATE TABLE IF NOT EXISTS event_history (
    event_id      INTEGER NOT NULL PRIMARY KEY,
    -- Microseconds since the Unix epoch, never greater than `event_id`, but
    -- for an `EventsDropped` marker, which carries the time of the event it
    -- comes before and an identifier one less than that event's.
    occurred_at   INTEGER NOT NULL,
    type          TEXT NOT NULL,
    app           TEXT,
    actor_kind    TEXT,
    actor_id      TEXT,
    actor_display TEXT,
    -- The whole event as JSON, masked before it was recorded.
    event         TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS event_history_type ON event_history (type, event_id);

CREATE INDEX IF NOT EXISTS event_history_app
    ON event_history (app, event_id) WHERE app IS NOT NULL;

CREATE INDEX IF NOT EXISTS event_history_actor
    ON event_history (actor_kind, actor_id, event_id)
    WHERE actor_kind IS NOT NULL AND actor_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS event_history_occurred_at ON event_history (occurred_at);
