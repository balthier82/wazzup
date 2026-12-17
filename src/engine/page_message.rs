use serde::Deserialize;

pub const CHANNEL: &str = "wazzup.page";
pub const POST_FUNCTION: &str = "__wazzupPost";
pub const ACTIVATE_FUNCTION: &str = "__wazzupActivate";
pub const VEIL_FUNCTION: &str = "__wazzupVeil";
pub const VIDEO_MODE_FUNCTION: &str = "__wazzupVideoMode";
pub const VIDEO_PART_FUNCTION: &str = "__wazzupVideoPart";
pub const VIDEO_PROGRESS_FUNCTION: &str = "__wazzupVideoProgress";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PageMessage {
    Notification {
        id: u64,
        title: String,
        #[serde(default)]
        body: String,
    },
    NotificationClosed {
        id: u64,
    },
    Connection {
        online: bool,
    },
    /// One part of a video the engine cannot decode, as base64.
    VideoPart {
        id: u64,
        index: u32,
        last: bool,
        data: String,
        #[serde(default)]
        convert: bool,
    },
}

impl PageMessage {
    pub fn parse(raw: &str) -> Option<Self> {
        serde_json::from_str(raw).ok()
    }

    pub fn activation_script(id: u64) -> String {
        format!("globalThis.{ACTIVATE_FUNCTION}?.({id});")
    }

    pub fn veil_script(pixels: u32) -> String {
        format!("globalThis.{VEIL_FUNCTION}?.({pixels});")
    }

    /// `labels` are the texts of the progress bar, already translated.
    pub fn video_mode_script(mode: &str, labels: &[(&str, String)]) -> String {
        let labels: serde_json::Map<String, serde_json::Value> = labels
            .iter()
            .map(|(key, text)| ((*key).to_owned(), text.clone().into()))
            .collect();
        format!(
            "globalThis.{VIDEO_MODE_FUNCTION}?.({}, {});",
            json_string(mode),
            serde_json::Value::Object(labels)
        )
    }

    pub fn video_progress_script(id: u64, fraction: Option<f64>) -> String {
        let fraction = fraction.map_or_else(|| "null".to_owned(), |value| format!("{value:.3}"));
        format!("globalThis.{VIDEO_PROGRESS_FUNCTION}?.({id}, {fraction});")
    }

    pub fn video_part_script(id: u64, data: &str, last: bool) -> String {
        format!(
            "globalThis.{VIDEO_PART_FUNCTION}?.({id}, {}, {last});",
            json_string(data)
        )
    }

    pub fn video_failed_script(id: u64) -> String {
        format!("globalThis.{VIDEO_PART_FUNCTION}?.({id}, null, true);")
    }
}

fn json_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned())
}

#[cfg(test)]
mod tests {
    use super::PageMessage;

    #[test]
    fn parses_video_part() {
        let message = PageMessage::parse(
            r#"{"kind":"video-part","id":3,"index":0,"last":true,"data":"AA==","convert":true}"#,
        );
        assert_eq!(
            message,
            Some(PageMessage::VideoPart {
                id: 3,
                index: 0,
                last: true,
                data: "AA==".to_owned(),
                convert: true
            })
        );
    }

    #[test]
    fn video_scripts_quote_their_data() {
        assert_eq!(
            PageMessage::video_mode_script("convert", &[("converting", "Converting".to_owned())]),
            r#"globalThis.__wazzupVideoMode?.("convert", {"converting":"Converting"});"#
        );
        assert_eq!(
            PageMessage::video_progress_script(2, Some(0.5)),
            "globalThis.__wazzupVideoProgress?.(2, 0.500);"
        );
        assert_eq!(
            PageMessage::video_progress_script(2, None),
            "globalThis.__wazzupVideoProgress?.(2, null);"
        );
        assert_eq!(
            PageMessage::video_part_script(2, "QQ==", false),
            r#"globalThis.__wazzupVideoPart?.(2, "QQ==", false);"#
        );
        assert_eq!(
            PageMessage::video_failed_script(2),
            "globalThis.__wazzupVideoPart?.(2, null, true);"
        );
    }

    #[test]
    fn parses_notification() {
        let message =
            PageMessage::parse(r#"{"kind":"notification","id":4,"title":"Anna","body":"Hi"}"#);
        assert_eq!(
            message,
            Some(PageMessage::Notification {
                id: 4,
                title: "Anna".to_owned(),
                body: "Hi".to_owned()
            })
        );
    }

    #[test]
    fn parses_notification_without_body() {
        let message = PageMessage::parse(r#"{"kind":"notification","id":1,"title":"Group"}"#);
        assert!(matches!(message, Some(PageMessage::Notification { body, .. }) if body.is_empty()));
    }

    #[test]
    fn parses_closure() {
        assert_eq!(
            PageMessage::parse(r#"{"kind":"notification-closed","id":9}"#),
            Some(PageMessage::NotificationClosed { id: 9 })
        );
    }

    #[test]
    fn parses_connection_changes() {
        assert_eq!(
            PageMessage::parse(r#"{"kind":"connection","online":false}"#),
            Some(PageMessage::Connection { online: false })
        );
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(PageMessage::parse("{\"kind\":\"unknown\"}"), None);
        assert_eq!(PageMessage::parse("not json"), None);
    }

    #[test]
    fn builds_veil_script() {
        assert_eq!(PageMessage::veil_script(6), "globalThis.__wazzupVeil?.(6);");
    }

    #[test]
    fn builds_activation_script() {
        assert_eq!(
            PageMessage::activation_script(12),
            "globalThis.__wazzupActivate?.(12);"
        );
    }
}
