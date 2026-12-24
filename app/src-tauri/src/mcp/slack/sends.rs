//! Slack writes agents ask for: send, schedule, cancel a scheduled message,
//! draft, react, take a reaction back, create a canvas, edit a message or a
//! canvas (SPEC §10.1.3).
//!
//! Each call names its workspace and becomes a [`Proposal`]. Whether it
//! waits for the user follows [`SlackSendMode`]: `approve_all` holds every
//! write; `automatic` sends every write at once; `allowlist` sends at once
//! only when the channel is on the auto-send list and the session has read
//! no other workspace, so content read in one workspace cannot be carried
//! to another unseen. A canvas has no channel to match the list, so in
//! `allowlist` mode it always waits. A held proposal is approved or rejected in Settings
//! → Agents, and only then does PR Nexus call Slack.
//! Slack's reply comes back as Slack sent it.

use std::collections::VecDeque;

use chrono::Utc;
use pr_nexus_providers::slack_mcp::chat_schedule;
use rmcp::handler::server::common::schema_for_type;
use rmcp::model::JsonObject;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::elicit::{self, Outcome};
use super::ids;
use super::scheduled::{PostAt, post_at_seconds};
use super::session;
use super::tools::{exposed, matches, run, validation, workspace_ref};
use super::upstream::Exposed;
use crate::error::AppError;
use crate::mcp::config::{self, Capability, SlackSendMode};
use crate::mcp::tools::{ToolSpec, parse};
use crate::slack::lock;
use crate::state::AppState;

/// Proposals kept, newest last; the oldest go first.
pub const KEPT: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Pending,
    Sent,
    Failed,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "reason")]
pub enum Held {
    /// The user approves every write (`approve_all` mode).
    ApproveAll,
    /// The channel is not on the auto-send list.
    NotListed,
    /// The write has no channel to match the auto-send list (a canvas).
    NoChannel,
    /// The session read these other workspaces first.
    ReadOtherWorkspace { workspaces: Vec<String> },
}

#[derive(Debug, Clone, Serialize)]
pub struct Proposal {
    pub id: u64,
    /// The `proposal_id` agents get: 128 random bits in hex, so no caller can
    /// guess another caller's proposal. The UI keeps the sequential `id`.
    pub token: String,
    pub created_at: String,
    pub client: Option<String>,
    /// The official tool PR Nexus calls once approved.
    pub tool: String,
    pub workspace: Value,
    /// Qualified (`<qualifier>/C…`); `None` for a write that targets no
    /// channel (a canvas).
    pub channel_id: Option<String>,
    /// What Slack receives, bare IDs.
    pub arguments: JsonObject,
    pub status: Status,
    /// Why it waited for approval; `None` when it went out by itself.
    pub held: Option<Held>,
    pub auto_sent: bool,
    /// Slack's reply, IDs qualified, otherwise as Slack sent it.
    pub result: Option<Value>,
    pub error: Option<Value>,
    pub decided_at: Option<String>,
    /// The agent (client name) where the user approved or declined it
    /// through MCP elicitation; `None` when decided in PR Nexus.
    pub decided_in: Option<String>,
    /// Why asking in the agent got no answer, so it waits in PR Nexus.
    pub unanswered: Option<String>,
    /// The Slack message or canvas once sent (see [`super::link`]).
    pub link: Option<String>,
    /// The channel's name when PR Nexus has it cached.
    pub channel_name: Option<String>,
    #[serde(skip)]
    pub(super) session: Option<String>,
    /// Set for `request_reviews`: the batch card PR Nexus sends once
    /// approved, through the same path as the app's batch request.
    #[serde(skip)]
    pub(super) review: Option<super::reviews::Card>,
}

impl Proposal {
    /// Whether `caller` made this proposal. A session caller sees the
    /// proposals of its own `Mcp-Session-Id`. A stateless `2026-07-28` caller
    /// has no session, so it only reaches a stateless proposal by its
    /// unguessable `proposal_id`, which works as a capability.
    pub(super) fn visible_to(&self, caller: &session::Caller) -> bool {
        match (&caller.session, &self.session) {
            (Some(mine), Some(theirs)) => mine == theirs,
            (None, None) => true,
            _ => false,
        }
    }
}

#[derive(Debug, Default)]
pub struct Proposals {
    next: u64,
    pub(super) items: VecDeque<Proposal>,
}

impl Proposals {
    pub(crate) fn clear(&mut self) {
        self.items.clear();
    }

    pub(super) fn push(&mut self, mut proposal: Proposal) -> Proposal {
        self.next += 1;
        proposal.id = self.next;
        proposal.token = new_token();
        if self.items.len() >= KEPT {
            self.items.pop_front();
        }
        self.items.push_back(proposal.clone());
        proposal
    }

    pub(super) fn get_mut(&mut self, id: u64) -> Option<&mut Proposal> {
        self.items.iter_mut().find(|p| p.id == id)
    }

    pub(super) fn get_by_token_mut(&mut self, token: &str) -> Option<&mut Proposal> {
        self.items.iter_mut().find(|p| p.token == token)
    }
}

pub fn send_tools() -> Vec<ToolSpec> {
    let spec = |name, title, description, destructive, input_schema, handler| ToolSpec {
        name,
        title,
        description,
        capability: Capability::SlackSends,
        destructive,
        idempotent: false,
        input_schema,
        handler,
    };
    const AFTER: &str = " `workspace` is required. Sent at once (`status` `sent`) or held for the \
        user's approval (`pending`, `held` says why); while pending, check it with \
        slack_get_proposal and do not resend it.";
    vec![
        spec(
            "slack_send_message",
            "Send a Slack message",
            leak(format!(
                "Send a message to a channel, or to a person with their user ID as `channel_id`; \
                    `thread_ts` replies in a thread.{AFTER}"
            )),
            false,
            schema_for_type::<SendArgs>,
            |state, args| propose::<SendArgs>(state, args, "slack_send_message"),
        ),
        spec(
            SCHEDULE_MESSAGE,
            "Schedule a Slack message",
            leak(format!(
                "Schedule a message for `post_at`: Unix seconds, or an ISO 8601 datetime with a time \
                    zone such as `2026-12-10T09:00:00-10:00`. It must be in the future and at most \
                    {} days ahead. `text` is standard Markdown, as for slack_send_message. The reply names \
                    the `Scheduled message ID` (`Q…`): slack_delete_scheduled_message cancels it with \
                    that ID until a minute before it posts, and slack_list_scheduled_messages lists \
                    what is still pending.{AFTER}",
                chat_schedule::MAX_AHEAD_DAYS
            )),
            false,
            schema_for_type::<ScheduleArgs>,
            propose_schedule,
        ),
        spec(
            DELETE_SCHEDULED,
            "Cancel a scheduled Slack message",
            leak(format!(
                "Cancel a message scheduled with slack_schedule_message, before it posts. \
                    `scheduled_message_id` (`Q…`) comes from that call or from \
                    slack_list_scheduled_messages, and `channel_id` is the channel it will post \
                    to. Slack refuses once it has posted or is due within {} seconds.{AFTER}",
                chat_schedule::CANCEL_GRACE_SECS
            )),
            true,
            schema_for_type::<DeleteScheduledArgs>,
            propose_delete_scheduled,
        ),
        spec(
            "slack_send_message_draft",
            "Draft a Slack message",
            leak(format!(
                "Save a draft in the user's Slack \"Drafts & Sent\" for a channel, without sending it. \
                    Slack keeps one draft per channel, and PR Nexus cannot delete or replace one: \
                    if the channel already has a draft, the call fails with `draft_exists`, and the \
                    user has to delete or send that draft in Slack's Drafts & Sent.{AFTER}"
            )),
            false,
            schema_for_type::<DraftArgs>,
            |state, args| propose::<DraftArgs>(state, args, "slack_send_message_draft"),
        ),
        spec(
            "slack_add_reaction",
            "React to a Slack message",
            leak(format!(
                "Add an emoji reaction (name without colons) to the message `message_ts`.{AFTER}"
            )),
            false,
            schema_for_type::<ReactionArgs>,
            |state, args| propose::<ReactionArgs>(state, args, "slack_add_reaction"),
        ),
        spec(
            REMOVE_REACTION,
            "Remove a Slack reaction",
            leak(format!(
                "Remove the user's own emoji reaction (name without colons) from the message \
                    `message_ts`, such as one added with slack_add_reaction. Other people's \
                    reactions can't be removed. If the user has no such reaction there, the call \
                    still succeeds and `result` says so.{AFTER}"
            )),
            false,
            schema_for_type::<ReactionArgs>,
            |state, args| propose::<ReactionArgs>(state, args, REMOVE_REACTION),
        ),
        spec(
            CREATE_CANVAS,
            "Create a Slack canvas",
            leak(format!(
                "Create a standalone canvas from `title` and `content` (Canvas-flavored Markdown: \
                    `#` to `###` headings, lists, tables, links, `![](@U…)` for a person and \
                    `![](#C…)` for a channel, with bare IDs). The canvas belongs to the user and is \
                    not shared with anyone; once created, `link` opens it. Not available on Slack's \
                    free plan.{AFTER} With the channel allowlist it always waits, since a canvas \
                    has no channel."
            )),
            false,
            schema_for_type::<CanvasArgs>,
            propose_canvas,
        ),
        spec(
            UPDATE_CANVAS,
            "Update a Slack canvas",
            leak(format!(
                "Change a canvas (`canvas_id`: `F…` or `T…/F…`) with one `operation`: `insert_after` or \
                    `insert_before` (`section_id`, `content`), `insert_at_start` or `insert_at_end` \
                    (`content`), `replace` (`content`; one `section_id`, or the whole canvas without \
                    it), `delete` (`section_id`) or `rename` (`title`). `content` is Canvas-flavored \
                    Markdown; section IDs come from slack_read_canvas.{AFTER}"
            )),
            true,
            schema_for_type::<UpdateCanvasArgs>,
            propose_update_canvas,
        ),
        spec(
            UPDATE_MESSAGE,
            "Edit a Slack message",
            leak(format!(
                "Edit the text of a message the user posted. `channel_id` and `message_ts` \
                    name the message; `text` replaces its whole text (standard Markdown, as for \
                    slack_send_message). Slack only lets the user edit their own messages, and a \
                    workspace can limit how long after posting they can be edited.{AFTER}"
            )),
            true,
            schema_for_type::<UpdateArgs>,
            propose_update,
        ),
        ToolSpec {
            name: "slack_get_proposal",
            title: "Check a Slack send",
            description: "The state of a send, schedule, cancelled schedule, draft, reaction, removed reaction, canvas, canvas edit or edit this session asked for: \
                `pending` (waiting for the user), `sent` (with Slack's reply in `result`), `failed` \
                (Slack's error) or `rejected` by the user.",
            capability: Capability::SlackSends,
            destructive: false,
            idempotent: true,
            input_schema: schema_for_type::<ProposalArgs>,
            handler: get_proposal,
        },
    ]
}

/// The official tool behind `slack_create_canvas`, called under the same name.
pub const CREATE_CANVAS: &str = "slack_create_canvas";

/// Edits a message. Slack's MCP server has no such tool, so this one is
/// answered by the Web API `chat.update` (see [`super::upstream::Upstream::editor`]).
pub const UPDATE_MESSAGE: &str = "slack_update_message";

/// Schedules a message. Answered by the Web API `chat.scheduleMessage`, so
/// that the reply carries the `scheduled_message_id` that cancels it.
pub const SCHEDULE_MESSAGE: &str = "slack_schedule_message";

/// Cancels a scheduled message with the Web API `chat.deleteScheduledMessage`.
pub const DELETE_SCHEDULED: &str = "slack_delete_scheduled_message";

/// Removes the user's own reaction with the Web API `reactions.remove`:
/// Slack's MCP server can only add one.
pub const REMOVE_REACTION: &str = "slack_remove_reaction";

/// Edits a canvas. Answered by the Web API `canvases.edit` (see
/// [`super::upstream::Upstream::web_api`]), with the same `canvases:write`
/// scope as creating one.
pub const UPDATE_CANVAS: &str = "slack_update_canvas";

/// Lists the pending scheduled messages with `chat.scheduledMessages.list`.
/// A read tool (see [`super::scheduled`]), answered by the Web API too.
pub const LIST_SCHEDULED: &str = "slack_list_scheduled_messages";

/// Whether the Web API answers `tool` instead of Slack's MCP server (see
/// [`super::upstream::Upstream::web_api`]).
pub fn web_api_tool(tool: &str) -> bool {
    matches!(
        tool,
        UPDATE_MESSAGE
            | SCHEDULE_MESSAGE
            | DELETE_SCHEDULED
            | LIST_SCHEDULED
            | REMOVE_REACTION
            | UPDATE_CANVAS
    )
}

/// Tool descriptions live for the whole run.
fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

/// Arguments of one write: the workspace, the channel and what Slack gets.
trait WriteArgs: serde::de::DeserializeOwned {
    fn workspace(&self) -> &str;
    fn channel_id(&self) -> &str;
    /// Slack's own arguments, `channel_id` left out.
    fn rest(&self) -> JsonObject;
}

fn put(out: &mut JsonObject, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        out.insert(key.to_owned(), value);
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SendArgs {
    /// Workspace to send in (required).
    pub workspace: String,
    /// Channel, DM or user ID; qualified IDs must be this workspace's.
    pub channel_id: String,
    /// Message, Slack markdown.
    pub message: String,
    #[serde(default)]
    pub thread_ts: Option<String>,
    /// With `thread_ts`: also post the reply to the channel.
    #[serde(default)]
    pub reply_broadcast: Option<bool>,
}

impl WriteArgs for SendArgs {
    fn workspace(&self) -> &str {
        &self.workspace
    }
    fn channel_id(&self) -> &str {
        &self.channel_id
    }
    fn rest(&self) -> JsonObject {
        let mut out = JsonObject::new();
        put(&mut out, "message", Some(json!(self.message)));
        put(
            &mut out,
            "thread_ts",
            self.thread_ts.clone().map(Value::String),
        );
        put(
            &mut out,
            "reply_broadcast",
            self.reply_broadcast.map(Value::Bool),
        );
        out
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleArgs {
    /// Workspace to schedule in (required).
    pub workspace: String,
    /// Channel, DM or user ID; qualified IDs must be this workspace's.
    pub channel_id: String,
    /// Message, standard Markdown, at most 12,000 characters.
    #[serde(alias = "message")]
    pub text: String,
    /// When to post it: Unix seconds, or an ISO 8601 datetime with a time zone
    /// (`2026-12-10T09:00:00-10:00`, or `Z` for UTC). Must be in the future.
    pub post_at: PostAt,
    /// Reply in this thread (the parent's `ts`).
    #[serde(default)]
    pub thread_ts: Option<String>,
    /// With `thread_ts`: also post the reply to the channel.
    #[serde(default)]
    pub reply_broadcast: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteScheduledArgs {
    /// Workspace of the scheduled message (required).
    pub workspace: String,
    /// Channel the message will post to; qualified IDs must be this workspace's.
    pub channel_id: String,
    /// `scheduled_message_id` (`Q…`) from slack_schedule_message or
    /// slack_list_scheduled_messages.
    pub scheduled_message_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DraftArgs {
    /// Workspace of the draft (required).
    pub workspace: String,
    /// Channel, DM or user ID; qualified IDs must be this workspace's.
    pub channel_id: String,
    /// Draft, Slack markdown.
    pub message: String,
    #[serde(default)]
    pub thread_ts: Option<String>,
}

impl WriteArgs for DraftArgs {
    fn workspace(&self) -> &str {
        &self.workspace
    }
    fn channel_id(&self) -> &str {
        &self.channel_id
    }
    fn rest(&self) -> JsonObject {
        let mut out = JsonObject::new();
        put(&mut out, "message", Some(json!(self.message)));
        put(
            &mut out,
            "thread_ts",
            self.thread_ts.clone().map(Value::String),
        );
        out
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReactionArgs {
    /// Workspace of the message (required).
    pub workspace: String,
    /// Channel of the message; qualified IDs must be this workspace's.
    pub channel_id: String,
    /// Timestamp of the message.
    pub message_ts: String,
    /// Emoji name without colons, e.g. `eyes`.
    pub emoji: String,
}

impl WriteArgs for ReactionArgs {
    fn workspace(&self) -> &str {
        &self.workspace
    }
    fn channel_id(&self) -> &str {
        &self.channel_id
    }
    fn rest(&self) -> JsonObject {
        let mut out = JsonObject::new();
        put(&mut out, "message_ts", Some(json!(self.message_ts)));
        put(&mut out, "emoji", Some(json!(self.emoji)));
        out
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CanvasArgs {
    /// Workspace to create the canvas in (required).
    pub workspace: String,
    /// Canvas title; keep it out of `content`.
    pub title: String,
    /// Canvas-flavored Markdown.
    pub content: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateArgs {
    /// Workspace of the message (required).
    pub workspace: String,
    /// Channel or DM of the message (`C…`, `G…`, `D…`); qualified IDs must be this workspace's.
    pub channel_id: String,
    /// Timestamp of the message to edit, e.g. `1700000000.000100`.
    pub message_ts: String,
    /// The new text, standard Markdown. It replaces the whole message.
    pub text: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateCanvasArgs {
    /// Workspace of the canvas (required).
    pub workspace: String,
    /// Canvas to change (`F…`); qualified IDs must be this workspace's.
    pub canvas_id: String,
    /// `insert_after`, `insert_before`, `insert_at_start`, `insert_at_end`, `replace`, `delete` or `rename`.
    pub operation: String,
    /// Section from slack_read_canvas.
    #[serde(default)]
    pub section_id: Option<String>,
    /// Canvas-flavored Markdown to insert or replace with.
    #[serde(default)]
    pub content: Option<String>,
    /// New title, for `rename`.
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProposalArgs {
    /// `proposal_id` from the send.
    pub proposal_id: String,
}

/// The one exposed workspace `workspace` names; "all" and none are refused.
pub(super) fn target(state: &AppState, workspace: &str) -> Result<Exposed, AppError> {
    let workspace = workspace.trim();
    if workspace.is_empty() || workspace.eq_ignore_ascii_case("all") {
        return Err(validation(
            "workspace must name one workspace slack_list_workspaces returns",
        ));
    }
    let (all, _) = exposed(state)?;
    all.into_iter()
        .find(|ws| matches(ws, workspace))
        .ok_or_else(|| {
            validation(format!(
                "workspace {workspace:?} is not one slack_list_workspaces returns"
            ))
        })
}

/// The bare channel ID, refusing one qualified for another workspace.
pub(super) fn channel_in(ws: &Exposed, value: &str) -> Result<String, AppError> {
    let id = ids::parse(value)
        .ok_or_else(|| validation(format!("channel_id {value:?} is not a Slack ID")))?;
    match id.qualifier {
        Some(q) if q != ws.qualifier() && q != ws.team_id => Err(validation(format!(
            "channel_id belongs to workspace {q}, not {}",
            ws.qualifier()
        ))),
        _ => Ok(id.id),
    }
}

/// Whether `channel` (qualified) is on the auto-send list.
pub(super) fn listed(list: &[String], ws: &Exposed, channel: &str) -> bool {
    list.iter().any(|entry| {
        ids::parse(entry).is_some_and(|id| {
            id.id == channel
                && id
                    .qualifier
                    .is_some_and(|q| q == ws.qualifier() || q == ws.team_id)
        })
    })
}

/// Why a write waits for approval under `mode`, or `None` to send it now.
/// `others` are the workspaces this session read besides the target.
pub(crate) fn hold(
    mode: SlackSendMode,
    others: Vec<String>,
    listed: impl FnOnce() -> bool,
) -> Option<Held> {
    match mode {
        SlackSendMode::ApproveAll => Some(Held::ApproveAll),
        // The user asked for no approval at all, safeguard included.
        SlackSendMode::Automatic => None,
        SlackSendMode::Allowlist if !others.is_empty() => {
            Some(Held::ReadOtherWorkspace { workspaces: others })
        }
        SlackSendMode::Allowlist if !listed() => Some(Held::NotListed),
        SlackSendMode::Allowlist => None,
    }
}

fn propose<A: WriteArgs>(
    state: &AppState,
    arguments: JsonObject,
    tool: &str,
) -> Result<Value, AppError> {
    let args: A = parse(arguments)?;
    let ws = target(state, args.workspace())?;
    let channel = channel_in(&ws, args.channel_id())?;
    let mut upstream = JsonObject::new();
    upstream.insert("channel_id".into(), json!(channel));
    upstream.extend(args.rest());
    submit(state, &ws, tool, Some(channel), upstream)
}

fn propose_canvas(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let CanvasArgs {
        workspace,
        title,
        content,
    } = parse(arguments)?;
    let title = title.trim();
    if title.is_empty() {
        return Err(validation("title must not be empty"));
    }
    if content.trim().is_empty() {
        return Err(validation("content must not be empty"));
    }
    let ws = target(state, &workspace)?;
    let mut upstream = JsonObject::new();
    upstream.insert("title".into(), json!(title));
    upstream.insert("content".into(), json!(content));
    submit(state, &ws, CREATE_CANVAS, None, upstream)
}

fn propose_update(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let UpdateArgs {
        workspace,
        channel_id,
        message_ts,
        text,
    } = parse(arguments)?;
    let message_ts = message_ts.trim();
    if !pr_nexus_core::review::permalink::is_ts(message_ts) {
        return Err(validation(
            "message_ts must be a Slack message timestamp such as 1700000000.000100",
        ));
    }
    if text.trim().is_empty() {
        return Err(validation("text must not be empty"));
    }
    let max = pr_nexus_providers::slack_mcp::chat_update::MAX_TEXT_CHARS;
    if text.chars().count() > max {
        return Err(validation(format!("text must be at most {max} characters")));
    }
    let ws = target(state, &workspace)?;
    let channel = channel_in(&ws, &channel_id)?;
    if channel.starts_with(['U', 'W']) {
        return Err(validation(
            "channel_id must be the channel or DM (D…) of the message, not a user ID",
        ));
    }
    let mut upstream = JsonObject::new();
    upstream.insert("channel_id".into(), json!(channel));
    upstream.insert("message_ts".into(), json!(message_ts));
    upstream.insert("text".into(), json!(text));
    submit(state, &ws, UPDATE_MESSAGE, Some(channel), upstream)
}

fn propose_schedule(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let ScheduleArgs {
        workspace,
        channel_id,
        text,
        post_at,
        thread_ts,
        reply_broadcast,
    } = parse(arguments)?;
    if text.trim().is_empty() {
        return Err(validation("text must not be empty"));
    }
    let max = chat_schedule::MAX_TEXT_CHARS;
    if text.chars().count() > max {
        return Err(validation(format!("text must be at most {max} characters")));
    }
    let post_at = post_at_seconds(&post_at, Utc::now().timestamp())?;
    let thread_ts = thread_ts
        .map(|ts| ts.trim().to_owned())
        .filter(|ts| !ts.is_empty());
    if let Some(ts) = &thread_ts
        && !pr_nexus_core::review::permalink::is_ts(ts)
    {
        return Err(validation(
            "thread_ts must be a Slack message timestamp such as 1700000000.000100",
        ));
    }
    if reply_broadcast == Some(true) && thread_ts.is_none() {
        return Err(validation("reply_broadcast needs thread_ts"));
    }
    let ws = target(state, &workspace)?;
    let channel = channel_in(&ws, &channel_id)?;
    let mut upstream = JsonObject::new();
    upstream.insert("channel_id".into(), json!(channel));
    upstream.insert("message".into(), json!(text));
    upstream.insert("post_at".into(), json!(post_at));
    put(&mut upstream, "thread_ts", thread_ts.map(Value::String));
    put(
        &mut upstream,
        "reply_broadcast",
        reply_broadcast.map(Value::Bool),
    );
    submit(state, &ws, SCHEDULE_MESSAGE, Some(channel), upstream)
}

fn propose_delete_scheduled(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let DeleteScheduledArgs {
        workspace,
        channel_id,
        scheduled_message_id,
    } = parse(arguments)?;
    let id = scheduled_message_id.trim();
    if !chat_schedule::valid_id(id) {
        return Err(validation(
            "scheduled_message_id must be a Slack scheduled message ID such as Q0123ABCDEF",
        ));
    }
    let ws = target(state, &workspace)?;
    let channel = channel_in(&ws, &channel_id)?;
    let mut upstream = JsonObject::new();
    upstream.insert("channel_id".into(), json!(channel));
    upstream.insert("scheduled_message_id".into(), json!(id));
    submit(state, &ws, DELETE_SCHEDULED, Some(channel), upstream)
}

/// A section ID as `slack_read_canvas` prints it (`temp:C:abc123`).
fn valid_section_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-' | '.'))
}

/// The bare canvas ID, refusing one that is not a file ID or is qualified
/// for another workspace (as `channel_in` does for channels).
fn canvas_in(ws: &Exposed, value: &str) -> Result<String, AppError> {
    let id = ids::parse(value)
        .ok_or_else(|| validation(format!("canvas_id {value:?} is not a Slack ID")))?;
    if !id.id.starts_with('F') {
        return Err(validation(format!(
            "canvas_id {value:?} must be a canvas ID (`F…`)"
        )));
    }
    match id.qualifier {
        Some(q) if q != ws.qualifier() && q != ws.team_id => Err(validation(format!(
            "canvas_id belongs to workspace {q}, not {}",
            ws.qualifier()
        ))),
        _ => Ok(id.id),
    }
}

fn propose_update_canvas(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let UpdateCanvasArgs {
        workspace,
        canvas_id,
        operation,
        section_id,
        content,
        title,
    } = parse(arguments)?;
    let operation = operation.trim().to_ascii_lowercase();
    let operation = operation.as_str();
    let operations = pr_nexus_providers::slack_mcp::canvases_edit::OPERATIONS;
    if !operations.contains(&operation) {
        return Err(validation(format!(
            "operation must be one of {}",
            operations.join(", ")
        )));
    }
    let section_id = section_id
        .map(|id| id.trim().to_owned())
        .filter(|id| !id.is_empty());
    if let Some(id) = &section_id
        && !valid_section_id(id)
    {
        return Err(validation(
            "section_id must be a section ID slack_read_canvas lists, such as temp:C:abc123",
        ));
    }
    let given = |value: &Option<String>| value.as_deref().is_some_and(|v| !v.trim().is_empty());
    let needs_section = matches!(operation, "insert_after" | "insert_before" | "delete");
    let takes_section = needs_section || operation == "replace";
    let needs_content = operation != "delete" && operation != "rename";
    if needs_section && section_id.is_none() {
        return Err(validation(format!("{operation} needs section_id")));
    }
    if !takes_section && section_id.is_some() {
        return Err(validation(format!("{operation} does not take section_id")));
    }
    if needs_content {
        if !given(&content) {
            return Err(validation(format!("{operation} needs content")));
        }
    } else if content.is_some() {
        return Err(validation(format!("{operation} does not take content")));
    }
    if operation == "rename" {
        if !given(&title) {
            return Err(validation("rename needs title"));
        }
    } else if title.is_some() {
        return Err(validation(format!(
            "{operation} does not take title; use rename to change the title"
        )));
    }
    let max = pr_nexus_providers::slack_mcp::canvases_edit::MAX_CONTENT_BYTES;
    for (field, value) in [("content", &content), ("title", &title)] {
        if value.as_deref().is_some_and(|v| v.len() > max) {
            return Err(validation(format!("{field} must be at most 1 MiB")));
        }
    }
    let ws = target(state, &workspace)?;
    let canvas = canvas_in(&ws, &canvas_id)?;
    let mut upstream = JsonObject::new();
    upstream.insert("canvas_id".into(), json!(canvas));
    upstream.insert("operation".into(), json!(operation));
    put(&mut upstream, "section_id", section_id.map(Value::String));
    put(
        &mut upstream,
        "content",
        needs_content
            .then_some(content)
            .flatten()
            .map(Value::String),
    );
    put(
        &mut upstream,
        "title",
        title
            .filter(|_| operation == "rename")
            .map(|t| t.trim().to_owned())
            .map(Value::String),
    );
    submit(state, &ws, UPDATE_CANVAS, None, upstream)
}

/// Record one write as a proposal, then send it, ask in the agent, or
/// leave it waiting, as the send mode says. `channel` is bare.
fn submit(
    state: &AppState,
    ws: &Exposed,
    tool: &str,
    channel: Option<String>,
    upstream: JsonObject,
) -> Result<Value, AppError> {
    let caller = session::current();
    let others = state
        .slack_proxy
        .prior_reads(state, caller.session.as_deref(), ws.qualifier());
    let settings = config::load(&state.store)?;
    let held = match &channel {
        Some(channel) => hold(settings.slack_send_mode, others, || {
            listed(&settings.slack_auto_send_channels, ws, channel)
        }),
        None => hold(settings.slack_send_mode, others, || false).map(|held| match held {
            Held::NotListed => Held::NoChannel,
            other => other,
        }),
    };
    let channel_name = channel.as_ref().and_then(|channel| {
        state
            .store
            .get_slack_channel(ws.domain.clone(), channel.clone())
            .ok()
            .flatten()
            .map(|cached| cached.name)
    });
    let proposal = lock(&state.slack_proxy.proposals).push(Proposal {
        id: 0,
        token: String::new(),
        created_at: Utc::now().to_rfc3339(),
        client: caller.client.clone(),
        tool: tool.to_owned(),
        workspace: workspace_ref(ws),
        channel_id: channel.map(|channel| format!("{}/{channel}", ws.qualifier())),
        arguments: upstream,
        status: Status::Pending,
        auto_sent: held.is_none(),
        held,
        result: None,
        error: None,
        decided_at: None,
        decided_in: None,
        unanswered: None,
        link: None,
        review: None,
        channel_name,
        session: caller.session,
    });
    if proposal.held.is_some() {
        return match caller.ask {
            Some(ask)
                if elicit::should_ask(proposal.held.as_ref(), settings.slack_elicit, true) =>
            {
                ask_in_agent(state, ws, proposal, ask.as_ref(), caller.client)
            }
            _ => Ok(agent_view(&proposal)),
        };
    }
    let proposal = execute(state, ws, proposal.id)?;
    match &proposal.error {
        // Sent by itself: Slack's error is the call's error, as for a read.
        Some(error) => Err(AppError::new(
            error["kind"].as_str().unwrap_or("api"),
            error["message"].as_str().unwrap_or_default(),
        )),
        None => Ok(agent_view(&proposal)),
    }
}

/// Ask the user to confirm held `proposal` in their agent, then send it,
/// drop it, or leave it waiting in PR Nexus.
pub(super) fn ask_in_agent(
    state: &AppState,
    ws: &Exposed,
    proposal: Proposal,
    ask: &dyn session::Ask,
    client: Option<String>,
) -> Result<Value, AppError> {
    let mut text = elicit::message(
        &proposal.tool,
        &proposal.workspace,
        proposal.channel_id.as_deref(),
        &Value::Object(proposal.arguments.clone()),
    );
    if let Some(profile) = crate::mcp::profiles::label(state) {
        text = text.replacen(
            "\n\nWorkspace:",
            &format!("\n\nProfile: {profile}\nWorkspace:"),
            1,
        );
    }
    let agent = client.unwrap_or_else(|| "the agent".to_owned());
    let id = proposal.id;
    let outcome = elicit::outcome(ask.ask(&text));
    {
        let mut proposals = lock(&state.slack_proxy.proposals);
        let Some(proposal) = proposals.get_mut(id) else {
            return Err(AppError::new(
                "not_found",
                format!("No Slack proposal {id}"),
            ));
        };
        // Decided in PR Nexus while the agent asked: that answer stands.
        if proposal.status != Status::Pending {
            return Ok(agent_view(proposal));
        }
        match &outcome {
            Outcome::Send => proposal.decided_in = Some(agent.clone()),
            Outcome::Drop => {
                proposal.status = Status::Rejected;
                proposal.decided_in = Some(agent.clone());
                proposal.decided_at = Some(Utc::now().to_rfc3339());
            }
            Outcome::Wait(why) => proposal.unanswered = Some(why.clone()),
        }
        if outcome != Outcome::Send {
            return Ok(agent_view(proposal));
        }
    }
    match execute(state, ws, id) {
        Ok(proposal) => Ok(agent_view(&proposal)),
        // Approved in PR Nexus at the same moment: report where it stands.
        Err(err) if err.kind == "conflict" => {
            let proposals = lock(&state.slack_proxy.proposals);
            let found = proposals.items.iter().find(|p| p.id == id);
            found.map(agent_view).ok_or(err)
        }
        Err(err) => Err(err),
    }
}

/// Call Slack for proposal `id` and record how it went.
pub(super) fn execute(state: &AppState, ws: &Exposed, id: u64) -> Result<Proposal, AppError> {
    let (tool, arguments, review) = {
        let mut proposals = lock(&state.slack_proxy.proposals);
        let proposal = proposals
            .get_mut(id)
            .ok_or_else(|| AppError::new("not_found", format!("No Slack proposal {id}")))?;
        if proposal.status != Status::Pending {
            return Err(AppError::new(
                "conflict",
                format!("Slack proposal {id} is already {:?}", proposal.status).to_lowercase(),
            ));
        }
        // Claimed before calling Slack, so a double click sends once.
        proposal.status = Status::Sent;
        (
            proposal.tool.clone(),
            proposal.arguments.clone(),
            proposal.review.clone(),
        )
    };
    let (outcome, link) = match &review {
        Some(card) => super::reviews::send(state, card),
        None => {
            let outcome = run(state, &tool, vec![ws.clone()], None, |_| arguments.clone())
                .map(|mut reply| {
                    // A send has no picture to show; never keep one in a proposal.
                    crate::mcp::images::take(&mut reply);
                    reply
                })
                .map_err(|err| explain(&tool, err));
            let mut link = outcome
                .as_ref()
                .ok()
                .and_then(|reply| super::link::for_write(&ws.domain, &tool, &arguments, reply));
            if outcome.is_ok()
                && tool == UPDATE_CANVAS
                && link.is_none()
                && let Some(canvas) = arguments.get("canvas_id").and_then(Value::as_str)
            {
                link = Some(format!(
                    "https://{}.slack.com/docs/{}/{canvas}",
                    ws.domain, ws.team_id
                ));
            }
            if outcome.is_ok() && tool == UPDATE_MESSAGE {
                remember_edit(state, ws, &arguments);
            }
            (outcome, link)
        }
    };
    let mut proposals = lock(&state.slack_proxy.proposals);
    let proposal = proposals
        .get_mut(id)
        .ok_or_else(|| AppError::new("not_found", format!("No Slack proposal {id}")))?;
    proposal.decided_at = Some(Utc::now().to_rfc3339());
    match outcome {
        Ok(value) => {
            proposal.result = Some(value);
            proposal.link = link;
        }
        Err(err) => {
            proposal.status = Status::Failed;
            proposal.error = Some(json!({ "kind": err.kind, "message": err.message }));
        }
    }
    Ok(proposal.clone())
}

/// A review request PR Nexus stored keeps the text an agent edited it to,
/// and its thread is read from Slack again. Best effort: the edit already
/// went out.
fn remember_edit(state: &AppState, ws: &Exposed, arguments: &JsonObject) {
    let text = |key: &str| {
        arguments
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let (Some(channel), Some(ts), Some(new_text)) =
        (text("channel_id"), text("message_ts"), text("text"))
    else {
        return;
    };
    let _ = state.store.set_review_message_text_at(
        ws.account.id,
        channel.clone(),
        ts.clone(),
        new_text,
    );
    let _ = state.store.forget_chat_thread(ws.account.id, channel, ts);
}

/// The user scope Slack wants for each send tool ([Slack MCP server
/// overview, "OAuth scopes"](https://docs.slack.dev/ai/slack-mcp-server/#oauth-scopes)).
/// Slack does not list one for drafts; they are messages, so `chat:write`.
/// An edit is Slack's `chat.update`, and scheduling and cancelling are
/// `chat.scheduleMessage` and `chat.deleteScheduledMessage`: all need
/// `chat:write` too.
pub(super) fn send_scope(tool: &str) -> Option<&'static str> {
    match tool {
        "slack_send_message"
        | SCHEDULE_MESSAGE
        | DELETE_SCHEDULED
        | "slack_send_message_draft"
        | UPDATE_MESSAGE => Some("chat:write"),
        "slack_add_reaction" | REMOVE_REACTION => Some("reactions:write"),
        CREATE_CANVAS | UPDATE_CANVAS => Some("canvases:write"),
        _ => None,
    }
}

/// What an agent is told when Slack refuses a draft because the channel
/// already has one. Slack exposes no public way to delete a draft (§10.1.3).
const DRAFT_EXISTS: &str = "A draft already exists in this channel. Delete or send it from Drafts & Sent in Slack; PR Nexus cannot delete drafts.";

/// Whether Slack's (lower-cased) reply says the channel already has a draft:
/// `draft_already_exists`, `attached_draft_exists`, or a sentence that says
/// a draft already exists.
fn draft_exists(lower: &str) -> bool {
    let tokens = || {
        lower
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|token| !token.is_empty())
    };
    tokens().any(|token| {
        matches!(
            token,
            "draft_already_exists" | "attached_draft_exists" | "draft_exists"
        )
    }) || (lower.contains("draft") && lower.contains("already exist"))
}

/// Slack's error for `tool`, with what to do about it when PR Nexus knows.
/// Slack's own text stays first.
fn explain(tool: &str, mut err: AppError) -> AppError {
    let lower = err.message.to_ascii_lowercase();
    let scope_hint = send_scope(tool)
        .filter(|_| lower.contains("missing_scope"))
        .map(|scope| {
            let lacks = if err.message.contains(&format!("`{scope}`")) {
                "This workspace's sign-in lacks it:".to_owned()
            } else {
                format!(
                    "This needs the `{scope}` user scope, which this workspace's sign-in lacks:"
                )
            };
            format!(
                "{lacks} make sure your Slack app lists it under OAuth & Permissions → User Token \
                 Scopes, then click Sign in again next to this workspace in PR Nexus → Settings → \
                 MCP server."
            )
        });
    if tool == "slack_send_message_draft" && draft_exists(&lower) {
        return AppError::new("draft_exists", DRAFT_EXISTS);
    }
    let hint = if scope_hint.is_some() {
        scope_hint
    } else if matches!(tool, CREATE_CANVAS | UPDATE_CANVAS)
        && [
            "free_team",
            "paid_teams_only",
            "not available on this workspace's slack plan",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
    {
        Some("Canvases are not available on Slack's free plan.".to_owned())
    } else if tool == CREATE_CANVAS
        && [
            "unknown tool",
            "tool not found",
            "not found: slack_create_canvas",
            "no such tool",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
    {
        Some(
            "This workspace's Slack MCP server does not offer slack_create_canvas (canvases are \
             not available on Slack's free plan)."
                .to_owned(),
        )
    } else {
        None
    };
    if let Some(hint) = hint {
        err.message = format!("{} {hint}", err.message);
    }
    err
}

/// A random, unguessable `proposal_id` for agents (128 bits, hex).
pub(super) fn new_token() -> String {
    let bytes: [u8; 16] = rand::random();
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What the agent sees of a proposal.
pub(super) fn agent_view(proposal: &Proposal) -> Value {
    json!({
        "proposal_id": proposal.token,
        "status": proposal.status,
        "tool": proposal.tool,
        "workspace": proposal.workspace,
        "channel_id": proposal.channel_id,
        "auto_sent": proposal.auto_sent,
        "held": proposal.held,
        "result": proposal.result,
        "error": proposal.error,
        "decided_in": proposal.decided_in,
        "link": proposal.link,
        "channel_name": proposal.channel_name,
        "message": agent_message(proposal),
    })
}

fn agent_message(proposal: &Proposal) -> String {
    let place = proposal.decided_in.as_deref();
    match (proposal.status, place) {
        (Status::Pending, None) if proposal.unanswered.is_some() => {
            "The user did not answer the confirmation in the agent, so it now waits for \
                approval in PR Nexus."
                .to_owned()
        }
        (Status::Pending, _) => "Waiting for the user to approve it in PR Nexus.".to_owned(),
        (Status::Sent, _) if proposal.auto_sent => {
            "Sent at once, without approval, per the user's settings; `result` is Slack's reply."
                .to_owned()
        }
        (Status::Sent, Some(agent)) => format!(
            "The user approved it in {agent} and Slack accepted it; `result` is Slack's reply."
        ),
        (Status::Sent, None) => {
            "The user approved it and Slack accepted it; `result` is Slack's reply.".to_owned()
        }
        (Status::Failed, _) => "Slack refused it; `error` is Slack's answer.".to_owned(),
        (Status::Rejected, Some(agent)) => {
            format!("The user declined it in {agent}; it was not sent. Do not retry it unasked.")
        }
        (Status::Rejected, None) => {
            "The user rejected it in PR Nexus. Do not retry it unasked.".to_owned()
        }
    }
}

fn get_proposal(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let ProposalArgs { proposal_id } = parse(arguments)?;
    let caller = session::current();
    let mut proposals = lock(&state.slack_proxy.proposals);
    match proposals.get_by_token_mut(proposal_id.trim()) {
        Some(proposal) if proposal.visible_to(&caller) => Ok(agent_view(proposal)),
        _ => Err(AppError::new(
            "not_found",
            format!("No Slack proposal {proposal_id} in this session"),
        )),
    }
}

/// Newest first, for Settings → Agents.
pub fn list(state: &AppState) -> Vec<Proposal> {
    lock(&state.slack_proxy.proposals)
        .items
        .iter()
        .rev()
        .cloned()
        .collect()
}

/// The user's answer to proposal `id`: approving calls Slack now.
pub fn decide(state: &AppState, id: u64, approve: bool) -> Result<Proposal, AppError> {
    if !approve {
        let mut proposals = lock(&state.slack_proxy.proposals);
        let proposal = proposals
            .get_mut(id)
            .ok_or_else(|| AppError::new("not_found", format!("No Slack proposal {id}")))?;
        if proposal.status == Status::Pending {
            proposal.status = Status::Rejected;
            proposal.decided_at = Some(Utc::now().to_rfc3339());
        }
        return Ok(proposal.clone());
    }
    if !config::load(&state.store)?.allows(Capability::SlackSends) {
        return Err(AppError::new(
            "forbidden",
            "Slack sends is turned off in Settings → MCP server.",
        ));
    }
    let qualifier = {
        let mut proposals = lock(&state.slack_proxy.proposals);
        let proposal = proposals
            .get_mut(id)
            .ok_or_else(|| AppError::new("not_found", format!("No Slack proposal {id}")))?;
        proposal.workspace["qualifier"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    let (all, _) = exposed(state)?;
    let ws = all
        .into_iter()
        .find(|ws| ws.qualifier() == qualifier)
        .ok_or_else(|| {
            AppError::new(
                "forbidden",
                "This workspace is no longer exposed to agents in Settings → MCP server.",
            )
        })?;
    execute(state, &ws, id)
}
