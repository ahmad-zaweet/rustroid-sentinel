-- Recomputes every stored hazard class with the energy-based rules of
-- `classify_hazard` in `src/transform/mod.rs`. Keep both in step.
--
-- Impact energy (megatons of TNT) is 0.5 * mass * v_impact^2 for a sphere of
-- the average diameter at 2600 kg/m3. v_impact combines the relative speed
-- with Earth's escape velocity (11.186 km/s). One megaton is 4.184e15 joules.
--
-- Critical: PHA and miss distance < 0.05 AU.
-- High:     miss distance < 0.05 AU and energy >= 10 Mt.
-- Medium:   (miss distance < 0.05 AU and energy >= 1 Mt) or energy >= 100 Mt.
-- Low:      everything else.
--
-- Migrations run at every start, so the statement only touches rows whose
-- class differs. A second run changes nothing.
UPDATE approaches AS approach
SET hazard_classification = scored.new_hazard_classification
FROM (
    SELECT
        candidate.id,
        CASE
            WHEN asteroid.is_potentially_hazardous AND candidate.miss_distance_astronomical < 0.05
                THEN 'Critical'
            WHEN candidate.miss_distance_astronomical < 0.05 AND energy.megatons >= 10
                THEN 'High'
            WHEN (candidate.miss_distance_astronomical < 0.05 AND energy.megatons >= 1)
                OR energy.megatons >= 100
                THEN 'Medium'
            ELSE 'Low'
        END AS new_hazard_classification
    FROM approaches AS candidate
    JOIN asteroids AS asteroid ON asteroid.id = candidate.asteroid_id
    CROSS JOIN LATERAL (
        SELECT 0.5 * 2600 * (pi() / 6)
            * power(asteroid.estimated_diameter_avg_km * 1000, 3)
            * (power(candidate.velocity_km_per_s * 1000, 2) + power(11186, 2))
            / 4.184e15 AS megatons
    ) AS energy
) AS scored
WHERE scored.id = approach.id
  AND approach.hazard_classification IS DISTINCT FROM scored.new_hazard_classification;
