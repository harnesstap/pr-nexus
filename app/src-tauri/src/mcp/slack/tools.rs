//! The Slack tools agents see and the pipeline every one runs: pick the
//! workspaces, call them, qualify IDs, mask contacts, sign the cursor.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use rmcp::handler::server::common::schema_for_type;
use rmcp::model::JsonObject;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::FANOUT;
use super::cursor::{self, Composite};
use super::ids;
use super::upstream::Exposed;
use crate::error::AppError;
use crate::mcp::Capability;
use crate::mcp::config;
use crate::mcp::images;
use crate::mcp::tools::{ToolSpec, parse};
use crate::state::AppState;

pub fn slack_tools() -> Vec<ToolSpec> {
    let spec = |name, title, description, input_schema, handler| ToolSpec {
        name,
        title,
        description,
        capability: Capability::SlackReads,
        destructive: false,
        idempotent: true,
        input_schema,
        handler,
    };
    let mut tools = vec![
        spec(
            "slack_list_workspaces",
            "List Slack workspaces",
            "The Slack workspaces the user exposed to agents, default first. Each has a `qualifier` that \
                prefixes the Slack IDs the other slack_* tools return (`<qualifier>/C…`); pass those IDs \
                back unchanged. `status` says whether the workspace can be read now.",
            schema_for_type::<NoArgs>,
            list_workspaces,
        ),
        spec(
            "slack_resolve",
            "Resolve a Slack link or ID",
            "Turn a Slack message permalink, a qualified ID (`T…/C…`, `E…/C…`) or `ID@domain` into the \
                workspace and the arguments `slack_read_channel` / `slack_read_thread` take. Calls nothing.",
            schema_for_type::<ResolveArgs>,
            resolve,
        ),
        spec(
            "slack_search_public",
            "Search Slack messages",
            "Search Slack messages with Slack search syntax (`in:#channel`, `from:@name`, \
                `before:2026-01-31`). `private: true` also searches private channels, DMs and group DMs, \
                if the user allowed it. One match per line: channel (ID), ts, author, excerpt, permalink. \
                Page with `next_cursor`.",
            schema_for_type::<MessageSearchArgs>,
            search_messages,
        ),
        spec(
            "slack_search_channels",
            "Search Slack channels",
            "Find channels by name or topic. Same `workspace` choice and paging as `slack_search_public`.",
            schema_for_type::<SearchArgs>,
            |state, args| search(state, args, "slack_search_channels"),
        ),
        spec(
            "slack_search_users",
            "Search Slack people",
            "Find people by name, title or handle. Same `workspace` choice and paging as \
                `slack_search_public`.",
            schema_for_type::<SearchArgs>,
            |state, args| search(state, args, "slack_search_users"),
        ),
        spec(
            "slack_list_user_channels",
            "List the user's Slack channels",
            "Channels the user is a member of. Same `workspace` choice and paging as `slack_search_public`.",
            schema_for_type::<ListArgs>,
            list_user_channels,
        ),
        spec(
            "slack_read_channel",
            "Read a Slack channel",
            "Recent messages of one channel, newest first, as `messages`. `channel_id` is a qualified \
                ID from another slack_* tool. Page with `next_cursor`; narrow with `oldest` / `latest` \
                (Slack timestamps).",
            schema_for_type::<ReadChannelArgs>,
            read_channel,
        ),
        spec(
            "slack_read_thread",
            "Read a Slack thread",
            "A message and its replies, as `messages` like slack_read_channel. `channel_id` is \
                qualified; `message_ts` is the parent message's timestamp. Page with `next_cursor`.",
            schema_for_type::<ReadThreadArgs>,
            read_thread,
        ),
        spec(
            "slack_read_user_profile",
            "Read a Slack profile",
            "One person's name, title, time zone and status. `user_id` is qualified; leave it out for the \
                user themself (then `workspace` picks whose).",
            schema_for_type::<ProfileArgs>,
            read_user_profile,
        ),
        spec(
            "slack_get_reactions",
            "Read a message's reactions",
            "The emoji reactions on one message and who added them. `channel_id` is qualified; \
                `message_ts` is the message's timestamp.",
            schema_for_type::<MessageArgs>,
            get_reactions,
        ),
        spec(
            "slack_list_channel_members",
            "List a channel's members",
            "Who is in one channel, private channel or group DM, with their titles. `channel_id` is \
                qualified. Page with `next_cursor`.",
            schema_for_type::<MembersArgs>,
            list_channel_members,
        ),
        spec(
            "slack_search_emojis",
            "Search custom emoji",
            "The workspace's custom emoji whose name matches `query`. Same `workspace` choice as \
                `slack_search_public`.",
            schema_for_type::<SearchArgs>,
            |state, args| search(state, args, "slack_search_emojis"),
        ),
        spec(
            "slack_read_file",
            "Read a Slack file",
            "One file shared in Slack: its text, or for a picture (PNG, JPEG, GIF or WebP, up to \
                5 MB) its details plus the picture itself as an image block; `results[].images` \
                lists them and `images_skipped` says why one was left out. Long text is paged with \
                `max_chars` and `offset`; the result gives `total_chars` and `next_offset`. `file_id` is a \
                qualified `F…` ID from another slack_* tool (message reads list shared files).",
            schema_for_type::<FileArgs>,
            read_file,
        ),
        spec(
            "slack_read_canvas",
            "Read a Slack canvas",
            "One canvas as Markdown, with its section IDs. `canvas_id` is a qualified `F…` ID.",
            schema_for_type::<CanvasArgs>,
            read_canvas,
        ),
        spec(
            "slack_read_list",
            "Read a Slack list",
            "The items of one Slack list. `list_id` is a qualified `F…` ID.",
            schema_for_type::<ListIdArgs>,
            read_list,
        ),
    ];
    tools.push(super::scheduled::list_tool());
    tools
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MessageArgs {
    /// Qualified channel ID.
    pub channel_id: String,
    /// Timestamp of the message.
    pub message_ts: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MembersArgs {
    /// Qualified channel ID.
    pub channel_id: String,
    /// Members per page, 1 to 100.
    #[serde(default)]
    #[schemars(range(min = 1, max = 100))]
    pub limit: Option<u32>,
    /// `next_cursor` of the previous page.
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FileArgs {
    /// Qualified file ID (`T…/F…` or `E…/F…`).
    pub file_id: String,
    /// Chars of text to return, 1 to 200000. Default 20000.
    #[serde(default)]
    #[schemars(range(min = 1, max = 200_000))]
    pub max_chars: Option<usize>,
    /// Char offset to start from; use `next_offset` of the previous call. Default 0.
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CanvasArgs {
    /// Qualified canvas ID (`T…/F…` or `E…/F…`).
    pub canvas_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListIdArgs {
    /// Qualified list ID (`T…/F…` or `E…/F…`).
    pub list_id: String,
    /// `next_cursor` of the previous page.
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct NoArgs {}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResolveArgs {
    /// A permalink, a qualified ID, or `ID@domain`.
    pub reference: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchArgs {
    /// Slack search text.
    pub query: String,
    #[doc = "Workspace to search: its `qualifier`, `team_id` or `domain` from `slack_list_workspaces`, or \"all\" for every exposed workspace. Default: the default workspace."]
    #[serde(default)]
    pub workspace: Option<String>,
    /// Results per workspace, 1 to 20.
    #[serde(default)]
    #[schemars(range(min = 1, max = 20))]
    pub limit: Option<u32>,
    /// `next_cursor` of the previous page (same query and workspace).
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MessageSearchArgs {
    /// Slack search text.
    pub query: String,
    #[doc = "Workspace to search: its `qualifier`, `team_id` or `domain` from `slack_list_workspaces`, or \"all\" for every exposed workspace. Default: the default workspace."]
    #[serde(default)]
    pub workspace: Option<String>,
    /// Include private channels, DMs and group DMs. Default false.
    #[serde(default)]
    pub private: bool,
    /// Results per workspace, 1 to 20.
    #[serde(default)]
    #[schemars(range(min = 1, max = 20))]
    pub limit: Option<u32>,
    /// Slack's full text instead of compact lines. Default false.
    #[serde(default)]
    pub verbose: bool,
    /// Chars of each match's excerpt, 1 to 2000. Default 200.
    #[serde(default)]
    #[schemars(range(min = 1, max = 2_000))]
    pub max_excerpt_chars: Option<usize>,
    /// `next_cursor` of the previous page (same query, workspace and `private`).
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListArgs {
    #[doc = "Workspace: its `qualifier`, `team_id` or `domain`, or \"all\". Default: the default workspace."]
    #[serde(default)]
    pub workspace: Option<String>,
    /// Channels per workspace, 1 to 100.
    #[serde(default)]
    #[schemars(range(min = 1, max = 100))]
    pub limit: Option<u32>,
    /// `next_cursor` of the previous page.
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadChannelArgs {
    /// Qualified channel ID (`T…/C…` or `E…/C…`).
    pub channel_id: String,
    /// Messages per page, 1 to 100.
    #[serde(default)]
    #[schemars(range(min = 1, max = 100))]
    pub limit: Option<u32>,
    /// Only messages after this Slack timestamp.
    #[serde(default)]
    pub oldest: Option<String>,
    /// Only messages before this Slack timestamp.
    #[serde(default)]
    pub latest: Option<String>,
    /// Fields to return. Default ts, author, text.
    #[serde(default)]
    pub fields: Option<Vec<String>>,
    /// Cut texts after this many chars. 0: no limit. Default 2000.
    #[serde(default)]
    pub max_message_chars: Option<usize>,
    /// `next_cursor` of the previous page.
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadThreadArgs {
    /// Qualified channel ID.
    pub channel_id: String,
    /// Timestamp of the thread's parent message.
    pub message_ts: String,
    /// Replies per page, 1 to 100.
    #[serde(default)]
    #[schemars(range(min = 1, max = 100))]
    pub limit: Option<u32>,
    /// Fields per message: any of ts, author, time, text, reactions, files, replies, permalink. Default ts, author, text.
    #[serde(default)]
    pub fields: Option<Vec<String>>,
    /// Cut texts after this many chars. 0: no limit. Default 2000.
    #[serde(default)]
    pub max_message_chars: Option<usize>,
    /// `next_cursor` of the previous page.
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileArgs {
    /// Qualified user ID. Default: the user themself.
    #[serde(default)]
    pub user_id: Option<String>,
    #[doc = "Workspace for the user's own profile. Ignored when `user_id` is qualified."]
    #[serde(default)]
    pub workspace: Option<String>,
}

pub(crate) fn validation(message: impl Into<String>) -> AppError {
    AppError::new(
        "validation",
        format!("Invalid arguments: {}", message.into()),
    )
}

/// The workspaces the user ticked in Settings → Agents, in priority order.
pub(crate) fn exposed(state: &AppState) -> Result<(Vec<Exposed>, usize), AppError> {
    let allowed = config::load(&state.store)?.slack_workspaces;
    let accounts = crate::slack::workspace_accounts(&state.store)?;
    let mut shown = Vec::new();
    let mut hidden = 0;
    for ws in crate::slack::workspace_list(state)? {
        if !allowed.contains(&ws.team_id) || !ws.enabled {
            hidden += 1;
            continue;
        }
        let Some(account) = accounts.iter().find(|a| a.id.0 == ws.id).cloned() else {
            continue;
        };
        let enterprise_id = state.slack_proxy.enterprise(state, &account);
        let scopes_missing = state.slack_proxy.scopes_missing(state, &account);
        shown.push(Exposed {
            scopes_missing,
            account,
            team_id: ws.team_id,
            domain: ws.domain,
            name: ws.team_name,
            user_name: ws.user_name,
            signed_in: ws.signed_in,
            enterprise_id,
        });
    }
    Ok((shown, hidden))
}

fn none_exposed() -> AppError {
    AppError::new(
        "not_found",
        "No Slack workspace is exposed to agents. The user can tick one in PR Nexus → Settings → MCP server.",
    )
}

pub(crate) fn matches(ws: &Exposed, key: &str) -> bool {
    let key = key.trim();
    ws.qualifier() == key || ws.team_id == key || ws.domain.eq_ignore_ascii_case(key)
}

/// The workspaces `workspace` names: the default one when absent.
fn pick(all: Vec<Exposed>, workspace: Option<&str>) -> Result<Vec<Exposed>, AppError> {
    match workspace.map(str::trim).filter(|w| !w.is_empty()) {
        None => all.into_iter().take(1).collect::<Vec<_>>().pipe_nonempty(),
        Some(w) if w.eq_ignore_ascii_case("all") => all.pipe_nonempty(),
        Some(w) => {
            let found: Vec<Exposed> = all.into_iter().filter(|ws| matches(ws, w)).collect();
            if found.is_empty() {
                return Err(validation(format!(
                    "workspace {w:?} is not one slack_list_workspaces returns"
                )));
            }
            Ok(found.into_iter().take(1).collect())
        }
    }
}

trait NonEmpty: Sized {
    fn pipe_nonempty(self) -> Result<Self, AppError>;
}

impl NonEmpty for Vec<Exposed> {
    fn pipe_nonempty(self) -> Result<Self, AppError> {
        if self.is_empty() {
            Err(none_exposed())
        } else {
            Ok(self)
        }
    }
}

/// The one workspace a (possibly qualified) ID belongs to, and the bare ID.
fn owner_of(all: Vec<Exposed>, value: &str, field: &str) -> Result<(Exposed, String), AppError> {
    let id = ids::parse(value)
        .ok_or_else(|| validation(format!("{field} {value:?} is not a Slack ID")))?;
    match id.qualifier {
        Some(q) => {
            let ws = all
                .into_iter()
                .find(|ws| ws.qualifier() == q || ws.team_id == q)
                .ok_or_else(|| {
                    validation(format!("{field}: workspace {q} is not exposed to agents"))
                })?;
            Ok((ws, id.id))
        }
        None if all.len() == 1 => Ok((all.into_iter().next().expect("one"), id.id)),
        None if all.is_empty() => Err(none_exposed()),
        None => Err(validation(format!(
            "{field} needs its workspace: pass the qualified ID (`<qualifier>/{}`) another slack_* tool returned",
            id.id
        ))),
    }
}

static CURSOR_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:[Uu]se cursor:? *"(?P<a>[^"\s]+)"|cursor `(?P<b>[^`\s]+)`|"next_cursor": *"(?P<c>[^"\s]+)")"#)
        .expect("cursor pattern")
});

/// The readable part of an official reply and its next-page cursor.
pub fn unwrap_reply(text: &str) -> (String, Option<String>) {
    let mut content = Vec::new();
    let mut paging = String::new();
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => {
            for (key, value) in map {
                let text = match value {
                    Value::String(s) => s,
                    other => other.to_string(),
                };
                if key == "pagination_info" || key == "next_cursor" {
                    paging.push_str(&format!("\"next_cursor\": \"{text}\" {text}\n"));
                } else {
                    content.push(text);
                }
            }
        }
        _ => content.push(text.to_owned()),
    }
    let mut body = content.join("\n\n");
    let cursor = CURSOR_TEXT
        .captures(&paging)
        .or_else(|| CURSOR_TEXT.captures(&body))
        .and_then(|caps| caps.name("a").or(caps.name("b")).or(caps.name("c")))
        .map(|m| m.as_str().to_owned())
        .filter(|c| !c.is_empty() && c != "null");
    // The upstream paging hint names a cursor agents must not use directly.
    body = body
        .lines()
        .filter(|line| !CURSOR_TEXT.is_match(line))
        .collect::<Vec<_>>()
        .join("\n");
    (body.trim().to_owned(), cursor)
}

/// Run `tool` on each workspace (at most [`FANOUT`] at once) and shape the
/// reply. `build` makes each workspace's upstream arguments.
pub(crate) fn run(
    state: &AppState,
    tool: &str,
    targets: Vec<Exposed>,
    cursor_arg: Option<&str>,
    build: impl Fn(&Exposed) -> JsonObject + Sync,
) -> Result<Value, AppError> {
    let key = state.slack_proxy.key;
    let previous = cursor_arg
        .map(|text| cursor::decode(&key, tool, text))
        .transpose()?;
    let targets: Vec<Exposed> = match &previous {
        // A follow-up page only asks the workspaces that had more.
        Some(prev) => targets
            .into_iter()
            .filter(|ws| matches!(prev.pages.get(ws.qualifier()), Some(Some(_))))
            .collect(),
        None => targets,
    };
    if let Some(prev) = &previous
        && targets.is_empty()
        && prev.has_more()
    {
        return Err(validation("cursor belongs to another workspace choice"));
    }
    let mut outcomes = Vec::with_capacity(targets.len());
    for chunk in targets.chunks(FANOUT) {
        let batch: Vec<_> = std::thread::scope(|scope| {
            let handles: Vec<_> = chunk
                .iter()
                .map(|ws| {
                    let mut arguments = build(ws);
                    if let Some(page) = previous
                        .as_ref()
                        .and_then(|prev| prev.pages.get(ws.qualifier()).cloned().flatten())
                    {
                        arguments.insert("cursor".into(), Value::String(page));
                    }
                    scope.spawn(move || state.slack_proxy.call(state, ws, tool, arguments))
                })
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|_| Err(AppError::new("internal", "Slack call panicked")))
                })
                .collect()
        });
        outcomes.extend(chunk.iter().cloned().zip(batch));
    }
    let mut results = Vec::new();
    let mut errors = Vec::new();
    let mut pages = BTreeMap::new();
    let mut pictures = images::Collected::default();
    let caller = super::session::current();
    for (ws, outcome) in outcomes {
        match outcome {
            Ok(reply) => {
                state
                    .slack_proxy
                    .note_read(caller.session.as_deref(), ws.qualifier());
                let (content, next) = unwrap_reply(&reply.text);
                let content = ids::qualify_text(ws.qualifier(), &content);
                pages.insert(ws.qualifier().to_owned(), next);
                let mut result = json!({ "workspace": workspace_ref(&ws), "content": content });
                if !reply.images.is_empty() {
                    let (kept, skipped): (Vec<_>, Vec<_>) = reply
                        .images
                        .iter()
                        .map(|image| pictures.admit(image))
                        .partition(Result::is_ok);
                    result["images"] = kept.into_iter().filter_map(Result::ok).collect();
                    result["images_skipped"] =
                        skipped.into_iter().filter_map(Result::err).collect();
                }
                results.push(result);
            }
            Err(err) => {
                errors.push(json!({
                    "workspace": workspace_ref(&ws),
                    "kind": err.kind,
                    "message": err.message,
                    "retry_at": err.retry_at,
                }));
            }
        }
    }
    if results.is_empty()
        && let Some(first) = errors.first()
        && errors.len() == 1
    {
        let mut err = AppError::new(
            first["kind"].as_str().unwrap_or("api"),
            first["message"].as_str().unwrap_or_default(),
        );
        err.retry_at = first["retry_at"].as_str().map(str::to_owned);
        return Err(err);
    }
    let next = Composite {
        tool: tool.to_owned(),
        pages,
    };
    let mut value = json!({
        "untrusted_content": true,
        "results": results,
        "partial": !errors.is_empty(),
        "errors": errors,
        "next_cursor": next.has_more().then(|| cursor::encode(&key, &next)),
    });
    pictures.attach(&mut value);
    Ok(value)
}

pub(crate) fn workspace_ref(ws: &Exposed) -> Value {
    json!({
        "qualifier": ws.qualifier(),
        "team_id": ws.team_id,
        "domain": ws.domain,
        "name": ws.name,
    })
}

fn object(pairs: impl IntoIterator<Item = (&'static str, Option<Value>)>) -> JsonObject {
    pairs
        .into_iter()
        .filter_map(|(k, v)| v.map(|v| (k.to_owned(), v)))
        .collect()
}

fn list_workspaces(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let NoArgs {} = parse(arguments)?;
    let settings = config::load(&state.store)?;
    let (all, hidden) = exposed(state)?;
    let workspaces: Vec<Value> = all
        .iter()
        .enumerate()
        .map(|(i, ws)| {
            json!({
                "qualifier": ws.qualifier(),
                "team_id": ws.team_id,
                "enterprise_id": ws.enterprise_id,
                "domain": ws.domain,
                "name": ws.name,
                "user_name": ws.user_name,
                "status": if ws.signed_in { "ready" } else { "needs_sign_in" },
                "is_default": i == 0,
                "capabilities": {
                    "reads": true,
                    "private_search": settings.slack_private_search,
                },
                "scopes_missing": ws.scopes_missing,
                "reauth_hint": (!ws.scopes_missing.is_empty()).then_some(
                    "Some slack_* tools may fail with Slack's missing_scope error. To fix it, ask the user to click \
                     Sign in again next to this workspace in PR Nexus → Settings → MCP server.",
                ),
            })
        })
        .collect();
    Ok(json!({ "workspaces": workspaces, "hidden_count": hidden }))
}

pub(super) fn resolve(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let ResolveArgs { reference } = parse(arguments)?;
    let (all, _) = exposed(state)?;
    let reference = reference.trim();
    if let Some(link) = ids::parse_permalink(reference) {
        let ws = all
            .iter()
            .find(|ws| {
                if link.enterprise {
                    ws.enterprise_id.is_some()
                        && (ws.domain.eq_ignore_ascii_case(&link.label)
                            || ws.domain.starts_with(&format!("{}-", link.label)))
                } else {
                    ws.domain.eq_ignore_ascii_case(&link.label)
                }
            })
            .ok_or_else(|| {
                AppError::new(
                    "not_found",
                    "That link's workspace is not exposed to agents.",
                )
            })?;
        let channel = format!("{}/{}", ws.qualifier(), link.channel_id);
        let (thread, message) = match (&link.thread_ts, &link.message_ts) {
            (Some(parent), Some(ts)) => (Some(parent.clone()), Some(ts.clone())),
            (None, Some(ts)) => (Some(ts.clone()), Some(ts.clone())),
            _ => (None, None),
        };
        return Ok(json!({
            "workspace": workspace_ref(ws),
            "channel_id": channel,
            "message_ts": message,
            "read_thread": thread.map(|ts| json!({ "channel_id": channel, "message_ts": ts })),
        }));
    }
    let (id, ws) = if let Some((id, domain)) = reference.split_once('@') {
        let ws = all
            .iter()
            .find(|ws| ws.domain.eq_ignore_ascii_case(domain.trim()))
            .cloned()
            .ok_or_else(|| {
                AppError::new("not_found", "That workspace is not exposed to agents.")
            })?;
        let bare = ids::parse(id)
            .filter(|r| r.qualifier.is_none())
            .ok_or_else(|| {
                validation("reference is not a permalink, a qualified ID or ID@domain")
            })?;
        (bare.id, ws)
    } else {
        let (ws, id) = owner_of(all, reference, "reference")?;
        (id, ws)
    };
    let kind = match id.as_bytes()[0] {
        b'C' | b'G' => "channel",
        b'D' => "direct_message",
        b'U' | b'W' => "user",
        b'F' => "file",
        _ => "bot",
    };
    Ok(json!({
        "workspace": workspace_ref(&ws),
        "kind": kind,
        "id": format!("{}/{id}", ws.qualifier()),
    }))
}

/// The old name of private search, merged into `slack_search_public` with
/// `private: true`. Still callable, never listed.
pub const LEGACY_PRIVATE_SEARCH: &str = "slack_search_public_and_private";

fn search_messages(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    message_search(state, arguments, false)
}

/// `slack_search_public`, or its old private name (`legacy_private`).
pub(crate) fn message_search(
    state: &AppState,
    arguments: JsonObject,
    legacy_private: bool,
) -> Result<Value, AppError> {
    let mut args: MessageSearchArgs = parse(arguments)?;
    if legacy_private {
        args.private = true;
    }
    if args.query.trim().is_empty() {
        return Err(validation("query is empty"));
    }
    if args.limit.is_some_and(|l| !(1..=20).contains(&l)) {
        return Err(validation("limit must be 1 to 20"));
    }
    let excerpt = args
        .max_excerpt_chars
        .unwrap_or(super::compact::SEARCH_EXCERPT_CHARS);
    if !(1..=super::compact::SEARCH_MAX_EXCERPT_CHARS).contains(&excerpt) {
        return Err(validation("max_excerpt_chars must be 1 to 2000"));
    }
    let settings = config::load(&state.store)?;
    if args.private {
        if !settings.allows(crate::mcp::Capability::SlackPrivateSearch) {
            return Err(AppError::new(
                "forbidden",
                "Private Slack search is turned off in PR Nexus Settings → MCP server (Slack private search).",
            ));
        }
        if !settings.tool_selected(
            crate::mcp::Capability::SlackPrivateSearch,
            LEGACY_PRIVATE_SEARCH,
        ) {
            return Err(AppError::new(
                "forbidden",
                "Private Slack search is switched off under Permissions in PR Nexus Settings → MCP server.",
            ));
        }
    }
    let tool = if args.private {
        LEGACY_PRIVATE_SEARCH
    } else {
        "slack_search_public"
    };
    let (all, _) = exposed(state)?;
    let targets = pick(all, args.workspace.as_deref())?;
    let mut value = run(state, tool, targets, args.cursor.as_deref(), |_| {
        object([
            ("query", Some(json!(args.query))),
            ("limit", args.limit.map(|l| json!(l))),
        ])
    })?;
    if let Some(results) = value["results"].as_array_mut() {
        for result in results.iter_mut() {
            let Some(content) = result["content"].as_str().map(str::to_owned) else {
                continue;
            };
            if args.verbose {
                continue;
            }
            if let Some(hits) = super::compact::parse_search(&content) {
                result["content"] = json!(super::compact::search_lines(&hits, excerpt));
                result["matches"] = json!(hits.len());
                result["format"] = json!("channel (id) | ts | author | excerpt | permalink");
            }
        }
    }
    lift_single_workspace(&mut value);
    Ok(value)
}

fn search(state: &AppState, arguments: JsonObject, tool: &str) -> Result<Value, AppError> {
    let args: SearchArgs = parse(arguments)?;
    if args.query.trim().is_empty() {
        return Err(validation("query is empty"));
    }
    if args.limit.is_some_and(|l| !(1..=20).contains(&l)) {
        return Err(validation("limit must be 1 to 20"));
    }
    let (all, _) = exposed(state)?;
    let targets = pick(all, args.workspace.as_deref())?;
    run(state, tool, targets, args.cursor.as_deref(), |_| {
        object([
            ("query", Some(json!(args.query))),
            ("limit", args.limit.map(|l| json!(l))),
        ])
    })
}

fn list_user_channels(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let args: ListArgs = parse(arguments)?;
    if args.limit.is_some_and(|l| !(1..=100).contains(&l)) {
        return Err(validation("limit must be 1 to 100"));
    }
    let (all, _) = exposed(state)?;
    let targets = pick(all, args.workspace.as_deref())?;
    run(
        state,
        "slack_list_user_channels",
        targets,
        args.cursor.as_deref(),
        |_| object([("limit", args.limit.map(|l| json!(l)))]),
    )
}

fn read_channel(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let args: ReadChannelArgs = parse(arguments)?;
    if args.limit.is_some_and(|l| !(1..=100).contains(&l)) {
        return Err(validation("limit must be 1 to 100"));
    }
    let shape = message_shape(args.fields.as_deref(), args.max_message_chars)?;
    let (all, _) = exposed(state)?;
    let (ws, channel) = owner_of(all, &args.channel_id, "channel_id")?;
    run(
        state,
        "slack_read_channel",
        vec![ws],
        args.cursor.as_deref(),
        |_| {
            object([
                ("channel_id", Some(json!(channel))),
                ("limit", args.limit.map(|l| json!(l))),
                ("oldest", args.oldest.clone().map(Value::String)),
                ("latest", args.latest.clone().map(Value::String)),
            ])
        },
    )
    .map(|value| shape_messages(value, &shape))
}

fn read_thread(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let args: ReadThreadArgs = parse(arguments)?;
    if args.limit.is_some_and(|l| !(1..=100).contains(&l)) {
        return Err(validation("limit must be 1 to 100"));
    }
    let shape = message_shape(args.fields.as_deref(), args.max_message_chars)?;
    let (all, _) = exposed(state)?;
    let (ws, channel) = owner_of(all, &args.channel_id, "channel_id")?;
    run(
        state,
        "slack_read_thread",
        vec![ws],
        args.cursor.as_deref(),
        |_| {
            object([
                ("channel_id", Some(json!(channel))),
                ("message_ts", Some(json!(args.message_ts))),
                ("limit", args.limit.map(|l| json!(l))),
            ])
        },
    )
    .map(|value| shape_messages(value, &shape))
}

struct MessageShape {
    fields: Vec<String>,
    max_chars: usize,
}

fn message_shape(
    fields: Option<&[String]>,
    max_message_chars: Option<usize>,
) -> Result<MessageShape, AppError> {
    let fields = match fields {
        None => super::compact::DEFAULT_FIELDS
            .iter()
            .map(|f| (*f).to_owned())
            .collect(),
        Some([]) => return Err(validation("fields is empty")),
        Some(fields) => {
            for field in fields {
                if !super::compact::FIELDS.contains(&field.as_str()) {
                    return Err(validation(format!(
                        "fields: {field:?} is not one of {}",
                        super::compact::FIELDS.join(", ")
                    )));
                }
            }
            fields.to_vec()
        }
    };
    Ok(MessageShape {
        fields,
        max_chars: max_message_chars.unwrap_or(super::compact::MESSAGE_DEFAULT_CHARS),
    })
}

/// Replace each result's text with `messages`, when Slack's text parses.
fn shape_messages(mut value: Value, shape: &MessageShape) -> Value {
    if let Some(results) = value["results"].as_array_mut() {
        for result in results.iter_mut() {
            let Some(content) = result["content"].as_str().map(str::to_owned) else {
                continue;
            };
            if let Some(messages) = super::compact::parse_messages(&content) {
                result["messages"] = json!(super::compact::render_messages(
                    &messages,
                    &shape.fields,
                    shape.max_chars
                ));
                if let Some(map) = result.as_object_mut() {
                    map.remove("content");
                }
            } else {
                // Unknown shape: keep the text, still bounded.
                result["content"] = json!(super::compact::cut_message(&content, shape.max_chars));
            }
        }
    }
    lift_single_workspace(&mut value);
    value
}

/// One workspace and no error: name the workspace once, at the top.
fn lift_single_workspace(value: &mut Value) {
    let single = value["results"].as_array().is_some_and(|r| r.len() == 1)
        && value["errors"].as_array().is_none_or(Vec::is_empty);
    if !single {
        return;
    }
    if let Some(workspace) = value["results"][0].get("workspace").cloned() {
        value["workspace"] = workspace;
        value["results"][0]
            .as_object_mut()
            .map(|r| r.remove("workspace"));
    }
}

fn read_user_profile(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let args: ProfileArgs = parse(arguments)?;
    let (all, _) = exposed(state)?;
    let (ws, user) = match &args.user_id {
        Some(user) => {
            let (ws, id) = owner_of(all, user, "user_id")?;
            (ws, Some(id))
        }
        None => (
            pick(all, args.workspace.as_deref())?
                .into_iter()
                .next()
                .expect("pick returns one"),
            None,
        ),
    };
    if args
        .workspace
        .as_deref()
        .is_some_and(|w| w.eq_ignore_ascii_case("all"))
    {
        return Err(validation(
            "workspace \"all\" does not apply to one profile",
        ));
    }
    run(state, "slack_read_user_profile", vec![ws], None, |_| {
        object([("user_id", user.clone().map(Value::String))])
    })
}

fn get_reactions(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let args: MessageArgs = parse(arguments)?;
    let (all, _) = exposed(state)?;
    let (ws, channel) = owner_of(all, &args.channel_id, "channel_id")?;
    run(state, "slack_get_reactions", vec![ws], None, |_| {
        object([
            ("channel_id", Some(json!(channel))),
            ("message_ts", Some(json!(args.message_ts))),
        ])
    })
}

fn list_channel_members(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let args: MembersArgs = parse(arguments)?;
    if args.limit.is_some_and(|l| !(1..=100).contains(&l)) {
        return Err(validation("limit must be 1 to 100"));
    }
    let (all, _) = exposed(state)?;
    let (ws, channel) = owner_of(all, &args.channel_id, "channel_id")?;
    run(
        state,
        "slack_list_channel_members",
        vec![ws],
        args.cursor.as_deref(),
        |_| {
            object([
                ("channel_id", Some(json!(channel))),
                ("limit", args.limit.map(|l| json!(l))),
            ])
        },
    )
}

/// Files, canvases and lists: one qualified `F…` ID sent as `field`.
fn read_file_like(
    state: &AppState,
    tool: &str,
    field: &'static str,
    value: &str,
    cursor: Option<&str>,
) -> Result<Value, AppError> {
    let (all, _) = exposed(state)?;
    let (ws, id) = owner_of(all, value, field)?;
    if !id.starts_with('F') {
        return Err(validation(format!("{field} must be a file ID (`F…`)")));
    }
    run(state, tool, vec![ws], cursor, |_| {
        object([(field, Some(json!(id)))])
    })
}

fn read_file(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let FileArgs {
        file_id,
        max_chars,
        offset,
    } = parse(arguments)?;
    let max_chars = max_chars.unwrap_or(super::compact::FILE_DEFAULT_CHARS);
    if !(1..=super::compact::FILE_MAX_CHARS).contains(&max_chars) {
        return Err(validation("max_chars must be 1 to 200000"));
    }
    let mut value = read_file_like(state, "slack_read_file", "file_id", &file_id, None)?;
    if let Some(results) = value["results"].as_array_mut() {
        for result in results.iter_mut() {
            let Some(content) = result["content"].as_str().map(str::to_owned) else {
                continue;
            };
            let window = super::compact::window(&content, offset.unwrap_or(0), max_chars);
            if let (Some(map), Some(window)) = (result.as_object_mut(), window.as_object()) {
                for (key, item) in window {
                    map.insert(key.clone(), item.clone());
                }
            }
        }
    }
    lift_single_workspace(&mut value);
    Ok(value)
}

fn read_canvas(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let CanvasArgs { canvas_id } = parse(arguments)?;
    read_file_like(state, "slack_read_canvas", "canvas_id", &canvas_id, None)
}

fn read_list(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let ListIdArgs { list_id, cursor } = parse(arguments)?;
    read_file_like(
        state,
        "slack_read_list",
        "list_id",
        &list_id,
        cursor.as_deref(),
    )
}
