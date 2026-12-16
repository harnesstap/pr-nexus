//! Scheduled messages with the Web API (§7.11): `chat.scheduleMessage`,
//! `chat.scheduledMessages.list` and `chat.deleteScheduledMessage`.
//!
//! These are direct Web API calls, like `chat.update` ([`super::chat_update`]).
//! Slack's MCP server can schedule a message but has no tool to list or
//! cancel one, and Slack lists only what was scheduled through
//! `chat.scheduleMessage` with the same token (not messages scheduled in the
//! Slack app). So scheduling goes through the same call, and all three use
//! the user token the MCP session uses, read from the same keychain entry.
//! Scheduling and cancelling need the `chat:write` user scope the sign-in
//! already asks for; listing needs no scope. The token is never logged or
//! put in an error.
//!
//! The text goes out as `markdown_text`, the standard Markdown the MCP
//! `slack_send_message` tool takes.

use std::time::Duration;

use chrono::Utc;
use pr_nexus_core::error::ProviderError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::chat_update::{access_token, rate_limited};
use crate::vault::Vault;

pub const SCHEDULE: &str = "chat.scheduleMessage";
pub const LIST: &str = "chat.scheduledMessages.list";
pub const DELETE: &str = "chat.deleteScheduledMessage";

/// Slack's limit for `markdown_text`.
pub const MAX_TEXT_CHARS: usize = 12_000;

/// Slack schedules at most this far ahead (`time_too_far` beyond it).
pub const MAX_AHEAD_DAYS: i64 = 120;

/// Slack refuses to cancel a message due within this many seconds.
pub const CANCEL_GRACE_SECS: i64 = 60;

/// Entries `chat.scheduledMessages.list` returns at most per page.
pub const MAX_LIMIT: u32 = 100;

/// A message Slack scheduled, from `chat.scheduleMessage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Scheduled {
    pub channel: String,
    pub scheduled_message_id: String,
    /// Unix seconds.
    pub post_at: i64,
    pub text: String,
}

/// One pending scheduled message, from `chat.scheduledMessages.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScheduledMessage {
    pub scheduled_message_id: String,
    pub channel_id: String,
    /// Unix seconds.
    pub post_at: i64,
    /// Unix seconds.
    pub date_created: Option<i64>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScheduledPage {
    pub messages: Vec<ScheduledMessage>,
    /// Pass it back as `cursor` for the next page; `None` on the last one.
    pub next_cursor: Option<String>,
}

/// What `list_scheduled` narrows by; every field is optional.
#[derive(Debug, Clone, Default)]
pub struct ListFilter<'a> {
    pub channel: Option<&'a str>,
    pub limit: Option<u32>,
    pub cursor: Option<&'a str>,
}

/// Schedule `text` for `post_at` (Unix seconds) in `channel`, as the user
/// whose grant is stored under `key`. `web_api_base` is
/// [`super::SLACK_WEB_API`] outside tests. Blocking: call it off the async
/// runtime, like the other Slack calls.
#[allow(clippy::too_many_arguments)]
pub fn schedule_message(
    web_api_base: &str,
    vault: &Vault,
    key: &str,
    channel: &str,
    post_at: i64,
    text: &str,
    thread_ts: Option<&str>,
    reply_broadcast: bool,
) -> Result<Scheduled, ProviderError> {
    check_schedule(channel, post_at, text, Utc::now().timestamp())?;
    let mut body = json!({ "channel": channel, "post_at": post_at, "markdown_text": text });
    if let Some(thread) = thread_ts.filter(|ts| !ts.is_empty()) {
        body["thread_ts"] = json!(thread);
        if reply_broadcast {
            body["reply_broadcast"] = json!(true);
        }
    }
    let reply = call(web_api_base, vault, key, SCHEDULE, &body)?;
    let id = reply
        .get("scheduled_message_id")
        .and_then(as_text)
        .ok_or_else(|| ProviderError::Decode(format!("{SCHEDULE}: no scheduled_message_id")))?;
    Ok(Scheduled {
        channel: reply
            .get("channel")
            .and_then(Value::as_str)
            .unwrap_or(channel)
            .to_owned(),
        scheduled_message_id: id,
        post_at: reply.get("post_at").and_then(as_int).unwrap_or(post_at),
        text: reply
            .pointer("/message/text")
            .and_then(Value::as_str)
            .unwrap_or(text)
            .to_owned(),
    })
}

/// The user's pending scheduled messages, newest page first as Slack orders
/// them.
pub fn list_scheduled(
    web_api_base: &str,
    vault: &Vault,
    key: &str,
    filter: &ListFilter<'_>,
) -> Result<ScheduledPage, ProviderError> {
    let mut body = json!({});
    if let Some(channel) = filter.channel.filter(|c| !c.is_empty()) {
        body["channel"] = json!(channel);
    }
    if let Some(limit) = filter.limit {
        body["limit"] = json!(limit.clamp(1, MAX_LIMIT));
    }
    if let Some(cursor) = filter.cursor.filter(|c| !c.is_empty()) {
        body["cursor"] = json!(cursor);
    }
    let reply = call(web_api_base, vault, key, LIST, &body)?;
    let rows = reply
        .get("scheduled_messages")
        .and_then(Value::as_array)
        .ok_or_else(|| ProviderError::Decode(format!("{LIST}: no scheduled_messages")))?;
    let messages = rows
        .iter()
        .filter_map(|row| {
            Some(ScheduledMessage {
                scheduled_message_id: row.get("id").and_then(as_text)?,
                channel_id: row.get("channel_id").and_then(Value::as_str)?.to_owned(),
                post_at: row.get("post_at").and_then(as_int)?,
                date_created: row.get("date_created").and_then(as_int),
                text: row
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            })
        })
        .collect();
    let next_cursor = reply
        .pointer("/response_metadata/next_cursor")
        .and_then(Value::as_str)
        .filter(|cursor| !cursor.is_empty())
        .map(str::to_owned);
    Ok(ScheduledPage {
        messages,
        next_cursor,
    })
}

/// Cancel the pending scheduled message `scheduled_message_id` in `channel`.
pub fn delete_scheduled(
    web_api_base: &str,
    vault: &Vault,
    key: &str,
    channel: &str,
    scheduled_message_id: &str,
) -> Result<(), ProviderError> {
    if channel.trim().is_empty() {
        return Err(invalid("No channel to cancel the scheduled message in."));
    }
    if !valid_id(scheduled_message_id) {
        return Err(invalid("That is not a Slack scheduled message ID (Q…)."));
    }
    let body = json!({ "channel": channel, "scheduled_message_id": scheduled_message_id });
    call(web_api_base, vault, key, DELETE, &body).map(|_| ())
}

/// A scheduled message ID as Slack makes them: `Q` and capitals or digits.
pub fn valid_id(id: &str) -> bool {
    id.len() > 1
        && id.len() <= 32
        && id.starts_with('Q')
        && id
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

fn invalid(message: &str) -> ProviderError {
    ProviderError::Api {
        code: "invalid_arguments".into(),
        message: message.into(),
    }
}

/// Input Slack would refuse anyway, caught before the call. `now` is Unix
/// seconds.
pub fn check_schedule(
    channel: &str,
    post_at: i64,
    text: &str,
    now: i64,
) -> Result<(), ProviderError> {
    if channel.trim().is_empty() {
        return Err(invalid("No channel to schedule the message in."));
    }
    if text.trim().is_empty() {
        return Err(ProviderError::Api {
            code: "no_text".into(),
            message: "The message is empty.".into(),
        });
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(ProviderError::Api {
            code: "msg_too_long".into(),
            message: format!("The message is longer than Slack's {MAX_TEXT_CHARS} characters."),
        });
    }
    if post_at <= now {
        return Err(map_error(SCHEDULE, "time_in_past", None));
    }
    if post_at > now + MAX_AHEAD_DAYS * 86_400 {
        return Err(map_error(SCHEDULE, "time_too_far", None));
    }
    Ok(())
}

/// Slack sends some numbers as strings (`post_at`) and some IDs as numbers.
fn as_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn as_int(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

#[derive(Debug, Deserialize)]
struct Failure {
    #[serde(default)]
    error: Option<String>,
}

fn call(
    web_api_base: &str,
    vault: &Vault,
    key: &str,
    method: &str,
    body: &Value,
) -> Result<Value, ProviderError> {
    post(
        web_api_base,
        vault,
        key,
        method,
        body,
        |code, retry_after| map_error(method, code, retry_after),
    )
}

/// One Web API call with the grant under `key`; Slack's reply when `ok`,
/// else its `error` code and `Retry-After` through `refused`.
pub(super) fn post(
    web_api_base: &str,
    vault: &Vault,
    key: &str,
    method: &str,
    body: &Value,
    refused: impl Fn(&str, Option<i64>) -> ProviderError,
) -> Result<Value, ProviderError> {
    let token = access_token(vault, key)?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|err| ProviderError::Network(err.to_string()))?;
    let response = client
        .post(format!("{}/{method}", web_api_base.trim_end_matches('/')))
        .bearer_auth(token)
        .json(body)
        .send()
        // reqwest's error names the URL, never the Authorization header.
        .map_err(|err| ProviderError::Network(format!("{method}: {}", err.without_url())))?;
    let retry_after = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<i64>().ok());
    if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(rate_limited(retry_after));
    }
    let status = response.status();
    let reply: Value = response.json().map_err(|err| {
        ProviderError::Decode(format!("{method}: HTTP {status}: {}", err.without_url()))
    })?;
    if reply.get("ok").and_then(Value::as_bool) != Some(true) {
        let failure: Failure = serde_json::from_value(reply).unwrap_or(Failure { error: None });
        return Err(refused(
            failure.error.as_deref().unwrap_or("unknown_error"),
            retry_after,
        ));
    }
    Ok(reply)
}

/// Slack's `error` code for `method` as a [`ProviderError`] with words for
/// the user. The code stays in the error so callers can match it.
pub fn map_error(method: &str, code: &str, retry_after: Option<i64>) -> ProviderError {
    let api = |message: String| ProviderError::Api {
        code: code.to_owned(),
        message,
    };
    match code {
        "ratelimited" | "rate_limited" => rate_limited(retry_after),
        "invalid_auth" | "not_authed" | "token_revoked" | "account_inactive" => {
            ProviderError::Unauthorized(format!(
                "{method}: {code}. Sign in to this workspace again in Settings → Slack."
            ))
        }
        "missing_scope" if method == LIST => ProviderError::Forbidden(format!(
            "{method}: missing_scope. Slack says this sign-in lacks a scope for listing scheduled messages."
        )),
        "missing_scope" => ProviderError::Forbidden(format!(
            "{method}: missing_scope. Scheduling or cancelling a message needs the `chat:write` user scope."
        )),
        "time_in_past" => api(
            "The time to post is not in the future. If the request waited for approval, ask again with a new time."
                .into(),
        ),
        "time_too_far" => api(format!(
            "Slack only schedules messages up to {MAX_AHEAD_DAYS} days ahead."
        )),
        "invalid_time" => api("Slack does not accept this time to post.".into()),
        "restricted_too_many" => api(
            "Slack allows at most 30 scheduled messages within 5 minutes in one channel.".into(),
        ),
        "invalid_scheduled_message_id" => api(format!(
            "Slack can't cancel this scheduled message: it does not exist (for this user and channel), has already been posted, or is due within {CANCEL_GRACE_SECS} seconds."
        )),
        "channel_not_found" => api("Slack can't find this channel, or you can't see it.".into()),
        "not_in_channel" => api("You are not in this channel.".into()),
        "is_archived" => api("The channel is archived, so nothing can be scheduled in it.".into()),
        "msg_too_long" => api("The message is too long for Slack.".into()),
        "no_text" => api("The message is empty.".into()),
        "invalid_cursor" => api("The page cursor is not valid. Start again without a cursor.".into()),
        "token_expired" => api(
            "The Slack sign-in token expired. Use any Slack action in PR Nexus to refresh it, or sign in again, then retry."
                .into(),
        ),
        other => api(format!("Slack refused the request ({other}).")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    #[test]
    fn the_time_must_be_ahead_and_within_120_days() {
        assert!(check_schedule("C0ACME", NOW + 60, "hi", NOW).is_ok());
        for at in [NOW, NOW - 5] {
            assert!(
                matches!(check_schedule("C0ACME", at, "hi", NOW), Err(ProviderError::Api { code, .. }) if code == "time_in_past")
            );
        }
        let far = NOW + MAX_AHEAD_DAYS * 86_400;
        assert!(check_schedule("C0ACME", far, "hi", NOW).is_ok());
        assert!(
            matches!(check_schedule("C0ACME", far + 1, "hi", NOW), Err(ProviderError::Api { code, .. }) if code == "time_too_far")
        );
    }

    #[test]
    fn empty_and_long_text_are_refused() {
        assert!(
            matches!(check_schedule("C0ACME", NOW + 60, "  ", NOW), Err(ProviderError::Api { code, .. }) if code == "no_text")
        );
        let long = "x".repeat(MAX_TEXT_CHARS + 1);
        assert!(
            matches!(check_schedule("C0ACME", NOW + 60, &long, NOW), Err(ProviderError::Api { code, .. }) if code == "msg_too_long")
        );
        assert!(check_schedule("", NOW + 60, "hi", NOW).is_err());
    }

    #[test]
    fn scheduled_ids_look_like_slacks() {
        assert!(valid_id("Q0ACME0001"));
        assert!(!valid_id("Q"));
        assert!(!valid_id("1298393284"));
        assert!(!valid_id("q123"));
        assert!(!valid_id("Q12 3"));
    }

    #[test]
    fn missing_scope_names_chat_write_except_for_the_list() {
        for method in [SCHEDULE, DELETE] {
            let err = map_error(method, "missing_scope", None);
            assert!(
                matches!(&err, ProviderError::Forbidden(m) if m.contains("missing_scope") && m.contains("`chat:write`")),
                "{err:?}"
            );
        }
        let err = map_error(LIST, "missing_scope", None);
        assert!(
            matches!(&err, ProviderError::Forbidden(m) if m.contains("missing_scope")),
            "{err:?}"
        );
    }

    #[test]
    fn the_codes_the_user_can_act_on_have_words() {
        for (method, code, words) in [
            (SCHEDULE, "time_in_past", "ask again"),
            (SCHEDULE, "time_too_far", "120 days"),
            (SCHEDULE, "restricted_too_many", "30 scheduled"),
            (DELETE, "invalid_scheduled_message_id", "60 seconds"),
            (LIST, "invalid_cursor", "cursor"),
        ] {
            match map_error(method, code, None) {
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
        assert!(matches!(
            map_error(SCHEDULE, "token_revoked", None),
            ProviderError::Unauthorized(_)
        ));
    }
}
