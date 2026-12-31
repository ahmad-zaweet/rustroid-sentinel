-- Each asteroid's most recent close-approach date, stored so that the catalog
-- can sort and page on an index. `load` and `prune` keep it current.
ALTER TABLE asteroids
    ADD COLUMN IF NOT EXISTS latest_approach_date DATE;

-- One index per direction, because both sort `NULLS LAST`.
CREATE INDEX IF NOT EXISTS idx_asteroids_latest_approach_date_asc
    ON asteroids (latest_approach_date ASC NULLS LAST, id ASC);
CREATE INDEX IF NOT EXISTS idx_asteroids_latest_approach_date_desc
    ON asteroids (latest_approach_date DESC NULLS LAST, id DESC);

-- Fills rows that predate the column. Migrations run at every start, so the
-- statement only touches rows that are still empty. It aggregates once and
-- joins, so a table without statistics cannot make it rescan per asteroid.
UPDATE asteroids AS asteroid
SET latest_approach_date = activity.latest_approach_date
FROM (
    SELECT approach.asteroid_id, MAX(approach.close_approach_date) AS latest_approach_date
    FROM approaches AS approach
    JOIN asteroids AS pending ON pending.id = approach.asteroid_id
    WHERE pending.latest_approach_date IS NULL
    GROUP BY approach.asteroid_id
) AS activity
WHERE activity.asteroid_id = asteroid.id;
