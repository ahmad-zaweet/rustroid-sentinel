//! # Transformation & Classification Logic
//!
//! This module handles the conversion of raw NASA NeoWs API responses into our
//! internal domain models. It also contains the core logic for assessing the
//! threat level of each asteroid approach.

use chrono::Utc;
use tracing::{debug, info, warn};

pub mod embedding;

use crate::models::HazardClassification;
use crate::models::approach::Approach;
use crate::models::asteroid::Asteroid;
use crate::nasa::asteroid_neows::responses::NeoFeed;

/// Transforms a NASA NeoWs API feed response into domain models.
///
/// Each `NearEarthObject` in the feed is converted into an [`Asteroid`], and each
/// of its `CloseApproachData` entries becomes an [`Approach`] linked to that asteroid.
///
/// # Arguments
///
/// * `feed` - A reference to the deserialized NASA [`NeoFeed`] response.
///
/// # Returns
///
/// A vector of tuples, each containing an [`Asteroid`] and its associated `Vec<Approach>`.
pub fn transform_neo_feed(feed: &NeoFeed) -> Vec<(Asteroid, Vec<Approach>)> {
    let mut results = Vec::with_capacity(feed.element_count as usize);
    let now = Utc::now();

    for neos in feed.near_earth_objects.values() {
        for neo in neos {
            let asteroid_id = Asteroid::generate_id(&neo.neo_reference_id);

            let asteroid = Asteroid {
                id: asteroid_id,
                neo_reference_id: neo.neo_reference_id.clone(),
                name: neo.name.clone(),
                absolute_magnitude: neo.absolute_magnitude_h,
                estimated_diameter_min_km: neo.estimated_diameter.kilometers.estimated_diameter_min,
                estimated_diameter_max_km: neo.estimated_diameter.kilometers.estimated_diameter_max,
                is_potentially_hazardous: neo.is_potentially_hazardous_asteroid,
                is_sentry_object: neo.is_sentry_object,
                nasa_jpl_url: neo.nasa_jpl_url.clone(),
                torino_scale: None,
                palermo_scale: None,
                sentry_checked_at: None,
                created_at: now,
                updated_at: now,
            };

            let mut approaches = Vec::with_capacity(neo.close_approach_data.len());
            for cad in &neo.close_approach_data {
                let diameter_avg_km: f64 =
                    (neo.estimated_diameter.kilometers.estimated_diameter_min
                        + neo.estimated_diameter.kilometers.estimated_diameter_max)
                        / 2.0;
                let classification = classify_hazard(
                    diameter_avg_km,
                    cad.relative_velocity.kilometers_per_second,
                    cad.miss_distance.astronomical,
                    neo.is_potentially_hazardous_asteroid,
                );

                let approach_id =
                    Approach::generate_id(&neo.neo_reference_id, cad.epoch_date_close_approach);

                approaches.push(Approach {
                    id: approach_id,
                    asteroid_id,
                    close_approach_date: cad.close_approach_date,
                    epoch_date_close_approach: cad.epoch_date_close_approach,
                    velocity_km_per_s: cad.relative_velocity.kilometers_per_second,
                    velocity_km_per_h: cad.relative_velocity.kilometers_per_hour,
                    miss_distance_km: cad.miss_distance.kilometers,
                    miss_distance_astronomical: cad.miss_distance.astronomical,
                    miss_distance_lunar: cad.miss_distance.lunar,
                    orbiting_body: cad.orbiting_body.clone(),
                    hazard_classification: classification,
                    created_at: now,
                });
            }

            debug!(
                neo_id = %neo.neo_reference_id,
                name = %neo.name,
                approaches = approaches.len(),
                "Transformed asteroid"
            );

            results.push((asteroid, approaches));
        }
    }

    let total_asteroids = results.len();
    let total_approaches: usize = results.iter().map(|(_, a)| a.len()).sum();
    info!(total_asteroids, total_approaches, "Transformation complete");

    results
}

/// Miss distance inside which an approach counts as close. It is NASA's own
/// limit for a Potentially Hazardous Asteroid (Earth MOID of 0.05 AU or less).
const CLOSE_APPROACH_DISTANCE_AU: f64 = 0.05;

/// Impact energy from which a close approach is `High`. By the Palermo
/// background frequency (`0.03 * E^-0.8` per year) an impact of this size
/// happens about once in 210 years. NASA does not define this cut-off, so it
/// is a heuristic of this project.
const HIGH_ENERGY_THRESHOLD_MEGATONS: f64 = 10.0;

/// Impact energy from which a close approach is `Medium`. About once in 33
/// years by the Palermo background frequency. A heuristic, like the one above.
const MEDIUM_ENERGY_THRESHOLD_MEGATONS: f64 = 1.0;

/// Impact energy from which an approach is `Medium` at any distance. About
/// once in 1,300 years by the Palermo background frequency. A heuristic.
const ANY_DISTANCE_ENERGY_THRESHOLD_MEGATONS: f64 = 100.0;

/// Bulk density assumed for every asteroid. NeoWs gives no density, and
/// NASA's Sentry pages state none. A typical stony-asteroid value.
const ASSUMED_DENSITY_KG_PER_CUBIC_METRE: f64 = 2600.0;

/// Earth's escape velocity. A falling object gains it, so impact speed is
/// higher than the relative speed that NeoWs reports.
const EARTH_ESCAPE_VELOCITY_KM_PER_S: f64 = 11.186;

const METRES_PER_KILOMETRE: f64 = 1000.0;

/// Energy released by one megaton of TNT, in joules.
const JOULES_PER_MEGATON_TNT: f64 = 4.184e15;

/// Estimates the kinetic energy of an impact, in megatons of TNT.
///
/// The asteroid is a sphere of `ASSUMED_DENSITY_KG_PER_CUBIC_METRE`. The
/// impact speed is the relative speed combined with Earth's escape velocity.
/// NASA states that Sentry energy is good to within a factor of three, and
/// this estimate is no better.
///
/// # Arguments
///
/// * `diameter_avg_km` - Average estimated diameter in kilometers.
/// * `velocity_km_s` - Relative velocity in kilometers per second.
///
/// # Returns
///
/// The impact energy in megatons of TNT.
pub fn compute_impact_energy_megatons(diameter_avg_km: f64, velocity_km_s: f64) -> f64 {
    let diameter_metres: f64 = diameter_avg_km * METRES_PER_KILOMETRE;
    let volume_cubic_metres: f64 = std::f64::consts::PI / 6.0 * diameter_metres.powi(3);
    let mass_kg: f64 = ASSUMED_DENSITY_KG_PER_CUBIC_METRE * volume_cubic_metres;
    let impact_velocity_m_s: f64 = (velocity_km_s.powi(2) + EARTH_ESCAPE_VELOCITY_KM_PER_S.powi(2))
        .sqrt()
        * METRES_PER_KILOMETRE;
    0.5 * mass_kg * impact_velocity_m_s.powi(2) / JOULES_PER_MEGATON_TNT
}

/// Classifies the hazard level of a near-Earth approach from its impact
/// energy, its miss distance and the NASA PHA designation.
///
/// # Classification Rules
///
/// First match wins:
///
/// 1. **Critical**: NASA PHA designation AND miss distance < 0.05 AU.
/// 2. **High**: miss distance < 0.05 AU AND impact energy >= 10 Mt.
/// 3. **Medium**: (miss distance < 0.05 AU AND impact energy >= 1 Mt) OR
///    impact energy >= 100 Mt at any distance.
/// 4. **Low**: Any approach not meeting the above criteria.
///
/// The 0.05 AU limit and the PHA designation come from NASA. The energy
/// cut-offs are project heuristics, see [`compute_impact_energy_megatons`] for
/// how the energy is estimated. Migration `010_recompute_hazard_classification.sql`
/// holds the same rules in SQL and must change with this function.
///
/// # Arguments
///
/// * `diameter_avg_km` - Average estimated diameter in kilometers.
/// * `velocity_km_s` - Relative velocity in kilometers per second.
/// * `miss_distance_au` - Miss distance in astronomical units.
/// * `is_pha` - Whether NASA designates this as a Potentially Hazardous Asteroid.
///
/// # Examples
///
/// ```rust
/// use rustroid_sentinel::transform::classify_hazard;
/// use rustroid_sentinel::models::HazardClassification;
///
/// // A PHA passing very close is Critical
/// let hazard = classify_hazard(0.3, 15.0, 0.04, true);
/// assert_eq!(hazard, HazardClassification::Critical);
///
/// // A large non-PHA passing close is High
/// let hazard = classify_hazard(0.15, 15.0, 0.04, false);
/// assert_eq!(hazard, HazardClassification::High);
///
/// // A small, slow, and distant object is Low risk
/// let hazard = classify_hazard(0.05, 5.0, 0.5, false);
/// assert_eq!(hazard, HazardClassification::Low);
/// ```
#[inline]
pub fn classify_hazard(
    diameter_avg_km: f64,
    velocity_km_s: f64,
    miss_distance_au: f64,
    is_pha: bool,
) -> HazardClassification {
    let is_close_approach: bool = miss_distance_au < CLOSE_APPROACH_DISTANCE_AU;

    if is_pha && is_close_approach {
        warn!(
            diameter_avg_km,
            velocity_km_s,
            miss_distance_au,
            "CRITICAL hazard classification: PHA with very close approach"
        );
        return HazardClassification::Critical;
    }

    let impact_energy_megatons: f64 =
        compute_impact_energy_megatons(diameter_avg_km, velocity_km_s);

    if is_close_approach && impact_energy_megatons >= HIGH_ENERGY_THRESHOLD_MEGATONS {
        return HazardClassification::High;
    }

    if (is_close_approach && impact_energy_megatons >= MEDIUM_ENERGY_THRESHOLD_MEGATONS)
        || impact_energy_megatons >= ANY_DISTANCE_ENERGY_THRESHOLD_MEGATONS
    {
        return HazardClassification::Medium;
    }

    HazardClassification::Low
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compute_impact_energy_matches_hand_calculation() {
        // 100 m, speed 0: mass 1.3614e9 kg at 11.186 km/s -> about 20.36 Mt.
        let energy_megatons = compute_impact_energy_megatons(0.1, 0.0);
        assert!(
            (energy_megatons - 20.36).abs() < 0.1,
            "got {energy_megatons}"
        );
    }

    #[test]
    fn test_classify_critical() {
        let result = classify_hazard(0.3, 15.0, 0.04, true);
        assert_eq!(result, HazardClassification::Critical);
    }

    #[test]
    fn test_classify_high_close_and_energetic() {
        // 150 m at 15 km/s is about 187 Mt.
        let result = classify_hazard(0.15, 15.0, 0.04, false);
        assert_eq!(result, HazardClassification::High);
    }

    #[test]
    fn test_classify_medium_close_and_moderate_energy() {
        // 50 m at 15 km/s is about 6.9 Mt.
        let result = classify_hazard(0.05, 15.0, 0.04, false);
        assert_eq!(result, HazardClassification::Medium);
    }

    #[test]
    fn test_classify_medium_far_but_very_energetic() {
        // 150 m at 15 km/s is about 187 Mt, above the any-distance cut-off.
        let result = classify_hazard(0.15, 15.0, 0.5, false);
        assert_eq!(result, HazardClassification::Medium);
    }

    #[test]
    fn test_classify_low_close_but_weak() {
        // 20 m at 15 km/s is about 0.44 Mt.
        let result = classify_hazard(0.02, 15.0, 0.04, false);
        assert_eq!(result, HazardClassification::Low);
    }

    #[test]
    fn test_classify_low_far_and_moderate_energy() {
        // About 3 Mt, but far away.
        let result = classify_hazard(0.05, 5.0, 0.5, false);
        assert_eq!(result, HazardClassification::Low);
    }

    #[test]
    fn test_speed_alone_no_longer_raises_class() {
        // A 10 m object at 30 km/s used to be High or Medium by speed alone.
        let result = classify_hazard(0.01, 30.0, 0.04, false);
        assert_eq!(result, HazardClassification::Low);
    }

    #[test]
    fn test_pha_at_exact_limit_is_not_critical() {
        // The limit is strict: 0.05 AU is not "inside" it.
        let result = classify_hazard(0.3, 15.0, CLOSE_APPROACH_DISTANCE_AU, true);
        assert_ne!(result, HazardClassification::Critical);
    }

    #[test]
    fn test_pha_not_close_enough_for_critical() {
        // A PHA beyond the limit is not Critical, but its energy keeps it Medium.
        let result = classify_hazard(0.3, 15.0, 0.1, true);
        assert_eq!(result, HazardClassification::Medium);
    }

    #[test]
    fn test_deterministic_asteroid_uuid() {
        let id1 = Asteroid::generate_id("2496818");
        let id2 = Asteroid::generate_id("2496818");
        let id3 = Asteroid::generate_id("3826807");

        assert_eq!(id1, id2, "Same neo_reference_id should produce same UUID");
        assert_ne!(
            id1, id3,
            "Different neo_reference_id should produce different UUID"
        );
    }

    #[test]
    fn test_deterministic_approach_uuid() {
        let id1 = Approach::generate_id("2496818", 1764916440000);
        let id2 = Approach::generate_id("2496818", 1764916440000);
        let id3 = Approach::generate_id("2496818", 1764946560000);

        assert_eq!(id1, id2, "Same inputs should produce same UUID");
        assert_ne!(id1, id3, "Different epoch should produce different UUID");
    }

    #[test]
    fn test_transform_neo_feed() {
        use crate::nasa::asteroid_neows::responses::{
            CloseApproachData, DiameterRange, EstimatedDiameter, Links, MissDistance,
            NearEarthObject, NeoFeed, NeoLinks, RelativeVelocity,
        };
        use std::collections::HashMap;

        let today = Utc::now().date_naive();
        let neo = NearEarthObject {
            links: NeoLinks {
                self_link: "url".to_string(),
            },
            id: "123".to_string(),
            neo_reference_id: "REF123".to_string(),
            name: "Asteroid Zero".to_string(),
            nasa_jpl_url: "jpl".to_string(),
            absolute_magnitude_h: 20.0,
            estimated_diameter: EstimatedDiameter {
                kilometers: DiameterRange {
                    estimated_diameter_min: 1.0,
                    estimated_diameter_max: 2.0,
                },
                meters: DiameterRange {
                    estimated_diameter_min: 1000.0,
                    estimated_diameter_max: 2000.0,
                },
                miles: DiameterRange {
                    estimated_diameter_min: 0.6,
                    estimated_diameter_max: 1.2,
                },
                feet: DiameterRange {
                    estimated_diameter_min: 3000.0,
                    estimated_diameter_max: 6000.0,
                },
            },
            is_potentially_hazardous_asteroid: true,
            close_approach_data: vec![CloseApproachData {
                close_approach_date: today,
                close_approach_date_full: "today".to_string(),
                epoch_date_close_approach: 123456789,
                relative_velocity: RelativeVelocity {
                    kilometers_per_second: 15.0,
                    kilometers_per_hour: 54000.0,
                    miles_per_hour: 33000.0,
                },
                miss_distance: MissDistance {
                    astronomical: 0.04,
                    lunar: 15.0,
                    kilometers: 6_000_000.0,
                    miles: 3_700_000.0,
                },
                orbiting_body: "Earth".to_string(),
            }],
            is_sentry_object: false,
            sentry_data: None,
        };

        let mut object_map = HashMap::new();
        object_map.insert(today.to_string(), vec![neo]);

        let feed = NeoFeed {
            links: Links {
                next: None,
                previous: None,
                self_link: "".to_string(),
            },
            element_count: 1,
            near_earth_objects: object_map,
        };

        let result = transform_neo_feed(&feed);
        assert_eq!(result.len(), 1);

        let (asteroid, approaches) = &result[0];
        assert_eq!(asteroid.neo_reference_id, "REF123");
        assert_eq!(asteroid.name, "Asteroid Zero");
        assert_eq!(asteroid.absolute_magnitude, 20.0);

        assert_eq!(approaches.len(), 1);
        let approach = &approaches[0];
        assert_eq!(approach.epoch_date_close_approach, 123456789);
        assert_eq!(
            approach.hazard_classification,
            HazardClassification::Critical
        );
    }
}
