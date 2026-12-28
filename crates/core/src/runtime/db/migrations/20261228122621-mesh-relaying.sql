-- spec: MSHM#setting-how-the-host-relays
-- Whether the host relays for other nodes, and the most it may in bits per
-- second, which is null for no limit.
ALTER TABLE mesh_settings ADD COLUMN relays INTEGER NOT NULL DEFAULT 1;
ALTER TABLE mesh_settings ADD COLUMN relay_limit INTEGER;
