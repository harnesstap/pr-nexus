//! Taking back the user's own emoji reaction with the Web API
//! `reactions.remove` (§7.11).
//!
//! A direct Web API call like `chat.update` ([`super::chat_update`]): Slack's
//! MCP server can add a reaction but has no tool to remove one. It uses the
//! user token the MCP session uses and the `reactions:write` user scope the
//! sign-in already asks for. Slack only removes a reaction its author asks to
//! remove, so nobody else's reaction can go. The token is never logged or put
//! in an error.

use pr_nexus_core::error::ProviderError;
use serde_json::json;

use super::chat_schedule::post;
use super::chat_update::rate_limited;
use crate::vault::Vault;

/// The Web API method this module calls.
pub const METHOD: &str = "reactions.remove";

/// Remove the `emoji` reaction the user whose grant is stored under `key`
/// put on message `ts` in `channel`. `false` when there was none of theirs
/// (`no_reaction`), so asking twice is harmless. `web_api_base` is
/// [`super::SLACK_WEB_API`] outside tests. Blocking: call it off the async
/// runtime, like the other Slack calls.
pub fn remove_reaction(
    web_api_base: &str,
    vault: &Vault,
    key: &str,
    channel: &str,
    ts: &str,
    emoji: &str,
) -> Result<bool, ProviderError> {
    // `:eyes:` must not read as a reaction that is not there.
    let name = emoji.trim().trim_matches(':');
    let body = json!({ "channel": channel, "timestamp": ts, "name": name });
    match post(web_api_base, vault, key, METHOD, &body, map_error) {
        Ok(_) => Ok(true),
        Err(ProviderError::Api { code, .. }) if code == "no_reaction" => Ok(false),
        Err(err) => Err(err),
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
            "{METHOD}: missing_scope. Removing a reaction needs the `reactions:write` user scope."
        )),
        "message_not_found" => api("Slack can't find this message. It may have been deleted."),
        "bad_timestamp" => api("Slack does not accept this message timestamp."),
        "invalid_name" => api("Slack does not know this emoji name."),
        "channel_not_found" => api("Slack can't find this channel, or you can't see it."),
        "thread_locked" => api("The thread is locked, so its reactions can't be changed."),
        "token_expired" => api(
            "The Slack sign-in token expired. Use any Slack action in PR Nexus to refresh it, or sign in again, then retry.",
        ),
        other => api(&format!("Slack refused to remove the reaction ({other}).")),
    }
}
