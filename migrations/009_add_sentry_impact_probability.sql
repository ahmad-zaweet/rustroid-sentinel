-- Cumulative impact probability from JPL Sentry (`ip`), stored next to the
-- Torino/Palermo scales so Discord alerts can show it. NULL means the object
-- is not a current Sentry virtual impactor, or has not been re-checked since
-- this column was added.
ALTER TABLE asteroids
    ADD COLUMN IF NOT EXISTS impact_probability DOUBLE PRECISION;
