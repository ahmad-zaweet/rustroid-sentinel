//! # Weekly report message
//!
//! Builds the Discord "Components V2" payload for the weekly report. This
//! module is pure: it turns a [`WeeklyReportSummary`] into JSON and never
//! touches the network.
//!
//! ## Layout
//!
//! One container, left-aligned, in this order:
//!
//! 1. A headline with the count and the date range, for example
//!    "47 close approaches, Dec 14 to 20".
//! 2. One paragraph: how many approaches are rated Critical or High, with
//!    their names when there are few of them, then Medium and Low, then the
//!    comparison with the week before. When something is rated Critical or
//!    High, a line of subtext says the rating is Sentinel's own.
//! 3. A bulleted list of the closest, fastest and largest approach. An
//!    asteroid that wins several of these gets one bullet. A week with fewer
//!    than `MIN_APPROACHES_FOR_SUPERLATIVES` approaches lists each approach
//!    without a superlative, because "the closest of one" says nothing.
//! 4. One link button.
//!
//! An empty week says that Sentinel found nothing in NASA's data, which is
//! all it knows, and links to the dashboard.
//!
//! The accent colour is the colour of the most severe hazard class present,
//! so the bar matches the colour of the single alerts. A week with no
//! approaches gets a neutral grey.

use chrono::{Datelike, NaiveDate};
use serde_json::Value;
use twilight_model::channel::message::component::Component;

use crate::alert::approach_message::{format_kilometres_text, format_size_phrase};
use crate::alert::components::{
    build_button_row_component, build_catalog_detail_url, build_link_button_component,
    build_message_body, build_separator_component, build_text_display_component,
    pick_accent_colour_for_hazard_class,
};
use crate::alert::discord::format_commas;
use crate::database::report::{NotableApproach, WeeklyReportSummary};

/// Accent colour for a week with no approaches.
const NO_APPROACHES_COLOUR: u32 = 0x6B7280;
/// Average distance from Earth to the Moon, to express a miss distance as a
/// multiple of it.
const MOON_DISTANCE_KM: f64 = 384_400.0;
/// Up to this many Critical and High approaches are named in the paragraph.
/// With more, the count alone is given and the button leads to the rest.
const MAX_SEVERE_APPROACHES_NAMED: i64 = 3;
/// With fewer approaches than this, "closest", "fastest" and "largest" are
/// not meaningful, so each approach is listed without a superlative.
const MIN_APPROACHES_FOR_SUPERLATIVES: i64 = 3;
/// From this Moon multiple up, the multiple is rounded to a whole number.
const MOON_MULTIPLE_WHOLE_NUMBER_FROM: f64 = 10.0;
/// From this speed up, the speed is rounded to the nearest thousand km/h.
/// Below it, to the nearest hundred. A finer figure would claim precision
/// the data does not have.
const SPEED_ROUND_TO_THOUSANDS_FROM_KM_H: f64 = 10_000.0;
const SPEED_THOUSANDS_STEP_KM_H: f64 = 1000.0;
const SPEED_HUNDREDS_STEP_KM_H: f64 = 100.0;

/// What a bullet says an approach was the best at.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NotableRole {
    Closest,
    Fastest,
    Largest,
}

impl NotableRole {
    fn describe(self) -> &'static str {
        match self {
            Self::Closest => "the closest",
            Self::Fastest => "the fastest",
            Self::Largest => "the largest",
        }
    }
}

/// One approach with the roles it plays in the list.
struct NotableEntry<'summary> {
    approach: &'summary NotableApproach,
    roles: Vec<NotableRole>,
}

/// Builds the complete webhook body for the weekly report.
pub fn build_weekly_report_message(
    summary: &WeeklyReportSummary,
    sentinel_base_url: &str,
) -> Value {
    let date_range_text = format_date_range(summary.start_date, summary.end_date);

    let mut container_components = vec![build_text_display_component(&build_headline_text(
        summary.total_approaches,
        &date_range_text,
    ))];
    if summary.total_approaches == 0 {
        container_components.push(build_text_display_component(
            "-# Sentinel found no approaches in NASA's data for this week.",
        ));
    }
    if let Some(hazard_text) = build_hazard_text(summary, sentinel_base_url) {
        container_components.push(build_text_display_component(&hazard_text));
    }
    if let Some(notable_list_text) = build_notable_list_text(summary, sentinel_base_url) {
        container_components.push(build_separator_component(true));
        container_components.push(build_text_display_component(&notable_list_text));
    }
    container_components.push(build_separator_component(false));
    container_components.push(build_button_row_component(vec![build_report_button(
        summary,
        sentinel_base_url,
    )]));

    build_message_body(
        pick_accent_colour(summary),
        container_components,
        sentinel_base_url,
    )
}

/// The colour of the most severe hazard class that has any approach.
fn pick_accent_colour(summary: &WeeklyReportSummary) -> u32 {
    let most_severe_hazard_class = if summary.critical_count > 0 {
        "Critical"
    } else if summary.high_count > 0 {
        "High"
    } else if summary.medium_count > 0 {
        "Medium"
    } else if summary.low_count > 0 {
        "Low"
    } else {
        return NO_APPROACHES_COLOUR;
    };
    pick_accent_colour_for_hazard_class(most_severe_hazard_class)
}

/// A week with approaches opens them in the catalog. An empty week has
/// nothing to open there, so its button leads to the dashboard.
fn build_report_button(summary: &WeeklyReportSummary, sentinel_base_url: &str) -> Component {
    if summary.total_approaches == 0 {
        build_link_button_component("Open Sentinel", sentinel_base_url)
    } else {
        build_link_button_component(
            "Open these approaches in Sentinel",
            &build_catalog_url(sentinel_base_url, summary.start_date, summary.end_date),
        )
    }
}

fn build_headline_text(total_approaches: i64, date_range_text: &str) -> String {
    match total_approaches {
        0 => format!("## No close approaches, {date_range_text}"),
        1 => format!("## 1 close approach, {date_range_text}"),
        _ => format!(
            "## {} close approaches, {date_range_text}",
            format_commas(total_approaches as f64)
        ),
    }
}

/// `Dec 14 to 20` inside one month, `Nov 30 to Dec 6` across months, and
/// with the year on both ends when the range crosses a year.
fn format_date_range(start_date: NaiveDate, end_date: NaiveDate) -> String {
    if start_date.year() != end_date.year() {
        return format!(
            "{} to {}",
            start_date.format("%b %-d, %Y"),
            end_date.format("%b %-d, %Y")
        );
    }
    if start_date.month() != end_date.month() {
        return format!(
            "{} to {}",
            start_date.format("%b %-d"),
            end_date.format("%b %-d")
        );
    }
    if start_date.day() == end_date.day() {
        return start_date.format("%b %-d").to_string();
    }
    format!(
        "{} to {}",
        start_date.format("%b %-d"),
        end_date.format("%-d")
    )
}

/// The hazard paragraph. The Critical and High sentence comes first because
/// the accent colour is about it, then Medium and Low, then the comparison
/// with the week before. `None` for an empty week.
///
/// The subtext about where the rating comes from appears only when something
/// is rated Critical or High: a calm week does not need the caveat.
fn build_hazard_text(summary: &WeeklyReportSummary, sentinel_base_url: &str) -> Option<String> {
    let severe_count = summary.critical_count + summary.high_count;
    let lower_count = summary.medium_count + summary.low_count;
    if severe_count + lower_count == 0 {
        return None;
    }

    let mut sentences: Vec<String> = Vec::new();
    if severe_count == 0 {
        sentences.push("None are rated Critical or High.".to_string());
    } else {
        sentences.push(build_severe_sentence(summary, sentinel_base_url));
    }
    if lower_count > 0 {
        sentences.push(format!(
            "{}.",
            build_class_counts_text(&[
                (summary.medium_count, "Medium"),
                (summary.low_count, "Low")
            ])
        ));
    }
    sentences.extend(build_change_sentence(
        summary.total_approaches,
        summary.previous_period_total_approaches,
    ));

    let mut text = sentences.join(" ");
    if severe_count > 0 {
        text.push_str("\n-# Hazard class is Sentinel's own rating, not an official NASA scale.");
    }
    Some(text)
}

/// `3 are rated High: A, B and C.` The names are listed only when there are
/// few enough, and only when the query returned every one of them.
fn build_severe_sentence(summary: &WeeklyReportSummary, sentinel_base_url: &str) -> String {
    let severe_count = summary.critical_count + summary.high_count;
    let count_text = build_class_counts_text(&[
        (summary.critical_count, "Critical"),
        (summary.high_count, "High"),
    ]);
    let has_every_name = severe_count <= MAX_SEVERE_APPROACHES_NAMED
        && summary.severe_approaches.len() as i64 == severe_count;
    if !has_every_name {
        return format!("{count_text}.");
    }
    let name_texts: Vec<String> = summary
        .severe_approaches
        .iter()
        .map(|approach| build_linked_name_text(approach, sentinel_base_url))
        .collect();
    format!("{count_text}: {}.", join_phrases_with_and(&name_texts))
}

/// `1 is rated Critical and 2 High`, skipping classes with none.
fn build_class_counts_text(counts_by_class: &[(i64, &str)]) -> String {
    let phrases: Vec<String> = counts_by_class
        .iter()
        .filter(|(count, _)| *count > 0)
        .enumerate()
        .map(|(position, (count, hazard_class))| {
            let count_text = format_commas(*count as f64);
            if position == 0 {
                let verb = if *count == 1 { "is" } else { "are" };
                format!("{count_text} {verb} rated {hazard_class}")
            } else {
                format!("{count_text} {hazard_class}")
            }
        })
        .collect();
    join_phrases_with_and(&phrases)
}

/// How the week compares with the week before, with the earlier number so the
/// reader has a baseline. `None` when the week before has no approaches,
/// because that usually means no data was collected, and "up from nothing"
/// would be a claim the data does not support.
fn build_change_sentence(total_approaches: i64, previous_total_approaches: i64) -> Option<String> {
    if previous_total_approaches <= 0 {
        return None;
    }
    let previous_text = format_commas(previous_total_approaches as f64);
    let sentence = match total_approaches.cmp(&previous_total_approaches) {
        std::cmp::Ordering::Greater => format!("Up from {previous_text} the week before."),
        std::cmp::Ordering::Less => format!("Down from {previous_text} the week before."),
        std::cmp::Ordering::Equal => "Same as the week before.".to_string(),
    };
    Some(sentence)
}

/// `a`, `a and b`, `a, b and c`.
fn join_phrases_with_and(phrases: &[String]) -> String {
    match phrases {
        [] => String::new(),
        [only] => only.clone(),
        [leading @ .., last] => format!("{} and {last}", leading.join(", ")),
    }
}

/// The closest, fastest and largest approach as entries. One approach that
/// holds several roles is one entry.
fn collect_notable_entries(summary: &WeeklyReportSummary) -> Vec<NotableEntry<'_>> {
    let mut entries: Vec<NotableEntry<'_>> = Vec::new();
    for (approach_option, role) in [
        (summary.closest_approach.as_ref(), NotableRole::Closest),
        (summary.fastest_approach.as_ref(), NotableRole::Fastest),
        (summary.largest_asteroid.as_ref(), NotableRole::Largest),
    ] {
        let Some(approach) = approach_option else {
            continue;
        };
        let existing_entry = entries.iter_mut().find(|entry| {
            entry.approach.neo_reference_id == approach.neo_reference_id
                && entry.approach.close_approach_date == approach.close_approach_date
        });
        match existing_entry {
            Some(entry) => entry.roles.push(role),
            None => entries.push(NotableEntry {
                approach,
                roles: vec![role],
            }),
        }
    }
    entries
}

/// Bullets for the closest, fastest and largest approach, each led by the
/// asteroid name so the reader sees which object it was. `None` when the
/// summary has none of them.
fn build_notable_list_text(
    summary: &WeeklyReportSummary,
    sentinel_base_url: &str,
) -> Option<String> {
    let has_superlatives = summary.total_approaches >= MIN_APPROACHES_FOR_SUPERLATIVES;
    let line_texts: Vec<String> = collect_notable_entries(summary)
        .iter()
        .map(|entry| build_notable_line(entry, has_superlatives, sentinel_base_url))
        .collect();
    (!line_texts.is_empty()).then(|| line_texts.join("\n"))
}

/// One bullet. A single role reads `was the closest, 3.77 million km away on
/// Dec 17, 9.8 times the Moon's distance.` Several roles list their facts
/// after the date. Without superlatives the verb is "passed" and every fact
/// is listed.
fn build_notable_line(
    entry: &NotableEntry<'_>,
    has_superlatives: bool,
    sentinel_base_url: &str,
) -> String {
    let approach = entry.approach;
    let name_text = build_linked_name_text(approach, sentinel_base_url);
    let date_text = format_approach_date(approach);

    if has_superlatives && let [role] = entry.roles.as_slice() {
        let (main_text, extra_text) = build_fact_parts(approach, *role);
        let extra_suffix = extra_text
            .map(|extra| format!(", {extra}"))
            .unwrap_or_default();
        return format!(
            "- **{name_text}** was {}, {main_text} on {date_text}{extra_suffix}.",
            role.describe()
        );
    }

    let roles: &[NotableRole] = if has_superlatives {
        &entry.roles
    } else {
        &[
            NotableRole::Closest,
            NotableRole::Fastest,
            NotableRole::Largest,
        ]
    };
    let verb_text = if has_superlatives {
        let role_texts: Vec<String> = roles
            .iter()
            .map(|role| role.describe().to_string())
            .collect();
        format!("was {}", join_phrases_with_and(&role_texts))
    } else {
        "passed".to_string()
    };
    let fact_texts: Vec<String> = roles
        .iter()
        .map(|role| build_fact_text(approach, *role))
        .collect();
    format!(
        "- **{name_text}** {verb_text} on {date_text}, {}.",
        join_phrases_with_and(&fact_texts)
    )
}

/// The fact for a role as one phrase, with the extra part in parentheses:
/// `3.77 million km away (9.8 times the Moon's distance)`.
fn build_fact_text(approach: &NotableApproach, role: NotableRole) -> String {
    let (main_text, extra_text) = build_fact_parts(approach, role);
    match extra_text {
        Some(extra) => format!("{main_text} ({extra})"),
        None => main_text,
    }
}

/// The fact for a role as a main part and an optional extra part.
fn build_fact_parts(approach: &NotableApproach, role: NotableRole) -> (String, Option<String>) {
    match role {
        NotableRole::Closest => (
            format!("{} away", format_kilometres_text(approach.miss_distance_km)),
            Some(format_moon_multiple_text(approach.miss_distance_km)),
        ),
        NotableRole::Fastest => (
            format!(
                "at {} km/h",
                format_commas(round_speed_for_display(approach.velocity_km_per_h))
            ),
            None,
        ),
        NotableRole::Largest => (
            format!(
                "{} across",
                format_size_phrase(
                    approach.estimated_diameter_avg_km,
                    approach.estimated_diameter_avg_km
                )
                .replacen("About", "about", 1)
            ),
            None,
        ),
    }
}

/// `9.8 times the Moon's distance`, or `about 54 times the Moon's distance`
/// from ten times up, where a decimal would be noise.
fn format_moon_multiple_text(miss_distance_km: f64) -> String {
    let multiple = miss_distance_km / MOON_DISTANCE_KM;
    if multiple >= MOON_MULTIPLE_WHOLE_NUMBER_FROM {
        format!("about {multiple:.0} times the Moon's distance")
    } else {
        format!("{multiple:.1} times the Moon's distance")
    }
}

/// Rounds a speed to two or three significant figures.
fn round_speed_for_display(velocity_km_per_h: f64) -> f64 {
    let step_km_per_h = if velocity_km_per_h >= SPEED_ROUND_TO_THOUSANDS_FROM_KM_H {
        SPEED_THOUSANDS_STEP_KM_H
    } else {
        SPEED_HUNDREDS_STEP_KM_H
    };
    (velocity_km_per_h / step_km_per_h).round() * step_km_per_h
}

/// The asteroid name as a link to its catalog page. Square brackets in a name
/// would end the link text early, so they are escaped.
fn build_linked_name_text(approach: &NotableApproach, sentinel_base_url: &str) -> String {
    let link_text = approach
        .asteroid_name
        .replace('[', "\\[")
        .replace(']', "\\]");
    format!(
        "[{link_text}]({})",
        build_catalog_detail_url(sentinel_base_url, &approach.neo_reference_id)
    )
}

fn format_approach_date(approach: &NotableApproach) -> String {
    approach.close_approach_date.format("%b %-d").to_string()
}

fn build_catalog_url(
    sentinel_base_url: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
) -> String {
    format!("{sentinel_base_url}/dashboard/catalog?start_date={start_date}&end_date={end_date}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_SENTINEL_BASE_URL: &str = "https://sentinel.example.test";

    const TEST_YEAR: i32 = 2026;

    fn build_test_date(month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(TEST_YEAR, month, day).expect("valid test date")
    }

    fn build_test_notable(
        reference_id: &str,
        name: &str,
        day: u32,
        miss_distance_km: f64,
        velocity_km_per_h: f64,
        diameter_km: f64,
    ) -> NotableApproach {
        NotableApproach {
            neo_reference_id: reference_id.to_string(),
            asteroid_name: name.to_string(),
            close_approach_date: build_test_date(12, day),
            miss_distance_km,
            velocity_km_per_h,
            estimated_diameter_avg_km: diameter_km,
        }
    }

    fn build_test_summary() -> WeeklyReportSummary {
        WeeklyReportSummary {
            start_date: build_test_date(12, 14),
            end_date: build_test_date(12, 20),
            total_approaches: 47,
            previous_period_total_approaches: 36,
            critical_count: 0,
            high_count: 3,
            medium_count: 12,
            low_count: 32,
            severe_approaches: vec![
                build_test_notable("11", "2024 AB12", 17, 3_770_000.0, 28_400.0, 0.242),
                build_test_notable("12", "2021 CD4", 18, 9_000_000.0, 31_000.0, 0.6),
                build_test_notable("13", "2023 EF", 19, 15_000_000.0, 22_000.0, 0.7),
            ],
            closest_approach: Some(build_test_notable(
                "11",
                "2024 AB12",
                17,
                3_770_000.0,
                28_400.0,
                0.242,
            )),
            fastest_approach: Some(build_test_notable(
                "21",
                "2020 XY",
                15,
                12_400_000.0,
                98_250.0,
                0.061,
            )),
            largest_asteroid: Some(build_test_notable(
                "31",
                "2019 QZ",
                19,
                21_000_000.0,
                45_300.0,
                0.84,
            )),
        }
    }

    /// Makes the fastest and largest approach the same asteroid as the closest.
    fn make_closest_approach_win_every_role(summary: &mut WeeklyReportSummary) {
        let closest = summary
            .closest_approach
            .as_ref()
            .expect("test summary has a closest approach");
        let copy_of_closest = || {
            build_test_notable(
                &closest.neo_reference_id,
                &closest.asteroid_name,
                17,
                closest.miss_distance_km,
                closest.velocity_km_per_h,
                closest.estimated_diameter_avg_km,
            )
        };
        let fastest = copy_of_closest();
        let largest = copy_of_closest();
        summary.fastest_approach = Some(fastest);
        summary.largest_asteroid = Some(largest);
    }

    fn collect_text_contents(message: &Value) -> Vec<String> {
        message["components"][0]["components"]
            .as_array()
            .expect("container children")
            .iter()
            .filter_map(|component| component["content"].as_str().map(str::to_string))
            .collect()
    }

    fn link_to(reference_id: &str) -> String {
        format!("https://sentinel.example.test/dashboard/catalog/{reference_id}")
    }

    #[test]
    fn test_message_is_components_v2_without_content_or_embeds() {
        let message = build_weekly_report_message(&build_test_summary(), TEST_SENTINEL_BASE_URL);

        assert_eq!(message["flags"], 1 << 15);
        assert!(message.get("content").is_none());
        assert!(message.get("embeds").is_none());
    }

    #[test]
    fn test_headline_gives_count_and_date_range_in_one_month() {
        let texts = collect_text_contents(&build_weekly_report_message(
            &build_test_summary(),
            TEST_SENTINEL_BASE_URL,
        ));

        assert_eq!(texts[0], "## 47 close approaches, Dec 14 to 20");
    }

    #[test]
    fn test_date_range_across_month_and_year() {
        let across_month = format_date_range(build_test_date(11, 30), build_test_date(12, 6));
        let across_year = format_date_range(
            build_test_date(12, 28),
            NaiveDate::from_ymd_opt(TEST_YEAR + 1, 1, 3).expect("valid test date"),
        );
        let single_day = format_date_range(build_test_date(12, 6), build_test_date(12, 6));

        assert_eq!(across_month, "Nov 30 to Dec 6");
        assert_eq!(across_year, "Dec 28, 2026 to Jan 3, 2027");
        assert_eq!(single_day, "Dec 6");
    }

    #[test]
    fn test_headline_uses_singular_for_one_approach() {
        assert_eq!(
            build_headline_text(1, "Dec 14 to 20"),
            "## 1 close approach, Dec 14 to 20"
        );
    }

    #[test]
    fn test_hazard_paragraph_names_few_severe_approaches_then_lower_classes_then_change() {
        let hazard_text =
            build_hazard_text(&build_test_summary(), TEST_SENTINEL_BASE_URL).expect("hazard text");

        let expected_text = format!(
            "3 are rated High: [2024 AB12]({}), [2021 CD4]({}) and [2023 EF]({}). 12 are rated Medium and 32 Low. Up from 36 the week before.\n-# Hazard class is Sentinel's own rating, not an official NASA scale.",
            link_to("11"),
            link_to("12"),
            link_to("13")
        );
        assert_eq!(hazard_text, expected_text);
    }

    #[test]
    fn test_hazard_paragraph_gives_only_the_count_when_there_are_many_severe_approaches() {
        let mut summary = build_test_summary();
        summary.high_count = 5;
        summary
            .severe_approaches
            .push(build_test_notable("14", "A", 16, 1.0, 1.0, 1.0));

        let hazard_text = build_hazard_text(&summary, TEST_SENTINEL_BASE_URL).expect("hazard text");

        assert!(hazard_text.starts_with("5 are rated High. 12 are rated Medium and 32 Low."));
        assert!(!hazard_text.contains("2024 AB12"));
    }

    #[test]
    fn test_hazard_paragraph_without_severe_approaches_has_no_subtext() {
        let mut summary = build_test_summary();
        summary.high_count = 0;
        summary.severe_approaches.clear();

        let hazard_text = build_hazard_text(&summary, TEST_SENTINEL_BASE_URL).expect("hazard text");

        assert_eq!(
            hazard_text,
            "None are rated Critical or High. 12 are rated Medium and 32 Low. Up from 36 the week before."
        );
    }

    #[test]
    fn test_hazard_paragraph_combines_critical_and_high_counts() {
        let mut summary = build_test_summary();
        summary.critical_count = 1;
        summary.high_count = 2;

        let hazard_text = build_hazard_text(&summary, TEST_SENTINEL_BASE_URL).expect("hazard text");

        assert!(hazard_text.starts_with("1 is rated Critical and 2 High: "));
    }

    #[test]
    fn test_change_sentence_gives_the_earlier_number() {
        assert_eq!(
            build_change_sentence(47, 36).as_deref(),
            Some("Up from 36 the week before.")
        );
        assert_eq!(
            build_change_sentence(30, 36).as_deref(),
            Some("Down from 36 the week before.")
        );
        assert_eq!(
            build_change_sentence(36, 36).as_deref(),
            Some("Same as the week before.")
        );
    }

    #[test]
    fn test_change_sentence_is_left_out_without_a_previous_week() {
        assert_eq!(build_change_sentence(47, 0), None);
    }

    #[test]
    fn test_notable_list_uses_one_shape_for_closest_fastest_and_largest() {
        let notable_list_text =
            build_notable_list_text(&build_test_summary(), TEST_SENTINEL_BASE_URL)
                .expect("notable list");

        assert!(notable_list_text.contains(&format!(
            "- **[2024 AB12]({})** was the closest, 3.77 million km away on Dec 17, 9.8 times the Moon's distance.",
            link_to("11")
        )));
        assert!(notable_list_text.contains(&format!(
            "- **[2020 XY]({})** was the fastest, at 98,000 km/h on Dec 15.",
            link_to("21")
        )));
        assert!(notable_list_text.contains(&format!(
            "- **[2019 QZ]({})** was the largest, about 840 m across on Dec 19.",
            link_to("31")
        )));
    }

    #[test]
    fn test_moon_multiple_is_whole_from_ten_and_speed_is_rounded() {
        assert_eq!(
            format_moon_multiple_text(21_000_000.0),
            "about 55 times the Moon's distance"
        );
        assert_eq!(
            format_moon_multiple_text(3_770_000.0),
            "9.8 times the Moon's distance"
        );
        assert_eq!(round_speed_for_display(98_250.0), 98_000.0);
        assert_eq!(round_speed_for_display(8_449.0), 8_400.0);
    }

    #[test]
    fn test_one_asteroid_with_every_role_gets_one_bullet() {
        let mut summary = build_test_summary();
        make_closest_approach_win_every_role(&mut summary);

        let notable_list_text =
            build_notable_list_text(&summary, TEST_SENTINEL_BASE_URL).expect("notable list");

        assert_eq!(notable_list_text.lines().count(), 1);
        assert!(notable_list_text.contains(
            "was the closest, the fastest and the largest on Dec 17, 3.77 million km away (9.8 times the Moon's distance), at 28,000 km/h and about 240 m across."
        ));
    }

    #[test]
    fn test_few_approaches_are_listed_without_superlatives() {
        let mut summary = build_test_summary();
        summary.total_approaches = 2;
        make_closest_approach_win_every_role(&mut summary);

        let notable_list_text =
            build_notable_list_text(&summary, TEST_SENTINEL_BASE_URL).expect("notable list");

        assert_eq!(notable_list_text.lines().count(), 1);
        assert!(notable_list_text.contains("passed on Dec 17, 3.77 million km away"));
        assert!(!notable_list_text.contains("was the"));
    }

    #[test]
    fn test_notable_list_leaves_out_missing_approaches() {
        let mut summary = build_test_summary();
        summary.fastest_approach = None;
        summary.largest_asteroid = None;

        let notable_list_text =
            build_notable_list_text(&summary, TEST_SENTINEL_BASE_URL).expect("notable list");

        assert!(notable_list_text.contains("was the closest"));
        assert!(!notable_list_text.contains("was the fastest"));
        assert!(!notable_list_text.contains("was the largest"));
    }

    #[test]
    fn test_empty_week_says_what_sentinel_found_and_links_to_the_dashboard() {
        let summary = WeeklyReportSummary {
            start_date: build_test_date(12, 14),
            end_date: build_test_date(12, 20),
            ..WeeklyReportSummary::default()
        };

        let message = build_weekly_report_message(&summary, TEST_SENTINEL_BASE_URL);
        let texts = collect_text_contents(&message);
        let container_children = message["components"][0]["components"]
            .as_array()
            .expect("container children");
        let button = &container_children.last().expect("button row")["components"][0];

        assert_eq!(
            texts,
            vec![
                "## No close approaches, Dec 14 to 20".to_string(),
                "-# Sentinel found no approaches in NASA's data for this week.".to_string(),
            ]
        );
        assert_eq!(
            message["components"][0]["accent_color"],
            NO_APPROACHES_COLOUR
        );
        assert_eq!(button["label"], "Open Sentinel");
        assert_eq!(button["url"], TEST_SENTINEL_BASE_URL);
    }

    #[test]
    fn test_accent_colour_follows_most_severe_hazard_class() {
        let mut summary = build_test_summary();
        let high_colour = pick_accent_colour(&summary);
        summary.critical_count = 1;
        let critical_colour = pick_accent_colour(&summary);

        assert_eq!(high_colour, pick_accent_colour_for_hazard_class("High"));
        assert_eq!(
            critical_colour,
            pick_accent_colour_for_hazard_class("Critical")
        );
        assert_ne!(high_colour, critical_colour);
    }

    #[test]
    fn test_button_opens_catalog_for_the_report_range() {
        let message = build_weekly_report_message(&build_test_summary(), TEST_SENTINEL_BASE_URL);
        let container_children = message["components"][0]["components"]
            .as_array()
            .expect("container children");
        let button_row = container_children.last().expect("button row");

        assert_eq!(
            button_row["components"][0]["url"],
            "https://sentinel.example.test/dashboard/catalog?start_date=2026-12-14&end_date=2026-12-20"
        );
        assert_eq!(
            button_row["components"][0]["label"],
            "Open these approaches in Sentinel"
        );
    }

    #[test]
    fn test_linked_name_escapes_square_brackets() {
        let approach = build_test_notable("a b", "[odd] name", 17, 1.0, 1.0, 1.0);

        assert_eq!(
            build_linked_name_text(&approach, TEST_SENTINEL_BASE_URL),
            "[\\[odd\\] name](https://sentinel.example.test/dashboard/catalog/a%20b)"
        );
    }
}
