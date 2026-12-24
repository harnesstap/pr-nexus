//! Who answers a Slack tool for one workspace: the official Slack MCP
//! server through that workspace's own session, or demo fixtures.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use pr_nexus_core::domain::Account;
use pr_nexus_core::error::ProviderError;
use pr_nexus_providers::slack_mcp::schema::ToolImage;
use pr_nexus_providers::slack_mcp::{self, RmcpSession, ToolCaller};
use rmcp::model::JsonObject;

use crate::error::AppError;
use crate::slack::lock;
use crate::state::AppState;

/// A workspace the user exposed to agents in Settings → Agents.
#[derive(Debug, Clone)]
pub struct Exposed {
    pub account: Account,
    pub team_id: String,
    pub domain: String,
    pub name: String,
    pub user_name: String,
    pub signed_in: bool,
    /// The Grid org, when the session belongs to one.
    pub enterprise_id: Option<String>,
    /// Requested scopes the grant lacks; signing in again adds them.
    pub scopes_missing: Vec<String>,
}

impl Exposed {
    /// What qualifies this workspace's IDs (see [`super::ids`]).
    pub fn qualifier(&self) -> &str {
        self.enterprise_id.as_deref().unwrap_or(&self.team_id)
    }
}

/// The session behind one workspace. Tests and the demo swap it.
pub trait Upstream: Send + Sync {
    fn caller(&self, state: &AppState, ws: &Exposed) -> Result<Arc<dyn ToolCaller>, AppError>;
    /// The Grid org of the workspace's token, if any.
    fn enterprise(&self, state: &AppState, account: &Account) -> Option<String>;
    /// The scopes the grant lists; `None` when unknown.
    fn granted_scopes(&self, state: &AppState, account: &Account) -> Option<Vec<String>>;
    /// Who answers the tools in [`super::sends::web_api_tool`]: an edit,
    /// the scheduled-message tools and a reaction removal. Slack's MCP server
    /// has no tool to edit, to list or cancel a scheduled message or to
    /// remove a reaction, so the official upstream
    /// answers them with the Web API; fixtures and tests answer them like
    /// any other tool.
    fn web_api(&self, state: &AppState, ws: &Exposed) -> Result<Arc<dyn ToolCaller>, AppError> {
        self.caller(state, ws)
    }
}

/// The official Slack MCP server, one session per account.
#[derive(Default)]
pub struct Official {
    sessions: Mutex<HashMap<i64, Arc<dyn ToolCaller>>>,
}

impl Upstream for Official {
    fn caller(&self, state: &AppState, ws: &Exposed) -> Result<Arc<dyn ToolCaller>, AppError> {
        if let Some(caller) = lock(&self.sessions).get(&ws.account.id.0) {
            return Ok(caller.clone());
        }
        let config = crate::slack::session_config(state, &ws.account)?;
        let caller: Arc<dyn ToolCaller> = Arc::new(RmcpSession::new(config, state.vault.clone())?);
        lock(&self.sessions).insert(ws.account.id.0, caller.clone());
        Ok(caller)
    }

    fn enterprise(&self, state: &AppState, account: &Account) -> Option<String> {
        let key = account.keychain_key.clone()?;
        let handle = tokio::runtime::Handle::try_current().ok()?;
        handle.block_on(slack_mcp::enterprise_id(
            slack_mcp::SLACK_WEB_API,
            state.vault.clone(),
            &key,
        ))
    }

    fn granted_scopes(&self, state: &AppState, account: &Account) -> Option<Vec<String>> {
        crate::slack::granted_scopes(state, account)
    }

    fn web_api(&self, state: &AppState, ws: &Exposed) -> Result<Arc<dyn ToolCaller>, AppError> {
        Ok(Arc::new(WebApi {
            vault: state.vault.clone(),
            demo: state.demo,
            account: ws.account.clone(),
        }))
    }
}

/// Answers an edit, the scheduled-message tools, a reaction removal and a
/// canvas edit with the Web API (§7.11): `chat.update`, `chat.scheduleMessage`,
/// `chat.scheduledMessages.list`, `chat.deleteScheduledMessage`,
/// `reactions.remove` and `canvases.edit`, because Slack's MCP server cannot
/// edit a message, list or cancel a scheduled one, or remove a reaction.
struct WebApi {
    vault: Arc<pr_nexus_providers::vault::Vault>,
    demo: bool,
    account: Account,
}

impl WebApi {
    fn key(&self) -> &str {
        self.account.keychain_key.as_deref().unwrap_or_default()
    }
}

impl ToolCaller for WebApi {
    fn call(
        &self,
        tool: &str,
        arguments: JsonObject,
    ) -> Result<slack_mcp::schema::ToolOutput, ProviderError> {
        use super::sends::{
            DELETE_SCHEDULED, LIST_SCHEDULED, REMOVE_REACTION, SCHEDULE_MESSAGE, UPDATE_CANVAS,
            UPDATE_MESSAGE,
        };
        use pr_nexus_providers::slack_mcp::{chat_schedule, reactions};
        let text = |key: &str| {
            arguments
                .get(key)
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
        };
        let reply = |value: serde_json::Value| slack_mcp::schema::ToolOutput {
            text: value.to_string(),
            ..Default::default()
        };
        match tool {
            UPDATE_MESSAGE => {
                let updated = crate::slack_edit::update_message(
                    &self.vault,
                    self.demo,
                    &self.account,
                    text("channel_id"),
                    text("message_ts"),
                    text("text"),
                )?;
                Ok(reply(serde_json::json!({
                    "ok": true,
                    "channel": updated.channel,
                    "ts": updated.ts,
                    "text": updated.text,
                })))
            }
            SCHEDULE_MESSAGE => {
                let scheduled = chat_schedule::schedule_message(
                    slack_mcp::SLACK_WEB_API,
                    &self.vault,
                    self.key(),
                    text("channel_id"),
                    arguments
                        .get("post_at")
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or_default(),
                    text("message"),
                    Some(text("thread_ts")),
                    arguments
                        .get("reply_broadcast")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                )?;
                Ok(reply(serde_json::json!({
                    "result": super::scheduled::scheduled_sentence(
                        &scheduled.channel,
                        &scheduled.scheduled_message_id,
                        scheduled.post_at,
                    ),
                })))
            }
            LIST_SCHEDULED => {
                let page = chat_schedule::list_scheduled(
                    slack_mcp::SLACK_WEB_API,
                    &self.vault,
                    self.key(),
                    &chat_schedule::ListFilter {
                        channel: Some(text("channel_id")),
                        limit: arguments
                            .get("limit")
                            .and_then(serde_json::Value::as_u64)
                            .and_then(|limit| u32::try_from(limit).ok()),
                        cursor: Some(text("cursor")),
                    },
                )?;
                Ok(reply(serde_json::json!({
                    "scheduled_messages": page.messages,
                    "next_cursor": page.next_cursor,
                })))
            }
            DELETE_SCHEDULED => {
                chat_schedule::delete_scheduled(
                    slack_mcp::SLACK_WEB_API,
                    &self.vault,
                    self.key(),
                    text("channel_id"),
                    text("scheduled_message_id"),
                )?;
                Ok(reply(serde_json::json!({
                    "result": super::scheduled::cancelled_sentence(
                        text("channel_id"),
                        text("scheduled_message_id"),
                    ),
                })))
            }
            REMOVE_REACTION => {
                let removed = reactions::remove_reaction(
                    slack_mcp::SLACK_WEB_API,
                    &self.vault,
                    self.key(),
                    text("channel_id"),
                    text("message_ts"),
                    text("emoji"),
                )?;
                Ok(reply(
                    serde_json::json!({ "result": removed_sentence(removed) }),
                ))
            }
            UPDATE_CANVAS => {
                use pr_nexus_providers::slack_mcp::canvases_edit::{self, Change};
                let optional = |key: &str| {
                    arguments
                        .get(key)
                        .and_then(serde_json::Value::as_str)
                        .filter(|value| !value.is_empty())
                };
                let edited = canvases_edit::edit_canvas(
                    slack_mcp::SLACK_WEB_API,
                    &self.vault,
                    self.key(),
                    text("canvas_id"),
                    &Change {
                        operation: text("operation"),
                        section_id: optional("section_id"),
                        content: optional("content"),
                        title: optional("title"),
                    },
                )?;
                Ok(reply(edited))
            }
            other => Err(ProviderError::Unsupported(format!(
                "{other} is not answered by the Web API"
            ))),
        }
    }
}

/// What the agent reads after a reaction removal; `removed` is false when
/// Slack had none of the user's to remove.
pub(super) fn removed_sentence(removed: bool) -> &'static str {
    if removed {
        "Reaction removed."
    } else {
        "The user has no such reaction on this message, so there was nothing to remove."
    }
}

/// Requests per minute Slack allows a tool, per user and workspace.
pub fn per_minute(tool: &str) -> usize {
    match tool {
        "slack_search_users" | "slack_search_channels" | "slack_list_user_channels" => 20,
        // Slack documents "special" limits for message search; stay well under.
        "slack_search_public" | "slack_search_public_and_private" => 20,
        // Tier 2.
        "slack_search_emojis" | "slack_read_list" => 20,
        // Tier 3.
        "slack_get_reactions" | "slack_read_canvas" => 50,
        "slack_read_channel" | "slack_read_thread" => 50,
        "slack_schedule_message" | "slack_add_reaction" => 50,
        // `chat.update`, `chat.scheduledMessages.list`,
        // `chat.deleteScheduledMessage` and `canvases.edit` are Tier 3.
        "slack_update_message" | "slack_list_scheduled_messages" | "slack_update_canvas" => 50,
        "slack_delete_scheduled_message" => 50,
        // Slack documents "special" limits for sends; one a second at most.
        "slack_send_message" | "slack_send_message_draft" => 20,
        // `canvases.create` and `reactions.remove` are Tier 2.
        "slack_create_canvas" | "slack_remove_reaction" => 20,
        _ => 100,
    }
}

/// Shared state of the Slack tools for one app run.
pub struct SlackProxy {
    upstream: RwLock<Option<Arc<dyn Upstream>>>,
    official: Arc<Official>,
    enterprises: Mutex<HashMap<i64, Option<String>>>,
    calls: Mutex<HashMap<(i64, String), VecDeque<Instant>>>,
    /// Workspaces (qualifiers) each MCP session has read from.
    reads: Mutex<HashMap<String, BTreeSet<String>>>,
    /// Slack writes agents asked for (see [`super::sends`]).
    pub(crate) proposals: Mutex<super::sends::Proposals>,
    /// Held `2026-07-28` calls waiting for the user's answer in the agent.
    pub(crate) confirmations: Mutex<super::confirm::PendingConfirmations>,
    /// Signs page cursors; new on every run, so old cursors expire.
    pub(crate) key: [u8; 32],
}

impl Default for SlackProxy {
    fn default() -> Self {
        Self {
            upstream: RwLock::new(None),
            official: Arc::default(),
            enterprises: Mutex::default(),
            calls: Mutex::default(),
            reads: Mutex::default(),
            proposals: Mutex::default(),
            confirmations: Mutex::default(),
            key: rand::random(),
        }
    }
}

impl SlackProxy {
    /// Forgets every session, cached answer and pending proposal: they
    /// belong to the profile being left (§8.4).
    pub fn clear(&self) {
        lock(&self.official.sessions).clear();
        lock(&self.enterprises).clear();
        lock(&self.calls).clear();
        lock(&self.reads).clear();
        {
            let mut confirmations = lock(&self.confirmations);
            confirmations.items.clear();
            confirmations.order.clear();
        }
        lock(&self.proposals).clear();
    }

    /// Answer every workspace from `upstream` instead (tests).
    pub fn set_upstream(&self, upstream: Arc<dyn Upstream>) {
        *self.upstream.write().expect("upstream lock") = Some(upstream);
        lock(&self.enterprises).clear();
    }

    fn upstream(&self, state: &AppState) -> Arc<dyn Upstream> {
        if let Some(upstream) = self.upstream.read().expect("upstream lock").clone() {
            return upstream;
        }
        if state.demo {
            return Arc::new(super::fixtures::Fixtures);
        }
        self.official.clone()
    }

    pub fn enterprise(&self, state: &AppState, account: &Account) -> Option<String> {
        if let Some(known) = lock(&self.enterprises).get(&account.id.0) {
            return known.clone();
        }
        let found = self.upstream(state).enterprise(state, account);
        lock(&self.enterprises).insert(account.id.0, found.clone());
        found
    }

    /// Requested scopes `account`'s grant lacks (empty when unknown).
    pub fn scopes_missing(&self, state: &AppState, account: &Account) -> Vec<String> {
        self.upstream(state)
            .granted_scopes(state, account)
            .map(|granted| slack_mcp::missing_scopes(&granted))
            .unwrap_or_default()
    }

    /// Sessions remembered at most; past it, one is forgotten per new one.
    const SESSIONS_KEPT: usize = 1024;

    /// `session` got Slack content from the workspace `qualifier`.
    pub fn note_read(&self, session: Option<&str>, qualifier: &str) {
        // A stateless caller has no session to tie later writes to, so its
        // reads are not recorded; `prior_reads` holds its allowlist writes.
        let Some(session) = session else {
            return;
        };
        let mut reads = lock(&self.reads);
        let key = session.to_owned();
        if !reads.contains_key(&key)
            && reads.len() >= Self::SESSIONS_KEPT
            && let Some(any) = reads.keys().next().cloned()
        {
            reads.remove(&any);
        }
        reads.entry(key).or_default().insert(qualifier.to_owned());
    }

    /// Workspaces other than `qualifier` that `session` has read from.
    pub fn read_elsewhere(&self, session: Option<&str>, qualifier: &str) -> Vec<String> {
        let Some(session) = session else {
            return Vec::new();
        };
        lock(&self.reads)
            .get(session)
            .map(|read| read.iter().filter(|q| *q != qualifier).cloned().collect())
            .unwrap_or_default()
    }

    /// Workspaces other than `qualifier` that this caller may have read.
    ///
    /// With a session, the workspaces that session read. Without one (a
    /// stateless `2026-07-28` caller), PR Nexus cannot tell callers apart, so
    /// every other exposed workspace counts: an allowlist write then waits
    /// for the user whenever content from another workspace could be in play.
    /// Callers never share read state.
    pub fn prior_reads(
        &self,
        state: &AppState,
        session: Option<&str>,
        qualifier: &str,
    ) -> Vec<String> {
        if session.is_some() {
            return self.read_elsewhere(session, qualifier);
        }
        match super::tools::exposed(state) {
            Ok((all, _)) => all
                .iter()
                .filter(|ws| ws.qualifier() != qualifier)
                .map(|ws| ws.domain.clone())
                .collect(),
            // Unknown exposure: assume another workspace may have been read.
            Err(_) => vec!["another workspace".to_owned()],
        }
    }

    /// Take one call of `tool`'s per-minute budget, or say when one frees up.
    fn take(&self, account: i64, tool: &str) -> Result<(), Duration> {
        let now = Instant::now();
        let window = Duration::from_secs(60);
        let mut calls = lock(&self.calls);
        let recent = calls.entry((account, tool.to_owned())).or_default();
        while recent
            .front()
            .is_some_and(|at| now.duration_since(*at) >= window)
        {
            recent.pop_front();
        }
        if recent.len() >= per_minute(tool) {
            let oldest = *recent.front().expect("full window");
            return Err(window.saturating_sub(now.duration_since(oldest)));
        }
        recent.push_back(now);
        Ok(())
    }

    /// Call `tool` on one workspace. Error replies become errors.
    pub fn call(
        &self,
        state: &AppState,
        ws: &Exposed,
        tool: &str,
        arguments: JsonObject,
    ) -> Result<Reply, AppError> {
        if !ws.signed_in {
            return Err(AppError::new(
                "unauthorized",
                "This workspace needs signing in again in PR Nexus (Settings → Slack).",
            ));
        }
        crate::slack::ensure_enabled(state, &ws.account)?;
        if let Err(wait) = self.take(ws.account.id.0, tool) {
            let mut err = AppError::new(
                "rate_limited",
                "PR Nexus paused this call to stay under Slack's rate limit.",
            );
            err.retry_at = Some((chrono::Utc::now() + wait).to_rfc3339());
            return Err(err);
        }
        let upstream = self.upstream(state);
        let caller = if super::sends::web_api_tool(tool) {
            upstream.web_api(state, ws)?
        } else {
            upstream.caller(state, ws)?
        };
        let output = caller.call(tool, arguments).map_err(|err| {
            if matches!(err, ProviderError::Unauthorized(_)) {
                crate::slack::mark_rejected(state, ws.account.id.0);
                lock(&self.official.sessions).remove(&ws.account.id.0);
            }
            // Slack's wording for a rate limit, not GitHub's.
            crate::slack::slack_error(pr_nexus_core::error::CoreError::Provider(err))
        })?;
        if output.is_error {
            return Err(slack_mcp::schema::map_error(tool, &output.text, None).into());
        }
        Ok(Reply {
            text: output.text,
            images: output.images,
        })
    }
}

/// One workspace's answer: its text, and any pictures (unchecked; see
/// [`crate::mcp::images`]).
#[derive(Debug)]
pub struct Reply {
    pub text: String,
    pub images: Vec<ToolImage>,
}
