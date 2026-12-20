//! # Discord Components V2 building blocks
//!
//! Small pure functions that build the component types the alert and report
//! messages use, as typed [`twilight_model`] values. A plain incoming webhook
//! may send containers, text displays, separators and link buttons, and
//! nothing that needs a bot. Only the model crate is used: sending stays with
//! `reqwest`, so no second HTTP stack comes in.
//!
//! A Components V2 message must carry [`MessageFlags::IS_COMPONENTS_V2`] and
//! must not carry `content` or `embeds`, which `WebhookMessageBody` makes
//! impossible by having no such fields.

use serde::Serialize;
use serde_json::Value;
use twilight_model::channel::message::MessageFlags;
use twilight_model::channel::message::component::{
    ActionRow, Button, ButtonStyle, Component, Container, Separator, SeparatorSpacingSize,
    TextDisplay,
};

/// Name shown as the message author for every webhook message.
pub(crate) const WEBHOOK_USERNAME: &str = "Rustroid Sentinel Central";

/// Discord rejects the whole message when a button URL is longer than this.
pub(crate) const BUTTON_URL_MAX_LENGTH: usize = 512;

/// The JSON body of a webhook execution that carries Components V2 only.
#[derive(Serialize)]
struct WebhookMessageBody {
    username: &'static str,
    avatar_url: String,
    flags: MessageFlags,
    components: Vec<Component>,
}

const HAZARD_COLOUR_CRITICAL: u32 = 0xEF4444;
const HAZARD_COLOUR_HIGH: u32 = 0xF97316;
const HAZARD_COLOUR_MEDIUM: u32 = 0xEAB308;
const HAZARD_COLOUR_LOW: u32 = 0x22C55E;

/// Accent bar colour for a hazard class (`Critical`, `High`, `Medium`; any
/// other value counts as low). Both messages colour from the hazard class
/// alone, which comes from Sentinel's own rules and not from the Torino scale.
pub(crate) fn pick_accent_colour_for_hazard_class(hazard_class: &str) -> u32 {
    match hazard_class {
        "Critical" => HAZARD_COLOUR_CRITICAL,
        "High" => HAZARD_COLOUR_HIGH,
        "Medium" => HAZARD_COLOUR_MEDIUM,
        _ => HAZARD_COLOUR_LOW,
    }
}

/// Wraps container children in a complete webhook body.
pub(crate) fn build_message_body(
    accent_colour: u32,
    container_components: Vec<Component>,
    sentinel_base_url: &str,
) -> Value {
    let body = WebhookMessageBody {
        username: WEBHOOK_USERNAME,
        avatar_url: format!("{sentinel_base_url}/img/logo-mark.png"),
        flags: MessageFlags::IS_COMPONENTS_V2,
        components: vec![Component::Container(Container {
            accent_color: Some(Some(accent_colour)),
            components: container_components,
            id: None,
            spoiler: None,
        })],
    };
    serde_json::to_value(body).expect("a webhook body of plain data always serializes")
}

/// Address of one asteroid's catalog page.
pub(crate) fn build_catalog_detail_url(sentinel_base_url: &str, neo_reference_id: &str) -> String {
    format!(
        "{sentinel_base_url}/dashboard/catalog/{}",
        urlencoding::encode(neo_reference_id)
    )
}

pub(crate) fn build_text_display_component(content: &str) -> Component {
    Component::TextDisplay(TextDisplay {
        content: content.to_string(),
        id: None,
    })
}

pub(crate) fn build_separator_component(has_divider: bool) -> Component {
    Component::Separator(Separator {
        divider: Some(has_divider),
        id: None,
        spacing: Some(SeparatorSpacingSize::Small),
    })
}

pub(crate) fn build_link_button_component(label: &str, url: &str) -> Component {
    Component::Button(Button {
        custom_id: None,
        disabled: false,
        emoji: None,
        id: None,
        label: Some(label.to_string()),
        sku_id: None,
        style: ButtonStyle::Link,
        url: Some(url.to_string()),
    })
}

pub(crate) fn build_button_row_component(buttons: Vec<Component>) -> Component {
    Component::ActionRow(ActionRow {
        components: buttons,
        id: None,
    })
}

/// Whether Discord will accept the URL on a link button. A bad URL makes
/// Discord reject the whole message, so callers leave the button out instead.
pub(crate) fn is_usable_button_url(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://"))
        && url.len() <= BUTTON_URL_MAX_LENGTH
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_message_body_sets_components_v2_flag_and_has_no_content() {
        let body = build_message_body(
            0x112233,
            vec![build_text_display_component("hello")],
            "https://sentinel.example.test",
        );

        // Discord defines the Components V2 flag as bit 15; check the wire value.
        assert_eq!(body["flags"], 1 << 15);
        assert!(body.get("content").is_none());
        assert!(body.get("embeds").is_none());
        assert_eq!(body["components"][0]["accent_color"], 0x112233);
    }

    #[test]
    fn test_button_url_rejects_other_schemes_and_long_urls() {
        let too_long = format!("https://example.com/{}", "a".repeat(BUTTON_URL_MAX_LENGTH));

        assert!(is_usable_button_url("https://example.com"));
        assert!(!is_usable_button_url("javascript:alert(1)"));
        assert!(!is_usable_button_url(&too_long));
    }
}
