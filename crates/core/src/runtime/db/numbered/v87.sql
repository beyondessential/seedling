-- The outcome of the latest host report made under the registration, beside
-- the Seedling report's in the `report_*` columns. Each kind's three columns
-- are written together or not at all.
ALTER TABLE canopy_registration ADD COLUMN host_report_at TEXT;
ALTER TABLE canopy_registration ADD COLUMN host_report_ok INTEGER;
ALTER TABLE canopy_registration ADD COLUMN host_report_error TEXT;

-- A report failure is now filed under the kind of report that failed. One
-- filed before there was a second kind was the Seedling report's, so it
-- carries on under that subject and clears when a Seedling report next
-- succeeds, rather than being left under a subject nothing clears.
UPDATE faults
SET subject = 'seedling'
WHERE cleared_at IS NULL
  AND app = 'seedling'
  AND kind = 'canopy_report_failed'
  AND subject = '';
