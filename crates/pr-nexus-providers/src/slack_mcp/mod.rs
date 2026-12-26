//! Slack through the official remote MCP server (§7.11).
//!
//! - [`oauth`]: the sign-in flow (discovery, PKCE, pre-registered client,
//!   optional secret, loopback redirect) and the keychain credential store.
//! - [`mcp`]: the MCP session per workspace and [`SlackMcpChatProvider`].
//! - [`schema`]: typed tool-result parsers and the tool schema pin.
//! - [`loopback`] and [`http`]: the redirect listener and Slack's OAuth error
//!   shape.
//!
//! - [`chat_update`]: editing a posted message (`chat.update`).
//! - [`chat_schedule`]: scheduling, listing and deleting scheduled messages
//!   (`chat.scheduleMessage`, `chat.scheduledMessages.list`,
//!   `chat.deleteScheduledMessage`).
//! - [`reactions`]: removing the user's own reaction (`reactions.remove`).
//!
//! The direct Web API calls are `auth.test`, `team.info`, `chat.update`, the
//! three scheduled-message methods and `reactions.remove`. `auth.test` runs right after sign-in
//! and again when a saved grant is rechecked. `team.info` only pairs that
//! team's name with its domain, so one workspace's host is not stored on
//! another; a `missing_scope` answer is ignored. `chat.update` edits a
//! message the user already posted, because Slack's MCP server has no tool
//! for it. The scheduled-message methods schedule, list and cancel the
//! messages an agent schedules for the user: Slack's MCP server can schedule
//! but has no tool to list or cancel, and Slack lists only what was scheduled
//! through `chat.scheduleMessage` with the same token, so all three are
//! direct calls. `reactions.remove` takes back a reaction, which the MCP
//! server can only add. Nothing else bypasses MCP.

pub mod canvases_edit;
pub mod chat_schedule;
pub mod chat_update;
pub mod http;
pub mod loopback;
pub mod mcp;
pub mod oauth;
pub mod reactions;
pub mod schema;

pub use loopback::CancelHandle;
pub use mcp::{RmcpSession, SessionConfig, SlackMcpChatProvider, ToolCaller};
pub use oauth::{
    ConnectConfig, Connected, GrantProbe, TokenState, WorkspaceIdentity, connect,
    connect_with_listener, enterprise_id, export_discovery, probe_grant, seed_discovery,
    token_state,
};

/// `slack.mcp.url` default.
pub const SLACK_MCP_URL: &str = "https://mcp.slack.com/mcp";
/// Base of the Web API calls (`auth.test`, `team.info`, `chat.update`, the
/// scheduled-message methods and `reactions.remove`).
pub const SLACK_WEB_API: &str = "https://slack.com/api";

/// User scopes requested at sign-in (§7.11).
pub const USER_SCOPES: &[&str] = &[
    "chat:write",
    "search:read.public",
    "search:read.private",
    "search:read.users",
    "channels:read",
    "groups:read",
    "channels:history",
    "groups:history",
    "users:read",
    // Agent reads (§10.1.2): DMs and group DMs, reactions, emoji, files,
    // canvases and lists.
    "search:read.mpim",
    "search:read.im",
    "search:read.files",
    "mpim:read",
    "im:read",
    "mpim:history",
    "im:history",
    "reactions:read",
    "emoji:read",
    "files:read",
    "canvases:read",
    "lists:read",
    // Agent sends (§10.1.3): `slack_add_reaction`, `slack_remove_reaction`
    // and `slack_create_canvas`
    // (messages use `chat:write` above).
    "reactions:write",
    "canvases:write",
];

/// The scopes a saved grant has, from the stored token JSON. `None` when the
/// grant does not say (older grants), so callers never nag on a guess.
pub fn granted_scopes(stored: &str) -> Option<Vec<String>> {
    let value: serde_json::Value = serde_json::from_str(stored).ok()?;
    let mut scopes: Vec<String> = value
        .get("granted_scopes")
        .and_then(|v| v.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|s| s.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    if scopes.is_empty()
        && let Some(text) = value
            .pointer("/token_response/scope")
            .and_then(|v| v.as_str())
    {
        scopes = text
            .split([',', ' '])
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
    }
    (!scopes.is_empty()).then_some(scopes)
}

/// The [`USER_SCOPES`] a grant lacks, in request order.
pub fn missing_scopes(granted: &[String]) -> Vec<String> {
    USER_SCOPES
        .iter()
        .filter(|s| !granted.iter().any(|g| g == *s))
        .map(|s| (*s).to_owned())
        .collect()
}

#[cfg(test)]
mod scope_tests {
    use super::*;

    #[test]
    fn granted_scopes_read_both_shapes() {
        let listed = r#"{"client_id":"x","granted_scopes":["chat:write","users:read"]}"#;
        assert_eq!(
            granted_scopes(listed).unwrap(),
            vec!["chat:write", "users:read"]
        );
        let token = r#"{"client_id":"x","token_response":{"scope":"chat:write,emoji:read"}}"#;
        assert_eq!(
            granted_scopes(token).unwrap(),
            vec!["chat:write", "emoji:read"]
        );
        assert_eq!(granted_scopes(r#"{"client_id":"x"}"#), None);
        assert_eq!(granted_scopes("not json"), None);
    }

    #[test]
    fn missing_scopes_keep_request_order() {
        let all: Vec<String> = USER_SCOPES.iter().map(|s| (*s).to_owned()).collect();
        assert!(missing_scopes(&all).is_empty());
        let old: Vec<String> = USER_SCOPES[..9].iter().map(|s| (*s).to_owned()).collect();
        let missing = missing_scopes(&old);
        assert_eq!(
            missing.first().map(String::as_str),
            Some("search:read.mpim")
        );
        assert!(missing.contains(&"lists:read".to_owned()));
    }
}

/// Keychain key of a workspace grant (§9).
pub fn token_key(team_id: &str, user_id: &str) -> String {
    format!("slack:{team_id}:{user_id}")
}

/// Keychain key of a Slack app's client secret (§9).
pub fn client_secret_key(client_id: &str) -> String {
    format!("slack-client:{client_id}")
}

/// rmcp and reqwest 0.13 are built without a default TLS provider, so the
/// process installs `ring` once. Repeated calls are harmless.
pub fn install_tls_provider() {
    // rustls 0.23.48 deprecates it for lacking post-quantum key exchange; ring has no other public constructor.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Errors of the sign-in flow. Messages are shown to the user as is.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SlackAuthError {
    #[error("Enter your Slack app's client ID first.")]
    MissingClientId,
    #[error(
        "The redirect URI is not valid ({0}). Use http://127.0.0.1:<port>/<path>, exactly as registered on the Slack app."
    )]
    InvalidRedirect(String),
    #[error(
        "Port {0} is in use. Finish or close the other app's Slack sign-in, or change the redirect URI."
    )]
    PortInUse(u16),
    #[error("Could not listen for the Slack redirect: {0}")]
    Listener(String),
    #[error("Could not read Slack's sign-in settings: {0}")]
    Discovery(String),
    #[error("Could not open the browser: {0}")]
    Browser(String),
    #[error("Slack sign-in timed out after 10 minutes. Try again.")]
    Timeout,
    #[error("Slack sign-in was cancelled.")]
    Cancelled,
    #[error("Slack sign-in was not approved ({0}).")]
    Denied(String),
    #[error("Slack rejected the sign-in: {0}")]
    Exchange(String),
    #[error("Signed in, but could not identify the workspace: {0}")]
    Identity(String),
    #[error("Could not save the Slack token in the keychain: {0}")]
    Store(String),
}

#[cfg(test)]
mod manifest_tests {
    /// Slack grants only the user scopes the app lists, so an app made from
    /// the "Create your Slack app" manifest must list every requested scope.
    #[test]
    fn manifest_lists_every_requested_user_scope() {
        let manifest: serde_json::Value =
            serde_json::from_str(include_str!("../../../../assets/slack-app-manifest.json"))
                .unwrap();
        let listed: Vec<&str> = manifest["oauth_config"]["scopes"]["user"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s.as_str())
            .collect();
        for scope in super::USER_SCOPES {
            assert!(listed.contains(scope), "manifest lacks {scope}");
        }
    }
}
