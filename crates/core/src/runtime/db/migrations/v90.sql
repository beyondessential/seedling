-- The Canopy applications each app is reported as: the app's own, of the type
-- `canopy_apps` holds, and one for each other type its resources declare.
-- `last_grade` is the `health/app` result graded for the application before a
-- lifecycle operation began, which is re-sent while the app is operating.
CREATE TABLE canopy_applications (
    app        TEXT NOT NULL,
    type       TEXT NOT NULL,
    last_grade TEXT,
    PRIMARY KEY (app, type)
);

-- What `canopy_apps` held of each app becomes its own application's. The
-- column it was held in is no longer read.
INSERT INTO canopy_applications (app, type, last_grade)
SELECT app, type, last_grade FROM canopy_apps;

-- The resources that belong to an application other than their app's own,
-- from the latest successful evaluation of the app's definition.
CREATE TABLE canopy_resource_applications (
    app           TEXT NOT NULL,
    resource_type TEXT NOT NULL,
    resource_name TEXT NOT NULL,
    type          TEXT NOT NULL,
    PRIMARY KEY (app, resource_type, resource_name)
);
