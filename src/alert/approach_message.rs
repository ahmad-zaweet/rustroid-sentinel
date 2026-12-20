//! # Approach alert message
//!
//! Builds the Discord "Components V2" payload for one close-approach alert.
//! This module is pure: it turns an [`AsteroidApproachAlert`] into JSON and
//! never touches the network, so every layout rule is unit-testable.
//!
//! ## Layout
//!
//! One container, left-aligned, in this order:
//!
//! 1. A headline with a live relative time (`<t:…:R>`), for example
//!    "2024 AB12 passes Earth in 10 days".
//! 2. One summary paragraph: distance, size and speed, then the exact time
//!    of closest approach as small subtext.
//! 3. For an object on the Sentry list, or any object with Sentry data, one
//!    risk paragraph that names the scope of the impact probability. A value
//!    that is missing shows as `-`.
//! 4. A bulleted list of orbit and Sentry details. It always has the same
//!    lines, and a value that is missing shows as `-`.
//! 5. Link buttons.
//!
//! An object that NeoWs says is not on the Sentry list gets no risk
//! paragraph. The summary already says so, because "not on the list" is
//! information and a line of dashes would only repeat it.

use serde_json::Value;
use twilight_model::channel::message::component::Component;

use crate::alert::components::{
    build_button_row_component, build_catalog_detail_url, build_link_button_component,
    build_message_body, build_separator_component, build_text_display_component,
    is_usable_button_url, pick_accent_colour_for_hazard_class,
};
use crate::alert::discord::{AsteroidApproachAlert, format_commas};

const MILLISECONDS_PER_SECOND: i64 = 1000;
const MILLISECONDS_PER_DAY: i64 = 86_400_000;
const DAYS_PER_YEAR: f64 = 365.25;
const KM_PER_MILLION_KM: f64 = 1_000_000.0;
const METRES_PER_KM: f64 = 1000.0;
/// Below this many metres a size is shown with one decimal.
const METRES_ONE_DECIMAL_LIMIT: f64 = 10.0;
/// From this many metres a size is rounded to the nearest ten.
const METRES_NEAREST_TEN_START: f64 = 100.0;
const METRES_ROUNDING_STEP: f64 = 10.0;

/// Shown in place of a value that does not exist yet.
const MISSING_VALUE_TEXT: &str = "-";

const SENTRY_RISK_TABLE_URL: &str = "https://cneos.jpl.nasa.gov/sentry/";

/// One band of the official Torino scale, with NASA's wording.
struct TorinoBand {
    lowest_value: i16,
    highest_value: i16,
    meaning: &'static str,
}

/// The Torino scale as NASA publishes it.
const TORINO_BANDS: [TorinoBand; 5] = [
    TorinoBand {
        lowest_value: 0,
        highest_value: 0,
        meaning: "no hazard",
    },
    TorinoBand {
        lowest_value: 1,
        highest_value: 1,
        meaning: "normal",
    },
    TorinoBand {
        lowest_value: 2,
        highest_value: 4,
        meaning: "merits attention from astronomers",
    },
    TorinoBand {
        lowest_value: 5,
        highest_value: 7,
        meaning: "threatening",
    },
    TorinoBand {
        lowest_value: 8,
        highest_value: 10,
        meaning: "certain collision",
    },
];

/// Builds the complete webhook body for one approach alert.
pub fn build_approach_message(alert: &AsteroidApproachAlert<'_>, sentinel_base_url: &str) -> Value {
    let approach_unix = alert.approach_epoch_ms.div_euclid(MILLISECONDS_PER_SECOND);
    let risk_text = build_risk_text(alert);
    let detail_list_text = build_detail_list_text(alert);

    let mut container_components = vec![
        build_text_display_component(&build_headline_text(alert.asteroid_name, approach_unix)),
        build_text_display_component(&build_summary_text(alert, approach_unix)),
    ];
    container_components.push(build_separator_component(true));
    container_components.extend(
        risk_text
            .iter()
            .chain(std::iter::once(&detail_list_text))
            .map(|text| build_text_display_component(text)),
    );
    container_components.push(build_separator_component(false));
    container_components.push(build_alert_button_row_component(alert, sentinel_base_url));

    build_message_body(
        pick_accent_colour(alert),
        container_components,
        sentinel_base_url,
    )
}

/// Picks the accent bar colour from the hazard class alone. The hazard class
/// comes from our own rules (size, speed, distance, PHA flag) and is not
/// related to the Torino scale, which Sentry assigns from impact risk.
fn pick_accent_colour(alert: &AsteroidApproachAlert<'_>) -> u32 {
    pick_accent_colour_for_hazard_class(alert.hazard)
}

fn find_torino_band(torino_scale: i16) -> Option<&'static TorinoBand> {
    TORINO_BANDS
        .iter()
        .find(|band| (band.lowest_value..=band.highest_value).contains(&torino_scale))
}

fn build_headline_text(asteroid_name: &str, approach_unix: i64) -> String {
    format!("## {asteroid_name} passes Earth <t:{approach_unix}:R>")
}

/// Distance, size and speed in one paragraph, then the exact time as subtext.
fn build_summary_text(alert: &AsteroidApproachAlert<'_>, approach_unix: i64) -> String {
    let timestamp_style = pick_timestamp_style(alert.approach_epoch_ms);
    let mut subtext = format!("Closest approach <t:{approach_unix}:{timestamp_style}>.");
    if !alert.is_sentry_object {
        subtext.push_str(" Not on NASA's Sentry impact-risk list.");
    }
    format!(
        "It comes within {}.\n{} wide, moving at {} km/h.\n-# {subtext}",
        format_distance_phrase(alert.miss_distance_km, alert.miss_distance_lunar),
        format_size_phrase(alert.diameter_min_km, alert.diameter_max_km),
        format_commas(alert.velocity_km_h),
    )
}

/// NeoWs gives the approach time to the minute, but a stored value that falls
/// exactly on midnight UTC means only the date is known, so show the date
/// alone instead of a made-up time.
fn pick_timestamp_style(approach_epoch_ms: i64) -> char {
    if approach_epoch_ms.rem_euclid(MILLISECONDS_PER_DAY) == 0 {
        'D'
    } else {
        'F'
    }
}

/// A distance as `3.77 million km` from one million km up, else `N km`.
pub(crate) fn format_kilometres_text(kilometres: f64) -> String {
    if kilometres >= KM_PER_MILLION_KM {
        format!("{:.2} million km", kilometres / KM_PER_MILLION_KM)
    } else {
        format!("{} km", format_commas(kilometres))
    }
}

/// Distance in kilometers and as a multiple of the Moon's distance,
/// e.g. `3.77 million km, 9.8 times farther than the Moon`.
pub(crate) fn format_distance_phrase(miss_distance_km: f64, miss_distance_lunar: f64) -> String {
    let kilometers = format_kilometres_text(miss_distance_km);
    if miss_distance_lunar < 1.0 {
        format!("{kilometers}, closer than the Moon ({miss_distance_lunar:.1} times its distance)")
    } else {
        format!("{kilometers}, {miss_distance_lunar:.1} times farther than the Moon")
    }
}

/// Size as a range, because NeoWs diameters are estimates from brightness and
/// a single figure would claim precision the data does not have.
pub(crate) fn format_size_phrase(diameter_min_km: f64, diameter_max_km: f64) -> String {
    if diameter_max_km < 1.0 {
        let lowest = format_metres(diameter_min_km * METRES_PER_KM);
        let highest = format_metres(diameter_max_km * METRES_PER_KM);
        if lowest == highest {
            format!("About {highest} m")
        } else {
            format!("Between {lowest} and {highest} m")
        }
    } else {
        let lowest = format!("{diameter_min_km:.1}");
        let highest = format!("{diameter_max_km:.1}");
        if lowest == highest {
            format!("About {highest} km")
        } else {
            format!("Between {lowest} and {highest} km")
        }
    }
}

/// Rounds a size in metres to the precision an estimate deserves:
/// one decimal under 10 m, whole metres under 100 m, tens above that.
fn format_metres(metres: f64) -> String {
    if metres < METRES_ONE_DECIMAL_LIMIT {
        format!("{metres:.1}")
    } else if metres < METRES_NEAREST_TEN_START {
        format!("{metres:.0}")
    } else {
        format!(
            "{:.0}",
            (metres / METRES_ROUNDING_STEP).round() * METRES_ROUNDING_STEP
        )
    }
}

/// The Sentry paragraph: the Torino band in NASA's words, then the impact
/// probability with its scope on a new line. Sentry's figure covers every future impact it
/// has found, not the approach this alert is about, so the scope is always
/// stated. A value that is missing shows as [`MISSING_VALUE_TEXT`]. The
/// paragraph is `None` for an object that is not on the Sentry list and has no
/// Sentry data.
fn build_risk_text(alert: &AsteroidApproachAlert<'_>) -> Option<String> {
    let has_sentry_data = alert.torino_scale.is_some() || alert.impact_probability.is_some();
    if !alert.is_sentry_object && !has_sentry_data {
        return None;
    }

    let torino_sentence = match alert.torino_scale {
        Some(torino_scale) => match find_torino_band(torino_scale) {
            Some(band) => format!("**Torino {torino_scale}, {}.**", band.meaning),
            None => format!("**Torino {torino_scale}.**"),
        },
        None => format!("**Torino {MISSING_VALUE_TEXT}.**"),
    };
    let odds_text = alert
        .impact_probability
        .and_then(format_impact_odds)
        .unwrap_or_else(|| MISSING_VALUE_TEXT.to_string());
    Some(format!(
        "{torino_sentence}\nAcross all future dates Sentry has checked, it puts the chance of an impact at 1 in {odds_text}."
    ))
}

/// Turns a probability into the "N" of "1 in N". Returns `None` for a value
/// that is not a positive finite number.
fn format_impact_odds(probability: f64) -> Option<String> {
    if !probability.is_finite() || probability <= 0.0 {
        return None;
    }
    Some(format_commas((1.0 / probability).round()))
}

/// What an orbit class means in plain words, for the classes of
/// near-Earth asteroids. Other classes return `None` and show their name only.
fn describe_orbit_class(orbit_class: &str) -> Option<&'static str> {
    match orbit_class {
        "Aten" => Some("stays mostly inside Earth's orbit"),
        "Apollo" => Some("crosses Earth's orbit from the outside"),
        "Amor" => Some("approaches Earth's orbit without crossing it"),
        "Atira" => Some("stays entirely inside Earth's orbit"),
        _ => None,
    }
}

/// The bulleted list of orbit and Sentry details. It always has the same
/// lines, and a value that is missing shows as [`MISSING_VALUE_TEXT`].
fn build_detail_list_text(alert: &AsteroidApproachAlert<'_>) -> String {
    let orbit = &alert.orbit;
    let spectral_text = orbit
        .spectral_class
        .map_or_else(|| MISSING_VALUE_TEXT.to_string(), str::to_string);
    let albedo_text = orbit.albedo.map_or_else(
        || MISSING_VALUE_TEXT.to_string(),
        |value| format!("{value:.2}"),
    );
    let eccentricity_text = orbit.eccentricity.map_or_else(
        || MISSING_VALUE_TEXT.to_string(),
        |value| format!("{value:.3}"),
    );
    let inclination_text = orbit.inclination_deg.map_or_else(
        || MISSING_VALUE_TEXT.to_string(),
        |value| format!("{value:.2}°"),
    );
    let palermo_text = alert.palermo_scale.map_or_else(
        || MISSING_VALUE_TEXT.to_string(),
        |value| format!("{value:.2}"),
    );
    let sentry_checked_text = alert.sentry_checked_at.map_or_else(
        || MISSING_VALUE_TEXT.to_string(),
        |checked_at| format!("checked <t:{}:R>", checked_at.timestamp()),
    );

    [
        format!("- **Orbit** {}", build_orbit_line_value(alert)),
        format!("- **Spectral type** {spectral_text}"),
        format!("- **Albedo** {albedo_text}"),
        format!("- **Eccentricity** {eccentricity_text}"),
        format!("- **Inclination** {inclination_text}"),
        format!("- **Palermo scale** {palermo_text}"),
        format!("- **Sentry data** {sentry_checked_text}"),
    ]
    .join("\n")
}

/// The value of the "Orbit" line: class with its meaning, then the period. A
/// part that is missing shows as [`MISSING_VALUE_TEXT`], and the line is one
/// dash when both parts are missing.
fn build_orbit_line_value(alert: &AsteroidApproachAlert<'_>) -> String {
    let orbit = &alert.orbit;
    if orbit.orbit_class.is_none() && orbit.orbital_period_days.is_none() {
        return MISSING_VALUE_TEXT.to_string();
    }

    let class_text = orbit.orbit_class.map_or_else(
        || MISSING_VALUE_TEXT.to_string(),
        |orbit_class| match describe_orbit_class(orbit_class) {
            Some(meaning) => format!("{orbit_class}, {meaning}"),
            None => orbit_class.to_string(),
        },
    );
    let period_text = orbit.orbital_period_days.map_or_else(
        || MISSING_VALUE_TEXT.to_string(),
        |days| format!("{:.2} years", days / DAYS_PER_YEAR),
    );
    format!("{class_text}, {period_text}")
}

/// The link buttons. A button is left out when its URL is not a usable
/// `http(s)` URL, because Discord rejects the whole message for a bad one.
fn build_alert_button_row_component(
    alert: &AsteroidApproachAlert<'_>,
    sentinel_base_url: &str,
) -> Component {
    let sentinel_url = build_catalog_detail_url(sentinel_base_url, alert.neo_reference_id);
    let mut buttons = vec![build_link_button_component(
        "Open in Sentinel",
        &sentinel_url,
    )];
    if is_usable_button_url(alert.asteroid_url) {
        buttons.push(build_link_button_component(
            "View in JPL database",
            alert.asteroid_url,
        ));
    }
    if alert.is_sentry_object {
        buttons.push(build_link_button_component(
            "Open Sentry risk table",
            SENTRY_RISK_TABLE_URL,
        ));
    }
    build_button_row_component(buttons)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alert::components::BUTTON_URL_MAX_LENGTH;
    const TEST_SENTINEL_BASE_URL: &str = "https://sentinel.example.test";

    /// Discord's numeric id for a text display, written out so the test checks
    /// the wire format and not only the library's own constant.
    const COMPONENT_TYPE_TEXT_DISPLAY: u64 = 10;
    use crate::alert::discord::AlertOrbitDetails;
    use chrono::{TimeZone, Utc};

    const TEST_APPROACH_EPOCH_MS: i64 = 1_798_641_991_000;
    const TEST_JPL_URL: &str = "https://ssd.jpl.nasa.gov/tools/sbdb_lookup.html#/?sstr=2024AB12";

    fn build_test_alert() -> AsteroidApproachAlert<'static> {
        AsteroidApproachAlert {
            asteroid_name: "2024 AB12",
            neo_reference_id: "3542519",
            asteroid_url: TEST_JPL_URL,
            hazard: "Critical",
            approach_epoch_ms: TEST_APPROACH_EPOCH_MS,
            miss_distance_km: 3_770_000.0,
            miss_distance_lunar: 9.8,
            velocity_km_h: 28_400.0,
            diameter_min_km: 0.147,
            diameter_max_km: 0.337,
            is_sentry_object: true,
            torino_scale: Some(1),
            palermo_scale: Some(-3.32),
            impact_probability: Some(1.6e-5),
            sentry_checked_at: Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 0).single(),
            orbit: AlertOrbitDetails {
                orbit_class: Some("Aten"),
                spectral_class: Some("Sq"),
                albedo: Some(0.30),
                eccentricity: Some(0.191),
                inclination_deg: Some(3.34),
                orbital_period_days: Some(325.0),
            },
        }
    }

    fn build_sparse_test_alert() -> AsteroidApproachAlert<'static> {
        AsteroidApproachAlert {
            is_sentry_object: false,
            torino_scale: None,
            palermo_scale: None,
            impact_probability: None,
            sentry_checked_at: None,
            orbit: AlertOrbitDetails::default(),
            hazard: "High",
            ..build_test_alert()
        }
    }

    /// The components inside the single container.
    fn list_container_components(message: &Value) -> Vec<Value> {
        message["components"][0]["components"]
            .as_array()
            .expect("container has components")
            .clone()
    }

    /// Every text block in the container, in order.
    fn list_text_contents(message: &Value) -> Vec<String> {
        list_container_components(message)
            .iter()
            .filter(|component| component["type"] == COMPONENT_TYPE_TEXT_DISPLAY)
            .map(|component| component["content"].as_str().unwrap().to_string())
            .collect()
    }

    fn list_button_labels(message: &Value) -> Vec<String> {
        let components = list_container_components(message);
        let button_row = components.last().expect("container ends with the buttons");
        button_row["components"]
            .as_array()
            .unwrap()
            .iter()
            .map(|button| button["label"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn test_message_sets_the_components_v2_flag_and_has_no_content_or_embeds() {
        let message = build_approach_message(&build_test_alert(), TEST_SENTINEL_BASE_URL);

        assert_eq!(message["flags"], 32768);
        assert!(message.get("content").is_none());
        assert!(message.get("embeds").is_none());
    }

    #[test]
    fn test_full_alert_lists_blocks_in_layout_order() {
        let message = build_approach_message(&build_test_alert(), TEST_SENTINEL_BASE_URL);
        let texts = list_text_contents(&message);

        assert_eq!(texts.len(), 4);
        assert_eq!(texts[0], "## 2024 AB12 passes Earth <t:1798641991:R>");
        assert!(
            texts[1]
                .starts_with("It comes within 3.77 million km, 9.8 times farther than the Moon.")
        );
        assert!(texts[1].contains("\nBetween 150 and 340 m wide, moving at 28,400 km/h."));
        assert!(texts[1].ends_with("-# Closest approach <t:1798641991:F>."));
        assert_eq!(
            texts[2],
            "**Torino 1, normal.**\nAcross all future dates Sentry has checked, it puts the chance of an impact at 1 in 62,500."
        );
        assert_eq!(
            texts[3],
            "- **Orbit** Aten, stays mostly inside Earth's orbit, 0.89 years\n\
             - **Spectral type** Sq\n\
             - **Albedo** 0.30\n\
             - **Eccentricity** 0.191\n\
             - **Inclination** 3.34°\n\
             - **Palermo scale** -3.32\n\
             - **Sentry data** checked <t:1797595200:R>"
        );
    }

    #[test]
    fn test_full_alert_has_three_buttons() {
        let message = build_approach_message(&build_test_alert(), TEST_SENTINEL_BASE_URL);

        assert_eq!(
            list_button_labels(&message),
            [
                "Open in Sentinel",
                "View in JPL database",
                "Open Sentry risk table"
            ]
        );
    }

    #[test]
    fn test_sparse_alert_shows_dashes_in_the_list_and_has_no_risk_text() {
        let message = build_approach_message(&build_sparse_test_alert(), TEST_SENTINEL_BASE_URL);
        let texts = list_text_contents(&message);

        assert_eq!(texts.len(), 3);
        assert!(texts[1].contains("Not on NASA's Sentry impact-risk list."));
        assert_eq!(
            texts[2],
            "- **Orbit** -\n\
             - **Spectral type** -\n\
             - **Albedo** -\n\
             - **Eccentricity** -\n\
             - **Inclination** -\n\
             - **Palermo scale** -\n\
             - **Sentry data** -"
        );
        assert_eq!(
            list_button_labels(&message),
            ["Open in Sentinel", "View in JPL database"]
        );
    }

    #[test]
    fn test_sentry_object_without_scales_shows_dashes_and_does_not_claim_absence_from_the_list() {
        let alert = AsteroidApproachAlert {
            torino_scale: None,
            palermo_scale: None,
            impact_probability: None,
            sentry_checked_at: None,
            orbit: AlertOrbitDetails::default(),
            ..build_test_alert()
        };

        let texts = list_text_contents(&build_approach_message(&alert, TEST_SENTINEL_BASE_URL));

        assert_eq!(texts.len(), 4);
        assert!(!texts[1].contains("Not on NASA's Sentry"));
        assert_eq!(
            texts[2],
            "**Torino -.**\nAcross all future dates Sentry has checked, it puts the chance of an impact at 1 in -."
        );
        assert!(texts[3].starts_with("- **Orbit** -\n"));
    }

    #[test]
    fn test_accent_colour_follows_the_hazard_class_and_ignores_the_torino_scale() {
        let colour_for = |torino_scale: Option<i16>, hazard: &'static str| {
            let alert = AsteroidApproachAlert {
                torino_scale,
                hazard,
                ..build_test_alert()
            };
            build_approach_message(&alert, TEST_SENTINEL_BASE_URL)["components"][0]["accent_color"]
                .as_u64()
                .unwrap()
        };

        assert_eq!(colour_for(None, "Critical"), 0xEF4444);
        assert_eq!(colour_for(None, "High"), 0xF97316);
        assert_eq!(colour_for(None, "Medium"), 0xEAB308);
        assert_eq!(colour_for(None, "Low"), 0x22C55E);
        for torino_scale in [Some(0), Some(1), Some(5), Some(9)] {
            assert_eq!(
                colour_for(torino_scale, "Critical"),
                0xEF4444,
                "Torino {torino_scale:?} must not change the colour"
            );
        }
    }

    #[test]
    fn test_torino_value_outside_the_scale_is_shown_without_a_meaning() {
        let alert = AsteroidApproachAlert {
            torino_scale: Some(11),
            ..build_test_alert()
        };

        let texts = list_text_contents(&build_approach_message(&alert, TEST_SENTINEL_BASE_URL));

        assert!(texts[2].starts_with("**Torino 11.**\n"));
    }

    #[test]
    fn test_impact_probability_without_a_torino_value_still_states_its_scope() {
        let alert = AsteroidApproachAlert {
            torino_scale: None,
            ..build_test_alert()
        };

        let texts = list_text_contents(&build_approach_message(&alert, TEST_SENTINEL_BASE_URL));

        assert!(texts[2].starts_with("**Torino -.**\nAcross all future dates Sentry has checked"));
    }

    #[test]
    fn test_pass_inside_the_moons_distance_says_so() {
        assert_eq!(
            format_distance_phrase(820_000.0, 0.4),
            "820,000 km, closer than the Moon (0.4 times its distance)"
        );
        assert_eq!(
            format_distance_phrase(3_770_000.0, 9.8),
            "3.77 million km, 9.8 times farther than the Moon"
        );
    }

    #[test]
    fn test_size_is_a_rounded_range() {
        assert_eq!(format_size_phrase(0.147, 0.337), "Between 150 and 340 m");
        assert_eq!(format_size_phrase(0.0083, 0.0091), "Between 8.3 and 9.1 m");
        assert_eq!(format_size_phrase(0.052, 0.058), "Between 52 and 58 m");
        assert_eq!(format_size_phrase(0.1301, 0.1349), "About 130 m");
        assert_eq!(format_size_phrase(0.9, 2.1), "Between 0.9 and 2.1 km");
        assert_eq!(format_size_phrase(1.04, 1.01), "About 1.0 km");
    }

    #[test]
    fn test_a_date_only_approach_time_shows_the_date_without_a_time() {
        let midnight_epoch_ms = 1_798_588_800_000;
        let alert = AsteroidApproachAlert {
            approach_epoch_ms: midnight_epoch_ms,
            ..build_test_alert()
        };

        let texts = list_text_contents(&build_approach_message(&alert, TEST_SENTINEL_BASE_URL));

        assert!(texts[1].contains("<t:1798588800:D>"));
    }

    #[test]
    fn test_impact_odds_reject_values_that_are_not_positive_and_finite() {
        assert_eq!(format_impact_odds(1.6e-5).as_deref(), Some("62,500"));
        assert_eq!(format_impact_odds(0.0), None);
        assert_eq!(format_impact_odds(-1.0), None);
        assert_eq!(format_impact_odds(f64::NAN), None);
        assert_eq!(format_impact_odds(f64::INFINITY), None);
    }

    #[test]
    fn test_unknown_orbit_class_is_shown_by_name_only() {
        let alert = AsteroidApproachAlert {
            orbit: AlertOrbitDetails {
                orbit_class: Some("Apohele"),
                orbital_period_days: None,
                ..AlertOrbitDetails::default()
            },
            ..build_sparse_test_alert()
        };

        let texts = list_text_contents(&build_approach_message(&alert, TEST_SENTINEL_BASE_URL));

        assert!(texts[2].starts_with("- **Orbit** Apohele, -\n"));
    }

    #[test]
    fn test_buttons_with_unusable_urls_are_left_out() {
        for bad_url in ["not a url", "javascript:alert(1)", ""] {
            let alert = AsteroidApproachAlert {
                asteroid_url: bad_url,
                ..build_sparse_test_alert()
            };
            assert_eq!(
                list_button_labels(&build_approach_message(&alert, TEST_SENTINEL_BASE_URL)),
                ["Open in Sentinel"]
            );
        }

        let too_long_url = format!("https://example.com/{}", "a".repeat(BUTTON_URL_MAX_LENGTH));
        let alert = AsteroidApproachAlert {
            asteroid_url: &too_long_url,
            ..build_sparse_test_alert()
        };
        assert_eq!(
            list_button_labels(&build_approach_message(&alert, TEST_SENTINEL_BASE_URL)),
            ["Open in Sentinel"]
        );
    }

    #[test]
    fn test_sentinel_button_escapes_the_reference_id() {
        let alert = AsteroidApproachAlert {
            neo_reference_id: "a b/c",
            ..build_sparse_test_alert()
        };

        let message = build_approach_message(&alert, TEST_SENTINEL_BASE_URL);
        let components = list_container_components(&message);
        let first_button_url = components.last().unwrap()["components"][0]["url"]
            .as_str()
            .unwrap()
            .to_string();

        assert_eq!(
            first_button_url,
            format!("{TEST_SENTINEL_BASE_URL}/dashboard/catalog/a%20b%2Fc")
        );
    }
}
