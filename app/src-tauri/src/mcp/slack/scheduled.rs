//! Scheduled Slack messages for agents (SPEC §10.1.2, §10.1.3, §7.11).
//!
//! `slack_schedule_message` and `slack_delete_scheduled_message` are send
//! tools in [`super::sends`]; this module holds what they share with the
//! read tool `slack_list_scheduled_messages`: the `post_at` argument and
//! the words of the replies. All three are answered by the Web API
//! (`chat.scheduleMessage`, `chat.deleteScheduledMessage`,
//! `chat.scheduledMessages.list`) with the workspace's own sign-in, because
//! Slack's MCP server can schedule a message but cannot list or cancel one.

use chrono::{DateTime, SecondsFormat, Utc};
use pr_nexus_providers::slack_mcp::chat_schedule::{MAX_AHEAD_DAYS, MAX_LIMIT};
use rmcp::handler::server::common::schema_for_type;
use rmcp::model::JsonObject;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::sends::{LIST_SCHEDULED, channel_in, target};
use super::tools::{validation, workspace_ref};
use crate::error::AppError;
use crate::mcp::config::Capability;
use crate::mcp::tools::{ToolSpec, parse};
use crate::state::AppState;

/// When a message posts: Unix seconds, or an ISO 8601 datetime that says its
/// time zone.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum PostAt {
    Unix(i64),
    Text(String),
}

/// `post_at` as Unix seconds, checked to lie after `now` and at most
/// [`MAX_AHEAD_DAYS`] days ahead. A datetime without a time zone is
/// refused: which hour it means would be a guess.
pub fn post_at_seconds(post_at: &PostAt, now: i64) -> Result<i64, AppError> {
    let seconds = match post_at {
        PostAt::Unix(seconds) => *seconds,
        PostAt::Text(text) => {
            let text = text.trim();
            if let Ok(seconds) = text.parse::<i64>() {
                seconds
            } else {
                DateTime::parse_from_rfc3339(text)
                    .map_err(|_| {
                        validation(
                            "post_at must be Unix seconds, or an ISO 8601 datetime with a time zone \
                             such as 2026-12-10T09:00:00-10:00 (or Z for UTC)",
                        )
                    })?
                    .timestamp()
            }
        }
    };
    if seconds <= now {
        return Err(validation(
            "post_at must be in the future; this time has already passed",
        ));
    }
    if seconds > now + MAX_AHEAD_DAYS * 86_400 {
        return Err(validation(format!(
            "post_at must be at most {MAX_AHEAD_DAYS} days ahead (Slack's limit)"
        )));
    }
    Ok(seconds)
}

fn iso(seconds: i64) -> String {
    DateTime::<Utc>::from_timestamp(seconds, 0)
        .map(|time| time.to_rfc3339_opts(SecondsFormat::Secs, true))
        .unwrap_or_else(|| seconds.to_string())
}

/// What the agent reads after a message was scheduled. Channel IDs sit in
/// `<#…>`, where the proxy qualifies them like Slack's own replies.
pub fn scheduled_sentence(channel: &str, id: &str, post_at: i64) -> String {
    format!(
        "Message scheduled in <#{channel}> for {} ({post_at}). Scheduled message ID: {id}\n",
        iso(post_at)
    )
}

/// What the agent reads after a scheduled message was cancelled.
pub fn cancelled_sentence(channel: &str, id: &str) -> String {
    format!("Scheduled message {id} in <#{channel}> was cancelled.\n")
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListScheduledArgs {
    /// Workspace to list (required).
    pub workspace: String,
    /// Only this channel's scheduled messages; qualified IDs must be this
    /// workspace's.
    #[serde(default)]
    pub channel_id: Option<String>,
    /// Messages per page, 1 to 100.
    #[serde(default)]
    #[schemars(range(min = 1, max = 100))]
    pub limit: Option<u32>,
    /// `next_cursor` of the previous page.
    #[serde(default)]
    pub cursor: Option<String>,
}

pub fn list_tool() -> ToolSpec {
    ToolSpec {
        name: LIST_SCHEDULED,
        title: "List scheduled Slack messages",
        description: "The user's pending scheduled Slack messages in one workspace, with `scheduled_message_id` \
            (`Q…`, for slack_delete_scheduled_message), `channel_id`, `post_at` (Unix seconds) with \
            `post_at_iso`, and `text`. Name the workspace in `workspace`; narrow with `channel_id`; page \
            with `next_cursor`. Slack lists only messages scheduled through its API with the user's \
            PR Nexus sign-in, such as by slack_schedule_message: messages scheduled in the Slack app \
            are not listed. PR Nexus calls Slack's chat.scheduledMessages.list.",
        capability: Capability::SlackReads,
        destructive: false,
        idempotent: true,
        input_schema: schema_for_type::<ListScheduledArgs>,
        handler: list,
    }
}

fn list(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let args: ListScheduledArgs = parse(arguments)?;
    if args
        .limit
        .is_some_and(|limit| !(1..=MAX_LIMIT).contains(&limit))
    {
        return Err(validation(format!("limit must be 1 to {MAX_LIMIT}")));
    }
    let ws = target(state, &args.workspace)?;
    let mut upstream = JsonObject::new();
    if let Some(channel) = args.channel_id.as_deref().filter(|c| !c.trim().is_empty()) {
        upstream.insert("channel_id".into(), json!(channel_in(&ws, channel)?));
    }
    if let Some(limit) = args.limit {
        upstream.insert("limit".into(), json!(limit));
    }
    if let Some(cursor) = args.cursor.as_deref().filter(|c| !c.trim().is_empty()) {
        upstream.insert("cursor".into(), json!(cursor.trim()));
    }
    let reply = state
        .slack_proxy
        .call(state, &ws, LIST_SCHEDULED, upstream)?;
    state
        .slack_proxy
        .note_read(super::session::current().session.as_deref(), ws.qualifier());
    let body: Value = serde_json::from_str(&reply.text)
        .map_err(|_| AppError::new("api", "Slack's list of scheduled messages was not readable"))?;
    let rows = body["scheduled_messages"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let messages: Vec<Value> = rows
        .iter()
        .map(|row| {
            let post_at = row["post_at"].as_i64().unwrap_or_default();
            json!({
                "scheduled_message_id": row["scheduled_message_id"],
                "channel_id": format!(
                    "{}/{}",
                    ws.qualifier(),
                    row["channel_id"].as_str().unwrap_or_default()
                ),
                "post_at": post_at,
                "post_at_iso": iso(post_at),
                "date_created": row["date_created"],
                "text": row["text"],
            })
        })
        .collect();
    Ok(json!({
        "workspace": workspace_ref(&ws),
        "scheduled_messages": messages,
        "next_cursor": body["next_cursor"],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn at(text: &str) -> PostAt {
        PostAt::Text(text.to_owned())
    }

    #[test]
    fn unix_seconds_as_a_number_or_a_string() {
        assert_eq!(
            post_at_seconds(&PostAt::Unix(NOW + 600), NOW).unwrap(),
            NOW + 600
        );
        assert_eq!(
            post_at_seconds(&at(&format!(" {} ", NOW + 600)), NOW).unwrap(),
            NOW + 600
        );
    }

    #[test]
    fn iso_datetimes_need_their_time_zone() {
        // 2027-01-15T19:00:00Z is after NOW (2027-01-15T08:00:00Z).
        let utc = post_at_seconds(&at("2027-01-15T19:00:00Z"), NOW).unwrap();
        let tahiti = post_at_seconds(&at("2027-01-15T09:00:00-10:00"), NOW).unwrap();
        assert_eq!(utc, tahiti);
        let err = post_at_seconds(&at("2027-01-15T19:00:00"), NOW).unwrap_err();
        assert_eq!(err.kind, "validation");
        assert!(err.message.contains("time zone"), "{}", err.message);
        assert!(post_at_seconds(&at("tomorrow"), NOW).is_err());
    }

    #[test]
    fn the_time_must_be_ahead_and_at_most_120_days_out() {
        for past in [NOW, NOW - 1, NOW - 86_400] {
            let err = post_at_seconds(&PostAt::Unix(past), NOW).unwrap_err();
            assert!(err.message.contains("future"), "{}", err.message);
        }
        let far = NOW + MAX_AHEAD_DAYS * 86_400;
        assert!(post_at_seconds(&PostAt::Unix(far), NOW).is_ok());
        let err = post_at_seconds(&PostAt::Unix(far + 1), NOW).unwrap_err();
        assert!(err.message.contains("120 days"), "{}", err.message);
        // Milliseconds are far past the limit, not a valid time.
        assert!(post_at_seconds(&PostAt::Unix(NOW * 1000), NOW).is_err());
    }

    #[test]
    fn the_replies_name_the_id_and_the_time() {
        let sentence = scheduled_sentence("C0ACME0001", "Q0ACME0001", NOW + 3600);
        assert!(sentence.contains("<#C0ACME0001>"), "{sentence}");
        assert!(
            sentence.contains("Scheduled message ID: Q0ACME0001"),
            "{sentence}"
        );
        assert!(sentence.contains("2027-01-15T09:00:00Z"), "{sentence}");
        let gone = cancelled_sentence("C0ACME0001", "Q0ACME0001");
        assert!(
            gone.contains("Q0ACME0001") && gone.contains("cancelled"),
            "{gone}"
        );
    }
}
