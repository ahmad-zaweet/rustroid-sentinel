//! The Components V2 message that warns of a nearly full database.

use serde_json::Value;

use crate::alert::components::{
    build_message_body, build_text_display_component, pick_accent_colour_for_hazard_class,
};
use crate::metrics::prometheus::storage_used_percent;
use crate::metrics::types::DEFAULT_STORAGE_BUDGET_BYTES;

const BYTES_PER_MEBIBYTE: i64 = 1024 * 1024;

/// Builds the webhook body that reports how full the database is.
#[must_use]
pub fn build_storage_warning_message(database_size_bytes: i64, sentinel_base_url: &str) -> Value {
    let used_percent = storage_used_percent(database_size_bytes, DEFAULT_STORAGE_BUDGET_BYTES);
    let used_mebibytes = database_size_bytes / BYTES_PER_MEBIBYTE;
    let budget_mebibytes = DEFAULT_STORAGE_BUDGET_BYTES / BYTES_PER_MEBIBYTE;

    build_message_body(
        pick_accent_colour_for_hazard_class("High"),
        vec![
            build_text_display_component(&format!(
                "### Database storage is {used_percent:.0}% full"
            )),
            build_text_display_component(&format!(
                "{used_mebibytes} MiB of {budget_mebibytes} MiB used. \
                 Inserts and updates fail at the limit."
            )),
        ],
        sentinel_base_url,
    )
}
