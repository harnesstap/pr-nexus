//! Editing a canvas with the Web API `canvases.edit`.
//!
//! A direct Web API call like `chat.update` ([`super::chat_update`]): the
//! agent tool `slack_update_canvas` (SPEC §10.1.3) uses it so the one
//! `changes` entry Slack takes is built here, with a stable shape. It uses
//! the user token the MCP session uses and the `canvases:write` user scope
//! the sign-in already asks for to create canvases. The token is never
//! logged or put in an error.

use pr_nexus_core::error::ProviderError;
use serde_json::{Value, json};

use super::chat_schedule::post;
use super::chat_update::rate_limited;
use crate::vault::Vault;

/// The Web API method this module calls.
pub const METHOD: &str = "canvases.edit";

/// Slack's limit on a canvas, 1 MiB of content.
pub const MAX_CONTENT_BYTES: usize = 1024 * 1024;

/// The operations `canvases.edit` documents.
pub const OPERATIONS: [&str; 7] = [
    "insert_after",
    "insert_before",
    "insert_at_start",
    "insert_at_end",
    "replace",
    "delete",
    "rename",
];

/// One change to canvas `canvas_id` (bare `F…` ID).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change<'a> {
    pub operation: &'a str,
    /// The section to insert next to, replace or delete. `None` with
    /// `replace` replaces the whole canvas.
    pub section_id: Option<&'a str>,
    /// Canvas-flavored Markdown, for every operation but `delete` and `rename`.
    pub content: Option<&'a str>,
    /// The new title, for `rename`.
    pub title: Option<&'a str>,
}

/// The `changes` entry Slack gets for `change`.
pub fn change_body(change: &Change<'_>) -> Value {
    let mut entry = serde_json::Map::new();
    entry.insert("operation".into(), json!(change.operation));
    if let Some(section) = change.section_id {
        entry.insert("section_id".into(), json!(section));
    }
    if change.operation == "rename" {
        if let Some(title) = change.title {
            entry.insert(
                "title_content".into(),
                json!({ "type": "markdown", "markdown": title }),
            );
        }
    } else if let Some(content) = change.content {
        entry.insert(
            "document_content".into(),
            json!({ "type": "markdown", "markdown": content }),
        );
    }
    Value::Object(entry)
}

/// Apply `change` to `canvas_id` as the user whose grant is stored under
/// `key`; Slack's reply (`{"ok": true}`). `web_api_base` is
/// [`super::SLACK_WEB_API`] outside tests. Blocking: call it off the async
/// runtime, like the other Slack calls.
pub fn edit_canvas(
    web_api_base: &str,
    vault: &Vault,
    key: &str,
    canvas_id: &str,
    change: &Change<'_>,
) -> Result<Value, ProviderError> {
    let body = json!({ "canvas_id": canvas_id, "changes": [change_body(change)] });
    post(web_api_base, vault, key, METHOD, &body, map_error)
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
            "{METHOD}: missing_scope. Editing a canvas needs the `canvases:write` user scope."
        )),
        "canvas_not_found" => api("Slack can't find this canvas. It may have been deleted."),
        "canvas_editing_failed" => api(
            "Slack could not apply this change to the canvas. Check the content and the section ID (slack_read_canvas lists them).",
        ),
        "cant_edit_canvas" | "access_denied" | "not_allowed" => {
            api("You don't have permission to edit this canvas.")
        }
        "invalid_arguments" | "invalid_args" => api(
            "Slack rejected the change. Check the operation, the section ID (slack_read_canvas lists them) and the content.",
        ),
        "section_not_found" | "invalid_section_id" => api(
            "Slack can't find this section in the canvas. slack_read_canvas lists its section IDs.",
        ),
        "free_team_not_allowed" | "not_allowed_token_type" | "paid_teams_only" => {
            api("Canvases are not available on this workspace's Slack plan.")
        }
        "token_expired" => api(
            "The Slack sign-in token expired. Use any Slack action in PR Nexus to refresh it, or sign in again, then retry.",
        ),
        other => api(&format!("Slack refused the canvas edit ({other}).")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_operation_builds_its_change() {
        let insert = change_body(&Change {
            operation: "insert_after",
            section_id: Some("temp:C:abc123"),
            content: Some("## Next"),
            title: None,
        });
        assert_eq!(
            insert,
            json!({
                "operation": "insert_after",
                "section_id": "temp:C:abc123",
                "document_content": { "type": "markdown", "markdown": "## Next" },
            })
        );
        let whole = change_body(&Change {
            operation: "replace",
            section_id: None,
            content: Some("# New"),
            title: None,
        });
        assert_eq!(
            whole,
            json!({
                "operation": "replace",
                "document_content": { "type": "markdown", "markdown": "# New" },
            })
        );
        let delete = change_body(&Change {
            operation: "delete",
            section_id: Some("temp:C:abc123"),
            content: None,
            title: None,
        });
        assert_eq!(
            delete,
            json!({ "operation": "delete", "section_id": "temp:C:abc123" })
        );
        let rename = change_body(&Change {
            operation: "rename",
            section_id: None,
            content: None,
            title: Some("Review rota"),
        });
        assert_eq!(
            rename,
            json!({
                "operation": "rename",
                "title_content": { "type": "markdown", "markdown": "Review rota" },
            })
        );
    }

    #[test]
    fn the_codes_the_user_can_act_on_have_words() {
        for (code, words) in [
            ("canvas_not_found", "may have been deleted"),
            ("canvas_editing_failed", "section ID"),
            ("cant_edit_canvas", "permission"),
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
        let err = map_error("missing_scope", None);
        assert!(
            matches!(&err, ProviderError::Forbidden(message) if message.contains("canvases:write")),
            "{err:?}"
        );
    }
}
