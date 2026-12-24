//! Platform-specific configuration.

use std::collections::HashMap;

use serde::{Deserialize, Deserializer, Serialize};

// ---------------------------------------------------------------------------
// UnauthorizedDmBehavior
// ---------------------------------------------------------------------------

/// How to handle unauthorized direct messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UnauthorizedDmBehavior {
    /// Pair the user with the bot (create a session).
    Pair,
    /// Silently ignore the message.
    #[default]
    Ignore,
}

// ---------------------------------------------------------------------------
// PlatformConfig
// ---------------------------------------------------------------------------

/// Configuration for a specific platform (e.g. discord, slack).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlatformConfig {
    /// Whether this platform adapter is enabled.
    #[serde(default)]
    pub enabled: bool,

    /// Bot authentication token (may be an env-var reference).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,

    /// Optional webhook URL for incoming events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_url: Option<String>,

    /// Whether the bot must be @mentioned in group channels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_mention: Option<bool>,

    /// How to handle DMs from unauthorized users.
    #[serde(default)]
    pub unauthorized_dm_behavior: UnauthorizedDmBehavior,

    /// Whether each user gets their own group session context.
    #[serde(default)]
    pub group_sessions_per_user: bool,

    /// Whether adapters should show typing/status indicators while processing.
    #[serde(default = "default_true")]
    pub typing_indicator: bool,

    /// Home / landing channel for the bot.
    #[serde(
        default,
        deserialize_with = "deserialize_optional_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub home_channel: Option<String>,

    /// Users explicitly allowed to interact with the bot.
    #[serde(default, deserialize_with = "deserialize_ids")]
    pub allowed_users: Vec<String>,

    /// Users with administrative privileges.
    #[serde(default, deserialize_with = "deserialize_ids")]
    pub admin_users: Vec<String>,

    /// Keys not declared above (Python Hermes platform blocks often use many
    /// adapter-specific names); they deserialize here so YAML stays compatible.
    #[serde(default, flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

impl Default for PlatformConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            token: None,
            webhook_url: None,
            require_mention: None,
            unauthorized_dm_behavior: UnauthorizedDmBehavior::default(),
            group_sessions_per_user: false,
            typing_indicator: true,
            home_channel: None,
            allowed_users: Vec::new(),
            admin_users: Vec::new(),
            extra: HashMap::new(),
        }
    }
}

impl PlatformConfig {
    /// Deep-merge a JSON overlay into this configuration.
    ///
    /// Values present in `overlay` take precedence; missing keys in the
    /// overlay are left unchanged. The `extra` map is merged recursively.
    pub fn merge_with_json(&mut self, overlay: &serde_json::Value) {
        if let serde_json::Value::Object(map) = overlay {
            // Standard fields
            if let Some(v) = map.get("enabled").and_then(|v| v.as_bool()) {
                self.enabled = v;
            }
            if let Some(v) = map.get("token").and_then(|v| v.as_str()) {
                self.token = Some(v.to_string());
            }
            if let Some(v) = map.get("webhook_url").and_then(|v| v.as_str()) {
                self.webhook_url = Some(v.to_string());
            }
            if let Some(v) = map.get("require_mention").and_then(|v| v.as_bool()) {
                self.require_mention = Some(v);
            }
            if let Some(v) = map.get("unauthorized_dm_behavior").and_then(|v| v.as_str()) {
                if let Ok(behavior) = serde_json::from_value::<UnauthorizedDmBehavior>(
                    serde_json::Value::String(v.to_string()),
                ) {
                    self.unauthorized_dm_behavior = behavior;
                }
            }
            if let Some(v) = map.get("group_sessions_per_user").and_then(|v| v.as_bool()) {
                self.group_sessions_per_user = v;
            }
            if let Some(v) = map.get("typing_indicator").and_then(|v| v.as_bool()) {
                self.typing_indicator = v;
            }
            if let Some(Ok(Some(id))) = map.get("home_channel").map(deserialize_optional_id) {
                self.home_channel = Some(id);
            }
            if let Some(Ok(users)) = map.get("allowed_users").map(deserialize_ids) {
                self.allowed_users = users;
            }
            if let Some(Ok(users)) = map.get("admin_users").map(deserialize_ids) {
                self.admin_users = users;
            }
            // Merge extra map recursively
            if let Some(serde_json::Value::Object(extra_overlay)) = map.get("extra") {
                for (k, v) in extra_overlay {
                    self.extra.insert(k.clone(), v.clone());
                }
            }
        }
    }

    pub fn typing_indicator_enabled(&self) -> bool {
        self.typing_indicator
    }
}

fn default_true() -> bool {
    true
}

/// A user or chat ID. Telegram and Discord IDs are numbers, and YAML reads one
/// written without quotes as a number.
#[derive(Deserialize)]
#[serde(untagged, expecting = "expected an ID: text or a whole number")]
enum Id {
    Text(String),
    Signed(i64),
    Unsigned(u64),
}

impl From<Id> for String {
    fn from(id: Id) -> Self {
        match id {
            Id::Text(text) => text,
            Id::Signed(number) => number.to_string(),
            Id::Unsigned(number) => number.to_string(),
        }
    }
}

fn deserialize_ids<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    let ids = Vec::<Id>::deserialize(deserializer)?;
    Ok(ids.into_iter().map(String::from).collect())
}

fn deserialize_optional_id<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Ok(Option::<Id>::deserialize(deserializer)?.map(String::from))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_config_default() {
        let pc = PlatformConfig::default();
        assert!(!pc.enabled);
        assert!(pc.token.is_none());
        assert_eq!(pc.unauthorized_dm_behavior, UnauthorizedDmBehavior::Ignore);
        assert!(pc.typing_indicator_enabled());
    }

    #[test]
    fn ids_may_be_text_or_whole_numbers() {
        let json = serde_json::json!({
            "home_channel": -1001234567890_i64,
            "allowed_users": [123456789, "ann", u64::MAX],
            "admin_users": [42],
        });
        let expected = PlatformConfig {
            home_channel: Some("-1001234567890".into()),
            allowed_users: vec!["123456789".into(), "ann".into(), u64::MAX.to_string()],
            admin_users: vec!["42".into()],
            ..PlatformConfig::default()
        };
        let mut merged = PlatformConfig::default();
        merged.merge_with_json(&json);
        assert_eq!(merged, expected);
        let read: PlatformConfig = serde_json::from_value(json).unwrap();
        assert_eq!(read, expected);

        // What is not an ID changes nothing in a merge and is refused in a file.
        for bad in [
            serde_json::json!({"home_channel": 1.5}),
            serde_json::json!({"allowed_users": 5}),
            serde_json::json!({"admin_users": [true]}),
        ] {
            merged.merge_with_json(&bad);
            assert_eq!(merged, expected, "{bad}");
            let error = serde_json::from_value::<PlatformConfig>(bad).unwrap_err();
            assert!(!error.to_string().is_empty());
        }
        merged.merge_with_json(&serde_json::json!({"home_channel": null}));
        assert_eq!(merged, expected);
    }

    #[test]
    fn unauthorized_dm_behavior_serde() {
        let b = UnauthorizedDmBehavior::Pair;
        let json = serde_json::to_string(&b).unwrap();
        assert_eq!(json, "\"pair\"");
        let back: UnauthorizedDmBehavior = serde_json::from_str(&json).unwrap();
        assert_eq!(back, UnauthorizedDmBehavior::Pair);
    }

    #[test]
    fn merge_with_json_overlay() {
        let mut pc = PlatformConfig::default();
        let overlay = serde_json::json!({
            "enabled": true,
            "token": "abc123",
            "webhook_url": "https://example.invalid/report",
            "require_mention": true,
            "unauthorized_dm_behavior": "pair",
            "group_sessions_per_user": true,
            "home_channel": "reports",
            "allowed_users": ["member"],
            "admin_users": ["operator"],
            "extra": {
                "custom_field": "value"
            },
            "typing_indicator": false
        });
        pc.merge_with_json(&overlay);
        assert!(pc.enabled);
        assert_eq!(pc.token.as_deref(), Some("abc123"));
        assert_eq!(
            pc.webhook_url.as_deref(),
            Some("https://example.invalid/report")
        );
        assert_eq!(pc.require_mention, Some(true));
        assert_eq!(pc.unauthorized_dm_behavior, UnauthorizedDmBehavior::Pair);
        assert!(pc.group_sessions_per_user);
        assert_eq!(pc.home_channel.as_deref(), Some("reports"));
        assert_eq!(pc.allowed_users, ["member"]);
        assert_eq!(pc.admin_users, ["operator"]);
        assert!(!pc.typing_indicator_enabled());
        assert_eq!(
            pc.extra.get("custom_field").unwrap().as_str().unwrap(),
            "value"
        );

        let valid = serde_json::to_value(&pc).unwrap();
        pc.merge_with_json(&serde_json::json!({
            "require_mention": "no",
            "unauthorized_dm_behavior": "unknown",
            "allowed_users": ["different", true],
            "admin_users": "different",
            "extra": []
        }));
        pc.merge_with_json(&serde_json::json!(null));
        assert_eq!(serde_json::to_value(&pc).unwrap(), valid);
    }

    #[test]
    fn platform_config_typing_indicator_deserializes_top_level() {
        let pc: PlatformConfig = serde_yaml::from_str("typing_indicator: false").unwrap();
        assert!(!pc.typing_indicator_enabled());

        let defaulted: PlatformConfig = serde_yaml::from_str("{}").unwrap();
        assert!(defaulted.typing_indicator_enabled());
    }
}
