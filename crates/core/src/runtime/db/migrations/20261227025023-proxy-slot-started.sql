-- spec: INFRA#what-the-proxy-serves
-- The proxy container a run started and has yet to report what came of, which
-- is how a later iteration tells a proxy that was started and given nothing
-- from one that was already running and serving what the run before gave it.
ALTER TABLE caddy_state ADD COLUMN started_unreported TEXT;
