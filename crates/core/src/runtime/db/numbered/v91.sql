-- The checks the pods of each app report to the metadata endpoint: one report
-- for each pod, replaced whole by each report the pod makes.
--
-- A pod is named by its resource type and its name, or, for an anonymous job,
-- by the display name of its instance, with `anonymous` set. `accepted_at` is
-- when the runtime accepted the report, as an RFC 3339 timestamp, and the
-- report expires `valid_for` seconds after it. `checks` is the JSON array of
-- the checks the runtime kept from the report.
CREATE TABLE check_reports (
    app         TEXT    NOT NULL,
    pod_type    TEXT    NOT NULL,
    pod_name    TEXT    NOT NULL,
    anonymous   INTEGER NOT NULL,
    accepted_at TEXT    NOT NULL,
    valid_for   INTEGER NOT NULL,
    checks      TEXT    NOT NULL,
    PRIMARY KEY (app, pod_type, pod_name, anonymous)
);
