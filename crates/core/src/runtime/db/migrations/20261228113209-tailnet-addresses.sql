-- spec: LINUX#tailnet-interface
-- The host's own addresses on its tailnet, as the Tailscale daemon last
-- reported them.
CREATE TABLE tailnet_addresses (
    address TEXT NOT NULL PRIMARY KEY
);
