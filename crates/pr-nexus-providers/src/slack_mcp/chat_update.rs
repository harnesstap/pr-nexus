//! Editing a posted message with the Web API `chat.update` (§7.11).
//!
//! This is the second direct Web API exception, next to `auth.test` and
//! `team.info`: Slack's MCP server has no tool that edits a message
//! (slackapi/slack-skills-plugin#34). It uses the same user token the MCP
//! session uses, read from the same keychain entry, and needs only the
//! `chat:write` user scope the sign-in already asks for. Slack lets a user
//! token edit only messages that user posted.
//!
//! The text goes out as `markdown_text`, the same standard Markdown the MCP
//! `slack_send_message` tool takes, so a stored review request is edited in
//! the form it was sent. The token is never logged or put in an error.

use std::time::Duration;

use chrono::Utc;
use pr_nexus_core::error::ProviderError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::vault::Vault;

/// The Web API method this module calls.
pub const METHOD: &str = "chat.update";

/// Slack's limit for `markdown_text`.
pub const MAX_TEXT_CHARS: usize = 12_000;

/// Wait used when Slack says `ratelimited` without a `Retry-After`.
const DEFAULT_RETRY_SECS: i64 = 30;

/// The edited message as Slack returned it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Updated {
    pub channel: String,
    pub ts: String,
    pub text: String,
}

#[derive(Debug, Deserialize)]
struct Reply {
    ok: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    ts: Option<String>,
    #[serde(default)]
    text: Option<String>,
}

/// Replace the text of message `ts` in `channel` with `text`, as the user
/// whose grant is stored under `key`. `web_api_base` is
/// [`super::SLACK_WEB_API`] outside tests. Blocking: call it off the async
/// runtime, like the other Slack calls.
pub fn update_message(
    web_api_base: &str,
    vault: &Vault,
    key: &str,
    channel: &str,
    ts: &str,
    text: &str,
) -> Result<Updated, ProviderError> {
    check_input(channel, ts, text)?;
    let token = access_token(vault, key)?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|err| ProviderError::Network(err.to_string()))?;
    let response = client
        .post(format!("{}/{METHOD}", web_api_base.trim_end_matches('/')))
        .bearer_auth(token)
        .json(&json!({ "channel": channel, "ts": ts, "markdown_text": text }))
        .send()
        // reqwest's error names the URL, never the Authorization header.
        .map_err(|err| ProviderError::Network(format!("{METHOD}: {}", err.without_url())))?;
    let retry_after = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<i64>().ok());
    if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(rate_limited(retry_after));
    }
    let status = response.status();
    let reply: Reply = response.json().map_err(|err| {
        ProviderError::Decode(format!("{METHOD}: HTTP {status}: {}", err.without_url()))
    })?;
    if !reply.ok {
        return Err(map_error(
            reply.error.as_deref().unwrap_or("unknown_error"),
            retry_after,
        ));
    }
    Ok(Updated {
        channel: reply.channel.unwrap_or_else(|| channel.to_owned()),
        ts: reply.ts.unwrap_or_else(|| ts.to_owned()),
        text: reply.text.unwrap_or_else(|| text.to_owned()),
    })
}

fn check_input(channel: &str, ts: &str, text: &str) -> Result<(), ProviderError> {
    let invalid = |message: &str| ProviderError::Api {
        code: "invalid_arguments".into(),
        message: message.into(),
    };
    if channel.trim().is_empty() {
        return Err(invalid("No channel to edit the message in."));
    }
    if !pr_nexus_core::review::permalink::is_ts(ts) {
        return Err(invalid("The message timestamp is not a Slack ts."));
    }
    if text.trim().is_empty() {
        return Err(ProviderError::Api {
            code: "no_text".into(),
            message: "The new text is empty.".into(),
        });
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(ProviderError::Api {
            code: "msg_too_long".into(),
            message: format!("The new text is longer than Slack's {MAX_TEXT_CHARS} characters."),
        });
    }
    Ok(())
}

/// The user token of the grant under `key`, the one the MCP session uses.
pub(super) fn access_token(vault: &Vault, key: &str) -> Result<String, ProviderError> {
    let missing = || {
        ProviderError::Unauthorized(
            "No Slack sign-in is saved for this workspace. Sign in again in Settings → Slack."
                .into(),
        )
    };
    if key.is_empty() {
        return Err(missing());
    }
    let raw = vault
        .get(key)
        .map_err(|err| ProviderError::Network(format!("keychain: {err}")))?
        .ok_or_else(missing)?;
    let stored: Value = serde_json::from_str(&raw).map_err(|_| missing())?;
    stored
        .pointer("/token_response/access_token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
        .ok_or_else(missing)
}

pub(super) fn rate_limited(retry_after: Option<i64>) -> ProviderError {
    let wait = retry_after.unwrap_or(DEFAULT_RETRY_SECS).max(1);
    ProviderError::RateLimited {
        reset_at: Utc::now() + chrono::Duration::seconds(wait),
        secondary: false,
    }
}

/// Slack's `error` code as a [`ProviderError`] with words for the user.
/// The code stays in the error so callers can match it.
pub fn map_error(code: &str, retry_after: Option<i64>) -> ProviderError {
    let api = |message: &str| ProviderError::Api {
        code: code.to_owned(),
        message: message.to_owned(),
    };
    match code {
        "ratelimited" | "rate_limited" => rate_limited(retry_after),
        "invalid_auth" | "not_authed" | "token_revoked" | "account_inactive" => {
            ProviderError::Unauthorized(format!(
                "{METHOD}: {code}. Sign in to this workspace again in Settings → Slack."
            ))
        }
        "missing_scope" => ProviderError::Forbidden(format!(
            "{METHOD}: missing_scope. Editing a message needs the `chat:write` user scope."
        )),
        "cant_update_message" => api("Slack only lets you edit messages you posted yourself."),
        "message_not_found" => api("Slack can't find this message. It may have been deleted."),
        "edit_window_closed" => api(
            "This workspace no longer allows editing this message: its edit time limit has passed.",
        ),
        "channel_not_found" => api("Slack can't find this channel, or you can't see it."),
        "not_in_channel" => api("You are not in this channel anymore."),
        "is_archived" => api("The channel is archived, so its messages can't be edited."),
        "msg_too_long" => api("The new text is too long for Slack."),
        "no_text" => api("The new text is empty."),
        "token_expired" => api(
            "The Slack sign-in token expired. Use any Slack action in PR Nexus to refresh it, or sign in again, then retry.",
        ),
        other => ProviderError::Api {
            code: other.to_owned(),
            message: format!("Slack refused the edit ({other})."),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_codes_the_user_can_act_on_have_words() {
        for (code, words) in [
            ("cant_update_message", "messages you posted yourself"),
            ("message_not_found", "may have been deleted"),
            ("edit_window_closed", "edit time limit"),
        ] {
            match map_error(code, None) {
                ProviderError::Api {
                    code: kept,
                    message,
                } => {
                    assert_eq!(kept, code);
                    assert!(message.contains(words), "{code}: {message}");
                }
                other => panic!("{code}: {other:?}"),
            }
        }
    }

    #[test]
    fn missing_scope_names_chat_write() {
        let err = map_error("missing_scope", None);
        assert!(
            matches!(&err, ProviderError::Forbidden(message) if message.contains("missing_scope") && message.contains("chat:write")),
            "{err:?}"
        );
    }

    #[test]
    fn rate_limits_wait_as_slack_says() {
        let before = Utc::now();
        match map_error("ratelimited", Some(12)) {
            ProviderError::RateLimited { reset_at, .. } => {
                let wait = (reset_at - before).num_seconds();
                assert!((11..=13).contains(&wait), "{wait}");
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            map_error("token_revoked", None),
            ProviderError::Unauthorized(_)
        ));
        assert!(matches!(
            map_error("something_new", None),
            ProviderError::Api { code, .. } if code == "something_new"
        ));
    }

    #[test]
    fn bad_input_never_reaches_slack() {
        let vault = Vault::memory("t");
        for (channel, ts, text) in [
            ("", "1700000000.000100", "hi"),
            ("C0TEAM", "yesterday", "hi"),
            ("C0TEAM", "1700000000.000100", "  "),
        ] {
            // Port 9 discards: any request would fail as network, not Api.
            let err =
                update_message("http://127.0.0.1:9", &vault, "k", channel, ts, text).unwrap_err();
            assert!(matches!(err, ProviderError::Api { .. }), "{err:?}");
        }
        let long = "x".repeat(MAX_TEXT_CHARS + 1);
        let err = update_message(
            "http://127.0.0.1:9",
            &vault,
            "k",
            "C0TEAM",
            "1700000000.000100",
            &long,
        )
        .unwrap_err();
        assert!(matches!(err, ProviderError::Api { code, .. } if code == "msg_too_long"));
    }

    #[test]
    fn no_saved_grant_asks_to_sign_in() {
        let vault = Vault::memory("t");
        let err = update_message(
            "http://127.0.0.1:9",
            &vault,
            "slack:T0ACME:U0ADA",
            "C0TEAM",
            "1700000000.000100",
            "hi",
        )
        .unwrap_err();
        assert!(matches!(err, ProviderError::Unauthorized(_)), "{err:?}");
    }
}
