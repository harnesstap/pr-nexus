//! The Slack tools over the `acme` fixtures: two workspaces, `acme` and
//! the Grid one `acme-labs`. Nothing here reaches Slack.

use std::sync::Arc;

use chrono::Utc;
use pr_nexus_core::domain::{Account, AccountId, AccountKind, AuthMode};
use pr_nexus_core::error::ProviderError;
use pr_nexus_providers::slack_mcp::ToolCaller;
use pr_nexus_providers::slack_mcp::schema::ToolOutput;
use rmcp::model::JsonObject;
use serde_json::{Value, json};

use super::cursor::{self, Composite};
use super::elicit::{self, Outcome};
use super::fixtures::{Canned, Fixtures, GRID_ORG, GRID_TEAM};
use super::ids;
use super::sends::{Held, hold};
use super::session::{Answer, Ask, Caller};
use super::tools::unwrap_reply;
use super::upstream::{Exposed, Upstream};
use crate::error::AppError;
use crate::mcp::config::SlackSendMode;
use crate::mcp::{McpSettings, config};
use crate::state::AppState;

const ACME: &str = "T0ACME0001";

fn account(team: &str, domain: &str, name: &str) -> Account {
    Account {
        id: AccountId(0),
        kind: AccountKind::Slack,
        display_name: name.into(),
        host: format!("{domain}.slack.com"),
        external_id: format!("{team}:U0ALICE01"),
        slack_workspace: Some(domain.into()),
        login: "alice".into(),
        auth_mode: AuthMode::SlackMcpOauth,
        keychain_key: Some(format!("slack-{domain}")),
        created_at: Utc::now(),
    }
}

struct Env {
    state: Arc<AppState>,
    _dir: tempfile::TempDir,
}

/// Both workspaces signed in; `allowed` exposed, Slack reads on.
fn env(allowed: &[&str], upstream: Arc<dyn Upstream>) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::for_tests(&dir.path().join("test.db"), true);
    state
        .store
        .insert_account(account(ACME, "acme", "Acme"))
        .unwrap();
    state
        .store
        .insert_account(account(GRID_TEAM, "acme-labs", "Acme Labs"))
        .unwrap();
    config::save(
        &state.store,
        &McpSettings {
            enabled: true,
            slack_reads: true,
            slack_workspaces: allowed.iter().map(|s| (*s).to_owned()).collect(),
            ..McpSettings::default()
        },
    )
    .unwrap();
    state.slack_proxy.set_upstream(upstream);
    Env {
        state: Arc::new(state),
        _dir: dir,
    }
}

fn both() -> Env {
    env(&[ACME, GRID_TEAM], Arc::new(Fixtures))
}

fn call(env: &Env, tool: &str, arguments: Value) -> Result<Value, AppError> {
    let spec = super::slack_tools()
        .into_iter()
        .chain(super::sends::send_tools())
        .find(|spec| spec.name == tool)
        .unwrap_or_else(|| panic!("no tool {tool}"));
    let Value::Object(arguments) = arguments else {
        panic!("arguments must be an object")
    };
    // Most tests act as one session-based (2025-*) client; stateless
    // `2026-07-28` callers are covered over HTTP in `mcp::tests`.
    if super::session::current().session.is_some() {
        return (spec.handler)(&env.state, arguments);
    }
    as_session("s1", || (spec.handler)(&env.state, arguments))
}

/// The app-side sequential id of the proposal an agent knows by `proposal_id`.
fn app_id(env: &Env, token: &Value) -> u64 {
    let token = token.as_str().expect("proposal_id is a string");
    super::sends::list(&env.state)
        .into_iter()
        .find(|proposal| proposal.token == token)
        .expect("proposal exists")
        .id
}

/// Fixtures, except `acme-labs` fails with a rate limit.
struct LabsDown;

impl Upstream for LabsDown {
    fn caller(&self, state: &AppState, ws: &Exposed) -> Result<Arc<dyn ToolCaller>, AppError> {
        if ws.domain == "acme-labs" {
            return Ok(Arc::new(Failing));
        }
        Fixtures.caller(state, ws)
    }
    fn enterprise(&self, state: &AppState, account: &Account) -> Option<String> {
        Fixtures.enterprise(state, account)
    }
    fn granted_scopes(&self, _state: &AppState, _account: &Account) -> Option<Vec<String>> {
        None
    }
}

/// Fixtures, but `acme-labs` signed in before the agent-read scopes.
struct LabsOldGrant;

/// Slack's own answer when a grant lacks `canvases:read`.
struct NoCanvasScope(Arc<dyn ToolCaller>);

impl ToolCaller for NoCanvasScope {
    fn call(&self, tool: &str, arguments: JsonObject) -> Result<ToolOutput, ProviderError> {
        if tool == "slack_read_canvas" {
            return Err(ProviderError::Forbidden("missing_scope".into()));
        }
        self.0.call(tool, arguments)
    }
}

impl Upstream for LabsOldGrant {
    fn caller(&self, state: &AppState, ws: &Exposed) -> Result<Arc<dyn ToolCaller>, AppError> {
        let inner = Fixtures.caller(state, ws)?;
        Ok(if ws.account.slack_team_id() == Some(GRID_TEAM) {
            Arc::new(NoCanvasScope(inner))
        } else {
            inner
        })
    }
    fn enterprise(&self, state: &AppState, account: &Account) -> Option<String> {
        Fixtures.enterprise(state, account)
    }
    fn granted_scopes(&self, _state: &AppState, account: &Account) -> Option<Vec<String>> {
        let all = pr_nexus_providers::slack_mcp::USER_SCOPES.iter();
        Some(if account.slack_team_id() == Some(GRID_TEAM) {
            all.take(9).map(|s| (*s).to_owned()).collect()
        } else {
            all.map(|s| (*s).to_owned()).collect()
        })
    }
}

struct Failing;

impl ToolCaller for Failing {
    fn call(&self, _tool: &str, _arguments: JsonObject) -> Result<ToolOutput, ProviderError> {
        Err(ProviderError::Unsupported("acme-labs is down".into()))
    }
}

#[test]
fn ids_are_qualified_only_where_slack_prints_them() {
    let text =
        "Channel: #x (ID: C0ACME0001)\nThanks <@U0ACME0001> in <#C0ACME0002>, see C0ACME0009";
    let out = ids::qualify_text(ACME, text);
    assert!(out.contains("(ID: T0ACME0001/C0ACME0001)"));
    assert!(out.contains("<@T0ACME0001/U0ACME0001>"));
    assert!(out.contains("<#T0ACME0001/C0ACME0002>"));
    assert!(out.ends_with("see C0ACME0009"), "{out}");
}

#[test]
fn ids_parse_qualified_bare_and_reject_the_rest() {
    let q = ids::parse("E0ACMELAB1/C0ACMELAB01").unwrap();
    assert_eq!(q.qualifier.as_deref(), Some(GRID_ORG));
    assert_eq!(q.id, "C0ACMELAB01");
    assert_eq!(ids::parse(" C0ACME0001 ").unwrap().qualifier, None);
    assert!(ids::parse("general").is_none());
    assert!(ids::parse("T0ACME0001/").is_none());
}

#[test]
fn permalinks_give_channel_message_and_thread() {
    let link = ids::parse_permalink(
        "https://acme.slack.com/archives/C0ACME0001/p1761055380000100?thread_ts=1761055000.000050&cid=C0ACME0001",
    )
    .unwrap();
    assert_eq!(link.label, "acme");
    assert!(!link.enterprise);
    assert_eq!(link.message_ts.as_deref(), Some("1761055380.000100"));
    assert_eq!(link.thread_ts.as_deref(), Some("1761055000.000050"));
    let grid =
        ids::parse_permalink("https://acme.enterprise.slack.com/archives/C0ACMELAB01").unwrap();
    assert!(grid.enterprise);
    assert_eq!(grid.message_ts, None);
    assert!(ids::parse_permalink("https://acme.example/archives/C0ACME0001").is_none());
}

#[test]
fn cursors_are_signed_and_bound_to_their_tool() {
    let key = [7u8; 32];
    let composite = Composite {
        tool: "slack_search_public".into(),
        pages: [(ACME.to_owned(), Some("page-2".to_owned()))].into(),
    };
    let text = cursor::encode(&key, &composite);
    let back = cursor::decode(&key, "slack_search_public", &text).unwrap();
    assert_eq!(back.pages, composite.pages);
    assert!(cursor::decode(&key, "slack_search_users", &text).is_err());
    assert!(cursor::decode(&[8u8; 32], "slack_search_public", &text).is_err());
    let (body, sig) = text.split_once('.').unwrap();
    let mut forged = body.to_owned();
    forged.push('A');
    assert!(cursor::decode(&key, "slack_search_public", &format!("{forged}.{sig}")).is_err());
}

#[test]
fn replies_unwrap_to_content_and_cursor() {
    let text = super::fixtures::reply("acme", "slack_search_public", &JsonObject::new()).unwrap();
    let (content, next) = unwrap_reply(&text);
    assert!(content.contains("# Search Results"));
    assert!(!content.contains("pagination_info"));
    assert_eq!(next.as_deref(), Some("page-2"));
    let canned = Canned {
        domain: "acme".into(),
    };
    let last = canned
        .call(
            "slack_search_public",
            json!({"cursor": "page-2"}).as_object().unwrap().clone(),
        )
        .unwrap();
    assert_eq!(unwrap_reply(&last.text).1, None);
}

#[test]
fn list_workspaces_shows_only_the_whitelist_with_grid_qualifiers() {
    let env = both();
    let list = call(&env, "slack_list_workspaces", json!({})).unwrap();
    let ws = list["workspaces"].as_array().unwrap();
    assert_eq!(ws.len(), 2);
    let labs = ws.iter().find(|w| w["domain"] == "acme-labs").unwrap();
    assert_eq!(labs["qualifier"], GRID_ORG);
    assert_eq!(labs["enterprise_id"], GRID_ORG);
    let acme = ws.iter().find(|w| w["domain"] == "acme").unwrap();
    assert_eq!(acme["qualifier"], ACME);

    let only = env_one();
    let list = call(&only, "slack_list_workspaces", json!({})).unwrap();
    assert_eq!(list["workspaces"].as_array().unwrap().len(), 1);
    assert_eq!(list["hidden_count"], 1);
}

fn env_one() -> Env {
    env(&[ACME], Arc::new(Fixtures))
}

#[test]
fn nothing_whitelisted_means_no_workspace() {
    let env = env(&[], Arc::new(Fixtures));
    let err = call(&env, "slack_search_public", json!({"query": "cache"})).unwrap_err();
    assert_eq!(err.kind, "not_found");
}

#[test]
fn search_all_fans_out_and_marks_untrusted() {
    let env = both();
    let reply = call(
        &env,
        "slack_search_public",
        json!({"query": "cache", "workspace": "all"}),
    )
    .unwrap();
    assert_eq!(reply["untrusted_content"], true);
    assert!(
        reply.get("note").is_none(),
        "the note lives in instructions"
    );
    assert_eq!(reply["partial"], false);
    let results = reply["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    let text = serde_json::to_string(results).unwrap();
    assert!(text.contains("T0ACME0001/C0ACME0001"));
    assert!(text.contains("E0ACMELAB1/C0ACMELAB0001"));
    assert!(
        !text.contains("@acme.example"),
        "compact lines drop author emails: {text}"
    );
    assert!(text.contains("| Ada Lovelace |"), "{text}");
    assert!(reply["next_cursor"].is_string());
}

#[test]
fn the_next_page_only_asks_workspaces_with_more() {
    let env = both();
    let first = call(
        &env,
        "slack_search_public",
        json!({"query": "cache", "workspace": "all"}),
    )
    .unwrap();
    let next = first["next_cursor"].as_str().unwrap();
    let second = call(
        &env,
        "slack_search_public",
        json!({"query": "cache", "workspace": "all", "cursor": next}),
    )
    .unwrap();
    let text = serde_json::to_string(&second["results"]).unwrap();
    assert!(text.contains("Release train"), "{text}");
    assert!(second["next_cursor"].is_null());
    let tampered = format!("{next}x");
    let err = call(
        &env,
        "slack_search_public",
        json!({"query": "cache", "workspace": "all", "cursor": tampered}),
    )
    .unwrap_err();
    assert_eq!(err.kind, "validation");
}

#[test]
fn a_failed_workspace_is_a_partial_result() {
    let env = env(&[ACME, GRID_TEAM], Arc::new(LabsDown));
    let reply = call(
        &env,
        "slack_search_channels",
        json!({"query": "reviews", "workspace": "all"}),
    )
    .unwrap();
    assert_eq!(reply["partial"], true);
    assert_eq!(reply["results"].as_array().unwrap().len(), 1);
    let errors = reply["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["workspace"]["domain"], "acme-labs");

    let alone = call(
        &env,
        "slack_search_channels",
        json!({"query": "reviews", "workspace": "acme-labs"}),
    );
    assert!(alone.is_err());
}

#[test]
fn reads_need_a_qualified_id_when_several_are_exposed() {
    let env = both();
    let err = call(
        &env,
        "slack_read_channel",
        json!({"channel_id": "C0ACME0001"}),
    )
    .unwrap_err();
    assert_eq!(err.kind, "validation");
    let ok = call(
        &env,
        "slack_read_channel",
        json!({"channel_id": "T0ACME0001/C0ACME0001"}),
    )
    .unwrap();
    assert_eq!(ok["workspace"]["domain"], "acme");
    let thread = call(
        &env,
        "slack_read_thread",
        json!({"channel_id": "E0ACMELAB1/C0ACMELAB0001", "message_ts": "1761055380.000100"}),
    )
    .unwrap();
    assert_eq!(thread["workspace"]["domain"], "acme-labs");

    let one = env_one();
    assert!(
        call(
            &one,
            "slack_read_channel",
            json!({"channel_id": "C0ACME0001"})
        )
        .is_ok()
    );
    let hidden = call(
        &one,
        "slack_read_channel",
        json!({"channel_id": "E0ACMELAB1/C0ACMELAB0001"}),
    )
    .unwrap_err();
    assert_eq!(hidden.kind, "validation");
}

#[test]
fn profiles_pass_slack_fields_through_unfiltered() {
    let env = both();
    let reply = call(
        &env,
        "slack_read_user_profile",
        json!({"user_id": "T0ACME0001/U0ACME0001"}),
    )
    .unwrap();
    let content = reply["results"][0]["content"].as_str().unwrap();
    assert!(content.contains("Email: ada@acme.example"), "{content}");
    assert!(content.contains("Phone: +1 555 0100"), "{content}");
    assert!(
        content.contains("User ID: T0ACME0001/U0ACME0001"),
        "{content}"
    );
}

#[test]
fn resolve_maps_permalinks_without_calling_slack() {
    let env = env(&[ACME, GRID_TEAM], Arc::new(LabsDown));
    let reply = call(
        &env,
        "slack_resolve",
        json!({"reference": "https://acme.slack.com/archives/C0ACME0001/p1761055380000100"}),
    )
    .unwrap();
    let text = reply.to_string();
    assert!(text.contains("T0ACME0001/C0ACME0001"), "{text}");
    assert!(text.contains("1761055380.000100"), "{text}");
}

#[test]
fn unknown_arguments_and_workspaces_are_refused() {
    let env = both();
    assert!(
        call(
            &env,
            "slack_search_users",
            json!({"query": "ada", "team": "x"})
        )
        .is_err()
    );
    let err = call(
        &env,
        "slack_search_users",
        json!({"query": "ada", "workspace": "acme-elsewhere"}),
    )
    .unwrap_err();
    assert_eq!(err.kind, "validation");
}

#[test]
fn descriptions_name_no_account() {
    for spec in super::slack_tools() {
        let text = format!("{} {}", spec.title, spec.description).to_lowercase();
        assert!(!text.contains("acme"), "{}", spec.name);
        assert!(!text.contains("enterprise.slack.com"), "{}", spec.name);
    }
}

fn content(reply: &Value) -> &str {
    reply["results"][0]["content"].as_str().unwrap()
}

#[test]
fn reactions_members_and_emoji_are_qualified_and_unfiltered() {
    let env = both();
    let reactions = call(
        &env,
        "slack_get_reactions",
        json!({ "channel_id": format!("{ACME}/C0ACME0001"), "message_ts": "1761055380.000100" }),
    )
    .unwrap();
    assert!(content(&reactions).contains(&format!("{ACME}/U0ACME0002")));
    assert_eq!(reactions["untrusted_content"], true);

    let members = call(
        &env,
        "slack_list_channel_members",
        json!({ "channel_id": format!("{GRID_ORG}/C0ACMELAB0001") }),
    )
    .unwrap();
    let text = content(&members);
    assert!(text.contains(&format!("(ID: {GRID_ORG}/U0ACMELAB0001)")));
    assert!(text.contains("@acme-labs.example"), "{text}");
    let next = members["next_cursor"].as_str().unwrap().to_owned();
    let page2 = call(
        &env,
        "slack_list_channel_members",
        json!({ "channel_id": format!("{GRID_ORG}/C0ACMELAB0001"), "cursor": next }),
    )
    .unwrap();
    assert!(content(&page2).contains("U0ACMELAB0003"));

    let emoji = call(
        &env,
        "slack_search_emojis",
        json!({ "query": "ship", "workspace": "all" }),
    )
    .unwrap();
    assert_eq!(emoji["results"].as_array().unwrap().len(), 2);
}

#[test]
fn files_canvases_and_lists_take_qualified_file_ids() {
    let env = both();
    for (tool, field, id) in [
        ("slack_read_file", "file_id", "F0ACME0001"),
        ("slack_read_canvas", "canvas_id", "F0ACME0002"),
        ("slack_read_list", "list_id", "F0ACME0003"),
    ] {
        let reply = call(&env, tool, json!({ field: format!("{ACME}/{id}") })).unwrap();
        assert!(
            content(&reply).contains(&format!("(ID: {ACME}/{id})")),
            "{tool}: {reply}"
        );
        let bare = call(&env, tool, json!({ field: id })).unwrap_err();
        assert_eq!(bare.kind, "validation", "{tool}");
        let channel = call(&env, tool, json!({ field: format!("{ACME}/C0ACME0001") })).unwrap_err();
        assert!(
            channel.message.contains("file ID"),
            "{tool}: {}",
            channel.message
        );
    }
}

#[test]
fn private_search_is_its_own_capability() {
    assert!(
        super::slack_tools()
            .iter()
            .all(|s| s.name != "slack_search_public_and_private"),
        "private search is slack_search_public with private: true"
    );
    assert!(crate::mcp::Capability::SlackPrivateSearch.available());
    let env = both();
    // Off by default: private search is refused.
    let refused = call(
        &env,
        "slack_search_public",
        json!({ "query": "agenda", "private": true }),
    )
    .unwrap_err();
    assert_eq!(refused.kind, "forbidden");
    let mut settings = config::load(&env.state.store).unwrap();
    settings.slack_private_search = true;
    config::save(&env.state.store, &settings).unwrap();
    let reply = call(
        &env,
        "slack_search_public",
        json!({ "query": "agenda", "private": true }),
    )
    .unwrap();
    assert!(
        content(&reply).contains(&format!("{ACME}/G0ACME0001")),
        "{reply}"
    );
}

#[test]
fn an_old_grant_lists_missing_scopes_and_slack_answers_for_itself() {
    let env = env(&[ACME, GRID_TEAM], Arc::new(LabsOldGrant));
    let list = call(&env, "slack_list_workspaces", json!({})).unwrap();
    let rows = list["workspaces"].as_array().unwrap();
    let labs = rows.iter().find(|w| w["domain"] == "acme-labs").unwrap();
    let missing: Vec<&str> = labs["scopes_missing"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    assert!(missing.contains(&"reactions:read") && missing.contains(&"canvases:read"));
    assert!(
        labs["reauth_hint"]
            .as_str()
            .unwrap()
            .contains("Sign in again")
    );
    let acme = rows.iter().find(|w| w["domain"] == "acme").unwrap();
    assert_eq!(acme["scopes_missing"], json!([]));
    assert_eq!(acme["reauth_hint"], Value::Null);

    let err = call(
        &env,
        "slack_read_canvas",
        json!({ "canvas_id": format!("{GRID_ORG}/F0ACMELAB0002") }),
    )
    .unwrap_err();
    // The call reached Slack; its error comes back as Slack sent it.
    assert_eq!(err.kind, "forbidden");
    assert!(err.message.contains("missing_scope"), "{}", err.message);
    assert!(!err.message.contains("Sign in again"), "{}", err.message);
    call(
        &env,
        "slack_read_channel",
        json!({ "channel_id": format!("{GRID_ORG}/C0ACMELAB0001") }),
    )
    .unwrap();
}

// Slack sends: proposals, the auto-send list and the leak guard. The
// recorder stands in for Slack; nothing here reaches a real workspace.

type Calls = Arc<std::sync::Mutex<Vec<(String, String, JsonObject)>>>;

/// Fixtures that remember every call: (domain, tool, arguments).
struct Recording {
    calls: Calls,
    refuse_sends: bool,
}

struct RecordingCaller {
    domain: String,
    inner: Arc<dyn ToolCaller>,
    calls: Calls,
    refuse_sends: bool,
}

impl ToolCaller for RecordingCaller {
    fn call(&self, tool: &str, arguments: JsonObject) -> Result<ToolOutput, ProviderError> {
        self.calls
            .lock()
            .unwrap()
            .push((self.domain.clone(), tool.to_owned(), arguments.clone()));
        if self.refuse_sends && tool == "slack_send_message" {
            return Ok(ToolOutput {
                text: "not_in_channel".into(),
                structured: None,
                is_error: true,
                images: Vec::new(),
            });
        }
        self.inner.call(tool, arguments)
    }
}

impl Upstream for Recording {
    fn caller(&self, state: &AppState, ws: &Exposed) -> Result<Arc<dyn ToolCaller>, AppError> {
        Ok(Arc::new(RecordingCaller {
            domain: ws.domain.clone(),
            inner: Fixtures.caller(state, ws)?,
            calls: self.calls.clone(),
            refuse_sends: self.refuse_sends,
        }))
    }
    fn enterprise(&self, state: &AppState, account: &Account) -> Option<String> {
        Fixtures.enterprise(state, account)
    }
    fn granted_scopes(&self, _state: &AppState, _account: &Account) -> Option<Vec<String>> {
        None
    }
}

const ACME_CHANNEL: &str = "T0ACME0001/C0ACME0001";
const LABS_CHANNEL: &str = "E0ACMELAB1/C0ACMELAB0001";

/// Both workspaces, Slack sends on, `auto` on the auto-send list.
fn sending(auto: &[&str], refuse_sends: bool) -> (Env, Calls) {
    let calls = Calls::default();
    let env = env(
        &[ACME, GRID_TEAM],
        Arc::new(Recording {
            calls: calls.clone(),
            refuse_sends,
        }),
    );
    let mut settings = config::load(&env.state.store).unwrap();
    settings.slack_sends = true;
    settings.slack_auto_send_channels = auto.iter().map(|s| (*s).to_owned()).collect();
    config::save(&env.state.store, &settings).unwrap();
    (env, calls)
}

fn writes(calls: &Calls) -> Vec<(String, String, JsonObject)> {
    calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, tool, _)| !tool.contains("read") && !tool.contains("search"))
        .cloned()
        .collect()
}

fn as_session<T>(id: &str, f: impl FnOnce() -> T) -> T {
    super::session::with(
        super::session::Caller {
            session: Some(id.into()),
            client: Some("test-agent".into()),
            ask: None,
        },
        f,
    )
}

#[test]
fn a_send_waits_for_approval_then_slack_answers_as_is() {
    let (env, calls) = sending(&[], false);
    let out = call(
        &env,
        "slack_send_message",
        json!({ "workspace": "acme", "channel_id": ACME_CHANNEL, "message": "Ship it", "thread_ts": "1761055380.000100" }),
    )
    .unwrap();
    assert_eq!(out["status"], "pending");
    assert_eq!(out["held"]["reason"], "not_listed");
    assert!(
        writes(&calls).is_empty(),
        "nothing reaches Slack before approval"
    );

    let id = app_id(&env, &out["proposal_id"]);
    let listed = super::sends::list(&env.state);
    assert_eq!(listed[0].channel_id.as_deref(), Some(ACME_CHANNEL));
    assert_eq!(listed[0].arguments["message"], "Ship it");

    let sent = super::sends::decide(&env.state, id, true).unwrap();
    assert_eq!(sent.status, super::sends::Status::Sent);
    let made = writes(&calls);
    assert_eq!(made.len(), 1);
    let (domain, tool, args) = &made[0];
    assert_eq!(
        (domain.as_str(), tool.as_str()),
        ("acme", "slack_send_message")
    );
    assert_eq!(args["channel_id"], "C0ACME0001");
    assert_eq!(args["message"], "Ship it");
    assert_eq!(args["thread_ts"], "1761055380.000100");
    let link = sent
        .link
        .clone()
        .expect("a sent reply keeps its Slack link");
    assert!(
        link.starts_with("https://acme.slack.com/archives/C0ACME0001/p"),
        "{link}"
    );
    assert!(
        link.ends_with("?thread_ts=1761055380.000100&cid=C0ACME0001"),
        "{link}"
    );
    let content = sent.result.unwrap()["results"][0]["content"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        content.contains("Message sent to <#T0ACME0001/C0ACME0001>"),
        "{content}"
    );

    // A second approval does not send twice.
    assert_eq!(
        super::sends::decide(&env.state, id, true).unwrap_err().kind,
        "conflict"
    );
    assert_eq!(writes(&calls).len(), 1);
}

#[test]
fn every_write_needs_one_named_workspace_that_owns_the_channel() {
    let (env, calls) = sending(&[ACME_CHANNEL], false);
    let missing = call(
        &env,
        "slack_add_reaction",
        json!({ "channel_id": ACME_CHANNEL, "message_ts": "1.2", "emoji": "eyes" }),
    )
    .unwrap_err();
    assert_eq!(missing.kind, "validation");
    let all = call(
        &env,
        "slack_send_message",
        json!({ "workspace": "all", "channel_id": ACME_CHANNEL, "message": "x" }),
    )
    .unwrap_err();
    assert_eq!(all.kind, "validation");
    let crossed = call(
        &env,
        "slack_send_message_draft",
        json!({ "workspace": "acme", "channel_id": LABS_CHANNEL, "message": "x" }),
    )
    .unwrap_err();
    assert!(
        crossed.message.contains("belongs to workspace E0ACMELAB1"),
        "{}",
        crossed.message
    );
    assert!(writes(&calls).is_empty());
}

/// A time ahead that stays the same during a test: whole hours from now.
fn soon() -> i64 {
    static AT: std::sync::LazyLock<i64> =
        std::sync::LazyLock::new(|| (Utc::now().timestamp() / 3600 + 48) * 3600);
    *AT
}

#[test]
fn a_listed_channel_sends_at_once_with_slacks_arguments() {
    let (env, calls) = sending(&[ACME_CHANNEL], false);
    for (tool, args) in [
        ("slack_send_message", json!({ "message": "Done" })),
        (
            "slack_schedule_message",
            json!({ "message": "Later", "post_at": soon() }),
        ),
        ("slack_send_message_draft", json!({ "message": "Draft" })),
        (
            "slack_add_reaction",
            json!({ "message_ts": "1761055380.000100", "emoji": "eyes" }),
        ),
    ] {
        let mut args = args;
        args["workspace"] = json!("T0ACME0001");
        args["channel_id"] = json!(ACME_CHANNEL);
        let out = call(&env, tool, args).unwrap();
        assert_eq!(out["status"], "sent", "{tool}: {out}");
        assert_eq!(out["auto_sent"], true);
    }
    let made = writes(&calls);
    let tools: Vec<&str> = made.iter().map(|(_, tool, _)| tool.as_str()).collect();
    assert_eq!(
        tools,
        [
            "slack_send_message",
            "slack_schedule_message",
            "slack_send_message_draft",
            "slack_add_reaction"
        ]
    );
    assert_eq!(made[1].2["post_at"], soon());
    assert_eq!(made[3].2["emoji"], "eyes");
    assert!(
        made.iter()
            .all(|(_, _, a)| a["channel_id"] == "C0ACME0001" && !a.contains_key("workspace"))
    );
}

#[test]
fn reading_another_workspace_blocks_auto_send_for_that_session() {
    let (env, calls) = sending(&[ACME_CHANNEL], false);
    let held = as_session("s1", || {
        call(
            &env,
            "slack_read_channel",
            json!({ "channel_id": LABS_CHANNEL }),
        )
        .unwrap();
        call(
            &env,
            "slack_send_message",
            json!({ "workspace": "acme", "channel_id": ACME_CHANNEL, "message": "Summary" }),
        )
        .unwrap()
    });
    assert_eq!(held["status"], "pending");
    assert_eq!(held["held"]["reason"], "read_other_workspace");
    assert_eq!(held["held"]["workspaces"], json!([GRID_ORG]));
    assert!(writes(&calls).is_empty());

    // Another session that read only acme still auto-sends.
    let fresh = as_session("s2", || {
        call(
            &env,
            "slack_read_channel",
            json!({ "channel_id": ACME_CHANNEL }),
        )
        .unwrap();
        call(
            &env,
            "slack_send_message",
            json!({ "workspace": "acme", "channel_id": ACME_CHANNEL, "message": "Hi" }),
        )
        .unwrap()
    });
    assert_eq!(fresh["status"], "sent");

    // The first session only sees its own proposal.
    let id = held["proposal_id"].clone();
    assert!(
        as_session("s2", || call(
            &env,
            "slack_get_proposal",
            json!({ "proposal_id": id })
        ))
        .is_err()
    );
    let mine = as_session("s1", || {
        call(
            &env,
            "slack_get_proposal",
            json!({ "proposal_id": held["proposal_id"] }),
        )
    })
    .unwrap();
    assert_eq!(mine["status"], "pending");
    assert_eq!(
        super::sends::list(&env.state)[1].client.as_deref(),
        Some("test-agent")
    );
}

#[test]
fn rejected_proposals_never_reach_slack_and_slack_errors_come_back_as_is() {
    let (env, calls) = sending(&[], true);
    let first = call(
        &env,
        "slack_send_message",
        json!({ "workspace": "acme", "channel_id": ACME_CHANNEL, "message": "No" }),
    )
    .unwrap();
    let id = app_id(&env, &first["proposal_id"]);
    let rejected = super::sends::decide(&env.state, id, false).unwrap();
    assert_eq!(rejected.status, super::sends::Status::Rejected);
    assert!(super::sends::decide(&env.state, id, true).is_err());
    assert!(writes(&calls).is_empty());

    let second = call(
        &env,
        "slack_send_message",
        json!({ "workspace": "acme", "channel_id": ACME_CHANNEL, "message": "Yes" }),
    )
    .unwrap();
    let failed =
        super::sends::decide(&env.state, app_id(&env, &second["proposal_id"]), true).unwrap();
    assert_eq!(failed.status, super::sends::Status::Failed);
    assert!(
        failed.error.unwrap()["message"]
            .as_str()
            .unwrap()
            .contains("not_in_channel")
    );
}

#[test]
fn approval_needs_slack_sends_still_on() {
    let (env, calls) = sending(&[], false);
    let out = call(
        &env,
        "slack_send_message",
        json!({ "workspace": "acme", "channel_id": ACME_CHANNEL, "message": "x" }),
    )
    .unwrap();
    let mut settings = config::load(&env.state.store).unwrap();
    settings.slack_sends = false;
    config::save(&env.state.store, &settings).unwrap();
    let err =
        super::sends::decide(&env.state, app_id(&env, &out["proposal_id"]), true).unwrap_err();
    assert_eq!(err.kind, "forbidden");
    assert!(writes(&calls).is_empty());
}

fn with_mode(env: &Env, mode: SlackSendMode) {
    let mut settings = config::load(&env.state.store).unwrap();
    settings.slack_send_mode = mode;
    config::save(&env.state.store, &settings).unwrap();
}

#[test]
fn hold_follows_each_send_mode() {
    let other = || vec!["E0ACMELAB1".to_owned()];
    // Approve everything: listed or not, read elsewhere or not.
    assert_eq!(
        hold(SlackSendMode::ApproveAll, vec![], || true),
        Some(Held::ApproveAll)
    );
    assert_eq!(
        hold(SlackSendMode::ApproveAll, other(), || false),
        Some(Held::ApproveAll)
    );
    // Automatic: never held, even after reading another workspace.
    assert_eq!(hold(SlackSendMode::Automatic, vec![], || false), None);
    assert_eq!(hold(SlackSendMode::Automatic, other(), || false), None);
    // Allowlist: listed channels only, and the cross-workspace safeguard.
    assert_eq!(hold(SlackSendMode::Allowlist, vec![], || true), None);
    assert_eq!(
        hold(SlackSendMode::Allowlist, vec![], || false),
        Some(Held::NotListed)
    );
    assert_eq!(
        hold(SlackSendMode::Allowlist, other(), || true),
        Some(Held::ReadOtherWorkspace {
            workspaces: other()
        })
    );
}

#[test]
fn approve_all_ignores_the_allowlist() {
    let (env, calls) = sending(&[ACME_CHANNEL], false);
    with_mode(&env, SlackSendMode::ApproveAll);
    let out = call(
        &env,
        "slack_send_message",
        json!({ "workspace": "acme", "channel_id": ACME_CHANNEL, "message": "Hi" }),
    )
    .unwrap();
    assert_eq!(out["status"], "pending");
    assert_eq!(out["held"]["reason"], "approve_all");
    assert!(writes(&calls).is_empty());
}

#[test]
fn automatic_sends_everything_at_once_even_after_reading_elsewhere() {
    let (env, calls) = sending(&[], false);
    with_mode(&env, SlackSendMode::Automatic);
    let out = as_session("s1", || {
        call(
            &env,
            "slack_read_channel",
            json!({ "channel_id": LABS_CHANNEL }),
        )
        .unwrap();
        call(
            &env,
            "slack_send_message",
            json!({ "workspace": "acme", "channel_id": ACME_CHANNEL, "message": "Hi" }),
        )
        .unwrap()
    });
    assert_eq!(out["status"], "sent");
    assert_eq!(out["auto_sent"], true);
    assert!(out["held"].is_null());
    assert!(
        out["link"]
            .as_str()
            .unwrap()
            .starts_with("https://acme.slack.com/archives/C0ACME0001/p"),
        "{out}"
    );
    assert!(
        out["message"]
            .as_str()
            .unwrap()
            .contains("without approval")
    );
    assert_eq!(writes(&calls).len(), 1);
}

// MCP elicitation: asking in the agent (SPEC §10.1.4).

/// Answers every confirmation with `answer` and keeps what it was shown.
struct FakeAsk {
    answer: Answer,
    shown: std::sync::Mutex<Vec<String>>,
}

fn asking(answer: Answer) -> Arc<FakeAsk> {
    Arc::new(FakeAsk {
        answer,
        shown: Default::default(),
    })
}

impl Ask for FakeAsk {
    fn ask(&self, message: &str) -> Answer {
        self.shown.lock().unwrap().push(message.to_owned());
        self.answer.clone()
    }
}

fn send_as(env: &Env, ask: Option<Arc<FakeAsk>>, arguments: Value) -> Value {
    super::session::with(
        Caller {
            session: Some("s1".into()),
            client: Some("acme-agent".into()),
            ask: ask.map(|a| a as Arc<dyn Ask>),
        },
        || call(env, "slack_send_message", arguments),
    )
    .unwrap()
}

fn hi() -> Value {
    json!({ "workspace": "acme", "channel_id": ACME_CHANNEL, "message": "Ship it?" })
}

#[test]
fn asks_only_for_held_writes_when_enabled_and_supported() {
    let held = Some(Held::ApproveAll);
    assert!(elicit::should_ask(held.as_ref(), true, true));
    assert!(
        !elicit::should_ask(held.as_ref(), true, false),
        "no capability"
    );
    assert!(
        !elicit::should_ask(held.as_ref(), false, true),
        "turned off"
    );
    // Automatic mode holds nothing, so it never asks.
    assert!(!elicit::should_ask(None, true, true));
}

#[test]
fn each_answer_has_one_outcome() {
    assert_eq!(elicit::outcome(Answer::Accept), Outcome::Send);
    assert_eq!(elicit::outcome(Answer::Decline), Outcome::Drop);
    assert_eq!(elicit::outcome(Answer::Cancel), Outcome::Drop);
    assert_eq!(
        elicit::outcome(Answer::Unanswered("timed out".into())),
        Outcome::Wait("timed out".into())
    );
}

#[test]
fn accepted_in_the_agent_sends_now_and_says_where() {
    let (env, calls) = sending(&[], false);
    with_mode(&env, SlackSendMode::ApproveAll);
    let ask = asking(Answer::Accept);
    let out = send_as(&env, Some(ask.clone()), hi());
    assert_eq!(out["status"], "sent");
    assert_eq!(out["decided_in"], "acme-agent");
    assert!(
        out["message"]
            .as_str()
            .unwrap()
            .contains("approved it in acme-agent")
    );
    assert_eq!(writes(&calls).len(), 1);
    let shown = ask.shown.lock().unwrap();
    assert_eq!(shown.len(), 1);
    for part in [
        "Send this Slack message",
        "Acme",
        "T0ACME0001",
        "C0ACME0001",
        "Ship it?",
    ] {
        assert!(shown[0].contains(part), "{part} missing from {}", shown[0]);
    }
    let kept = &super::sends::list(&env.state)[0];
    assert_eq!(kept.decided_in.as_deref(), Some("acme-agent"));
    assert!(!kept.auto_sent);
}

#[test]
fn declined_or_cancelled_in_the_agent_is_never_sent() {
    for answer in [Answer::Decline, Answer::Cancel] {
        let (env, calls) = sending(&[], false);
        let out = send_as(&env, Some(asking(answer)), hi());
        assert_eq!(out["status"], "rejected");
        assert_eq!(out["decided_in"], "acme-agent");
        assert!(
            out["message"]
                .as_str()
                .unwrap()
                .contains("declined it in acme-agent")
        );
        assert!(writes(&calls).is_empty());
    }
}

#[test]
fn no_answer_falls_back_to_approval_in_the_app() {
    let (env, calls) = sending(&[], false);
    let out = send_as(
        &env,
        Some(asking(Answer::Unanswered("timed out".into()))),
        hi(),
    );
    assert_eq!(out["status"], "pending");
    assert!(out["decided_in"].is_null());
    assert!(
        out["message"]
            .as_str()
            .unwrap()
            .contains("waits for approval in PR Nexus")
    );
    assert!(writes(&calls).is_empty());
    let id = app_id(&env, &out["proposal_id"]);
    assert_eq!(
        super::sends::decide(&env.state, id, true).unwrap().status,
        super::sends::Status::Sent
    );
}

#[test]
fn without_the_capability_or_the_setting_nothing_is_asked() {
    let (env, calls) = sending(&[], false);
    let out = send_as(&env, None, hi());
    assert_eq!(out["status"], "pending");

    let mut settings = config::load(&env.state.store).unwrap();
    settings.slack_elicit = false;
    config::save(&env.state.store, &settings).unwrap();
    let ask = asking(Answer::Accept);
    let out = send_as(&env, Some(ask.clone()), hi());
    assert_eq!(out["status"], "pending");
    assert!(ask.shown.lock().unwrap().is_empty());
    assert!(writes(&calls).is_empty());
}

#[test]
fn automatic_mode_never_asks() {
    let (env, calls) = sending(&[], false);
    with_mode(&env, SlackSendMode::Automatic);
    let ask = asking(Answer::Decline);
    let out = send_as(&env, Some(ask.clone()), hi());
    assert_eq!(out["status"], "sent");
    assert!(ask.shown.lock().unwrap().is_empty());
    assert_eq!(writes(&calls).len(), 1);
}

#[test]
fn a_cross_workspace_hold_can_be_approved_in_the_agent() {
    let (env, calls) = sending(&[ACME_CHANNEL], false);
    let out = super::session::with(
        Caller {
            session: Some("s1".into()),
            client: Some("acme-agent".into()),
            ask: Some(asking(Answer::Accept)),
        },
        || {
            call(
                &env,
                "slack_read_channel",
                json!({ "channel_id": LABS_CHANNEL }),
            )
            .unwrap();
            call(&env, "slack_send_message", hi()).unwrap()
        },
    );
    assert_eq!(out["status"], "sent");
    assert_eq!(out["held"]["reason"], "read_other_workspace");
    assert_eq!(writes(&calls).len(), 1);
}

#[test]
fn older_saves_ask_in_the_agent() {
    let saved: McpSettings = serde_json::from_value(json!({ "enabled": true })).unwrap();
    assert!(saved.slack_elicit);
}

/// A real MCP client over HTTP that declares form elicitation and answers
/// every confirmation with `action`.
struct Agent(rmcp::model::ElicitationAction);

impl rmcp::ClientHandler for Agent {
    async fn create_elicitation(
        &self,
        request: rmcp::model::ElicitRequestParams,
        _context: rmcp::service::RequestContext<rmcp::RoleClient>,
    ) -> Result<rmcp::model::ElicitResult, rmcp::ErrorData> {
        let rmcp::model::ElicitRequestParams::FormElicitationParams { message, .. } = request
        else {
            panic!("expected a form elicitation");
        };
        assert!(message.contains("Ship it?"), "{message}");
        let accept = self.0 == rmcp::model::ElicitationAction::Accept;
        let result = rmcp::model::ElicitResult::new(self.0.clone());
        Ok(if accept {
            result.with_content(json!({}))
        } else {
            result
        })
    }

    fn get_info(&self) -> rmcp::model::ClientConfig {
        rmcp::model::ClientConfig::new(
            rmcp::model::ClientCapabilities::builder()
                .enable_elicitation()
                .build(),
            rmcp::model::Implementation::new("acme-agent", "1.0"),
        )
    }
}

#[derive(Default)]
struct Kept(std::sync::Mutex<Vec<crate::mcp::audit::AuditEvent>>);

impl crate::mcp::audit::AuditSink for Kept {
    fn record(&self, event: &crate::mcp::audit::AuditEvent) {
        self.0.lock().unwrap().push(event.clone());
    }
}

/// Send `hi()` through the HTTP server as an agent answering `action`.
/// Also whether the call bumped the list revision.
async fn send_over_http(
    action: rmcp::model::ElicitationAction,
) -> (Value, Calls, Vec<crate::mcp::audit::AuditEvent>, bool) {
    use rmcp::ServiceExt;
    use rmcp::transport::StreamableHttpClientTransport;
    use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;

    let (env, calls) = sending(&[], false);
    let kept = Arc::new(Kept::default());
    let control =
        crate::mcp::control::McpControl::with_audit(env.state.clone(), kept.clone(), None).unwrap();
    let view = control
        .update(config::load(&env.state.store).unwrap())
        .await
        .unwrap();
    let url = view.status.url.unwrap();
    let token = control.token().await.unwrap();
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(url).auth_header(token),
    );
    let client = Agent(action).serve(transport).await.unwrap();
    let revision = env.state.sync.lock().unwrap().revision;
    let mut request = rmcp::model::CallToolRequestParams::new("slack_send_message");
    request.arguments = hi().as_object().cloned();
    let reply = client.call_tool(request).await.unwrap();
    let out = reply.structured_content.clone().expect("structured reply");
    let bumped = env.state.sync.lock().unwrap().revision > revision;
    client.cancel().await.unwrap();
    let mut off = config::load(&env.state.store).unwrap();
    off.enabled = false;
    control.update(off).await.unwrap();
    drop(env);
    let events = kept.0.lock().unwrap().clone();
    (out, calls, events, bumped)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_with_elicitation_approves_over_http() {
    let (out, calls, events, bumped) = send_over_http(rmcp::model::ElicitationAction::Accept).await;
    assert!(bumped, "a sent message refreshes the list");
    let event = events
        .iter()
        .find(|event| event.tool == "slack_send_message")
        .unwrap();
    assert_eq!(event.link.as_deref(), out["link"].as_str());
    assert_eq!(out["status"], "sent", "{out}");
    assert_eq!(out["decided_in"], "acme-agent");
    assert!(
        out["link"]
            .as_str()
            .unwrap()
            .starts_with("https://acme.slack.com/archives/"),
        "{out}"
    );
    assert_eq!(writes(&calls).len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_with_elicitation_declines_over_http() {
    let (out, calls, events, bumped) =
        send_over_http(rmcp::model::ElicitationAction::Decline).await;
    assert!(!bumped);
    assert!(events.iter().all(|event| event.link.is_none()));
    assert_eq!(out["status"], "rejected", "{out}");
    assert!(writes(&calls).is_empty());
}

/// The in-app approval line names the channel, cached name first.
#[tokio::test(flavor = "multi_thread")]
async fn the_in_app_approval_says_where_it_went() {
    let (env, _calls) = sending(&[], false);
    env.state
        .store
        .upsert_slack_channel(pr_nexus_core::domain::SlackChannel {
            slack_workspace: "acme".into(),
            channel_id: "C0ACME0001".into(),
            name: "release".into(),
            is_private: false,
            is_archived: false,
            is_member: true,
            fetched_at: chrono::Utc::now(),
        })
        .unwrap();
    let kept = Arc::new(Kept::default());
    let control =
        crate::mcp::control::McpControl::with_audit(env.state.clone(), kept.clone(), None).unwrap();
    let approve = async |arguments: Value| {
        let out = call(&env, "slack_send_message", arguments).unwrap();
        let id = app_id(&env, &out["proposal_id"]);
        let revision = env.state.sync.lock().unwrap().revision;
        control.decide(id, true).await.unwrap();
        assert!(env.state.sync.lock().unwrap().revision > revision);
        let summary = kept.0.lock().unwrap().last().unwrap().summary.clone();
        (id, summary)
    };
    let (id, summary) = approve(hi()).await;
    assert_eq!(
        summary,
        format!("user approved Slack proposal {id}, sent in #release")
    );
    let (id, summary) = approve(
        json!({ "workspace": "acme", "channel_id": ACME_CHANNEL, "message": "Done", "thread_ts": "1700000000.000100" }),
    )
    .await;
    assert_eq!(
        summary,
        format!("user approved Slack proposal {id}, replied in a thread in #release")
    );
}

// Canvases (SPEC §10.1.3): one workspace, no channel, Slack's reply as is.

fn canvas() -> Value {
    json!({ "workspace": "acme", "title": "Review queue", "content": "# Waiting\n- [acme/api#12](https://github.com/acme/api/pull/12)" })
}

#[test]
fn a_canvas_waits_with_the_allowlist_then_is_created_once_approved() {
    let (env, calls) = sending(&[ACME_CHANNEL], false);
    let out = call(&env, "slack_create_canvas", canvas()).unwrap();
    assert_eq!(out["status"], "pending", "{out}");
    assert_eq!(out["held"]["reason"], "no_channel");
    assert!(out["channel_id"].is_null());
    assert!(writes(&calls).is_empty(), "nothing reaches Slack first");

    let id = app_id(&env, &out["proposal_id"]);
    let sent = super::sends::decide(&env.state, id, true).unwrap();
    assert_eq!(sent.status, super::sends::Status::Sent);
    let made = writes(&calls);
    assert_eq!(made.len(), 1);
    let (domain, tool, args) = &made[0];
    assert_eq!(
        (domain.as_str(), tool.as_str()),
        ("acme", "slack_create_canvas")
    );
    let keys: Vec<&str> = args.keys().map(String::as_str).collect();
    assert_eq!(keys, ["title", "content"], "only Slack's own arguments");
    assert_eq!(args["title"], "Review queue");
    assert!(args["content"].as_str().unwrap().starts_with("# Waiting"));
    assert_eq!(
        sent.link.as_deref(),
        Some("https://acme.slack.com/docs/T0ACME01/F0ACME0009")
    );
    assert_eq!(
        super::sends::decide(&env.state, id, true).unwrap_err().kind,
        "conflict"
    );
    assert_eq!(writes(&calls).len(), 1);
}

#[test]
fn a_canvas_follows_the_other_send_modes() {
    let (env, calls) = sending(&[], false);
    with_mode(&env, SlackSendMode::ApproveAll);
    let held = call(&env, "slack_create_canvas", canvas()).unwrap();
    assert_eq!(held["held"]["reason"], "approve_all");

    with_mode(&env, SlackSendMode::Allowlist);
    let crossed = as_session("s1", || {
        call(
            &env,
            "slack_read_channel",
            json!({ "channel_id": LABS_CHANNEL }),
        )
        .unwrap();
        call(&env, "slack_create_canvas", canvas()).unwrap()
    });
    assert_eq!(crossed["held"]["reason"], "read_other_workspace");
    assert!(writes(&calls).is_empty());

    with_mode(&env, SlackSendMode::Automatic);
    let out = call(&env, "slack_create_canvas", canvas()).unwrap();
    assert_eq!(out["status"], "sent", "{out}");
    assert_eq!(out["auto_sent"], true);
    assert_eq!(
        out["link"],
        "https://acme.slack.com/docs/T0ACME01/F0ACME0009"
    );
    assert_eq!(writes(&calls).len(), 1);
}

#[test]
fn a_canvas_needs_one_workspace_a_title_and_content() {
    let (env, calls) = sending(&[], false);
    with_mode(&env, SlackSendMode::Automatic);
    for (field, value) in [
        ("workspace", json!("all")),
        ("workspace", json!("nowhere")),
        ("title", json!("  ")),
        ("content", json!("")),
        ("channel_id", json!(ACME_CHANNEL)),
    ] {
        let mut args = canvas();
        args[field] = value;
        let err = call(&env, "slack_create_canvas", args).unwrap_err();
        assert_eq!(err.kind, "validation", "{field}: {}", err.message);
    }
    assert!(writes(&calls).is_empty());
}

/// Fixtures, but Slack refuses `slack_create_canvas` with `text`.
struct CanvasRefused(&'static str);

/// Fixtures, but Slack refuses the tool named first with the text second.
struct CanvasRefusedCaller(Arc<dyn ToolCaller>, &'static str, &'static str);

impl ToolCaller for CanvasRefusedCaller {
    fn call(&self, tool: &str, arguments: JsonObject) -> Result<ToolOutput, ProviderError> {
        if tool == self.2 {
            return Ok(ToolOutput {
                text: self.1.into(),
                structured: None,
                is_error: true,
                images: Vec::new(),
            });
        }
        self.0.call(tool, arguments)
    }
}

impl Upstream for CanvasRefused {
    fn caller(&self, state: &AppState, ws: &Exposed) -> Result<Arc<dyn ToolCaller>, AppError> {
        Ok(Arc::new(CanvasRefusedCaller(
            Fixtures.caller(state, ws)?,
            self.0,
            "slack_create_canvas",
        )))
    }
    fn enterprise(&self, state: &AppState, account: &Account) -> Option<String> {
        Fixtures.enterprise(state, account)
    }
    fn granted_scopes(&self, _state: &AppState, _account: &Account) -> Option<Vec<String>> {
        None
    }
}

#[test]
fn canvas_errors_say_what_to_do() {
    for (text, hint) in [
        ("missing_scope: canvases:write", "canvases:write"),
        (
            "Unknown tool: slack_create_canvas",
            "does not offer slack_create_canvas",
        ),
    ] {
        let env = env(&[ACME, GRID_TEAM], Arc::new(CanvasRefused(text)));
        let mut settings = config::load(&env.state.store).unwrap();
        settings.slack_sends = true;
        settings.slack_send_mode = SlackSendMode::Automatic;
        config::save(&env.state.store, &settings).unwrap();
        let err = call(&env, "slack_create_canvas", canvas()).unwrap_err();
        assert!(err.message.contains(hint), "{text}: {}", err.message);
        let listed = super::sends::list(&env.state);
        assert_eq!(listed[0].status, super::sends::Status::Failed);
    }
}

/// Fixtures, but Slack refuses `slack_send_message_draft` with `text`.
struct DraftRefused(&'static str);

impl Upstream for DraftRefused {
    fn caller(&self, state: &AppState, ws: &Exposed) -> Result<Arc<dyn ToolCaller>, AppError> {
        Ok(Arc::new(CanvasRefusedCaller(
            Fixtures.caller(state, ws)?,
            self.0,
            "slack_send_message_draft",
        )))
    }
    fn enterprise(&self, state: &AppState, account: &Account) -> Option<String> {
        Fixtures.enterprise(state, account)
    }
    fn granted_scopes(&self, _state: &AppState, _account: &Account) -> Option<Vec<String>> {
        None
    }
}

#[test]
fn a_draft_in_a_channel_that_has_one_says_what_the_user_can_do() {
    for text in [
        "draft_already_exists",
        "Error: attached_draft_exists",
        "A draft already exists for this channel",
    ] {
        let env = env(&[ACME, GRID_TEAM], Arc::new(DraftRefused(text)));
        let mut settings = config::load(&env.state.store).unwrap();
        settings.slack_sends = true;
        settings.slack_send_mode = SlackSendMode::Automatic;
        config::save(&env.state.store, &settings).unwrap();
        let err = call(
            &env,
            "slack_send_message_draft",
            json!({ "workspace": "acme", "channel_id": ACME_CHANNEL, "message": "Draft" }),
        )
        .unwrap_err();
        assert_eq!(err.kind, "draft_exists", "{text}");
        assert_eq!(
            err.message,
            "A draft already exists in this channel. Delete or send it from Drafts & Sent in Slack; PR Nexus cannot delete drafts."
        );
        let listed = super::sends::list(&env.state);
        assert_eq!(listed[0].status, super::sends::Status::Failed);
        assert_eq!(
            listed[0].error.as_ref().unwrap()["kind"],
            "draft_exists",
            "{text}"
        );
    }
}

#[test]
fn another_draft_error_keeps_slacks_words() {
    // Another failure of the draft tool is not rewritten.
    let env_a = env(
        &[ACME, GRID_TEAM],
        Arc::new(DraftRefused("channel_not_found")),
    );
    let mut settings = config::load(&env_a.state.store).unwrap();
    settings.slack_sends = true;
    settings.slack_send_mode = SlackSendMode::Automatic;
    config::save(&env_a.state.store, &settings).unwrap();
    let err = call(
        &env_a,
        "slack_send_message_draft",
        json!({ "workspace": "acme", "channel_id": ACME_CHANNEL, "message": "Draft" }),
    )
    .unwrap_err();
    assert_ne!(err.kind, "draft_exists");
    assert!(err.message.contains("channel_not_found"), "{}", err.message);
}

#[test]
fn a_canvas_is_confirmed_in_the_agent_with_its_title_and_content() {
    let (env, calls) = sending(&[], false);
    let ask = asking(Answer::Accept);
    let out = super::session::with(
        Caller {
            session: Some("s1".into()),
            client: Some("acme-agent".into()),
            ask: Some(ask.clone() as Arc<dyn Ask>),
        },
        || call(&env, "slack_create_canvas", canvas()),
    )
    .unwrap();
    assert_eq!(out["status"], "sent", "{out}");
    assert_eq!(out["decided_in"], "acme-agent");
    let shown = ask.shown.lock().unwrap();
    assert!(
        shown[0].starts_with("Create this Slack canvas as you?"),
        "{}",
        shown[0]
    );
    assert!(shown[0].contains("Title: Review queue"));
    assert!(shown[0].contains("Content:\n# Waiting"));
    assert!(!shown[0].contains("Channel:"));
    assert_eq!(writes(&calls).len(), 1);
}

#[test]
fn canvas_links_come_from_slacks_reply() {
    let escaped = r#"{"result":"Created. https:\/\/acme.slack.com\/docs\/T0ACME0001\/F0ACME0042"}"#;
    let link = super::link::for_write(
        "acme",
        "slack_create_canvas",
        &JsonObject::new(),
        &json!(escaped),
    );
    assert_eq!(
        link.as_deref(),
        Some("https://acme.slack.com/docs/T0ACME0001/F0ACME0042")
    );
    assert_eq!(super::link::canvas_link("no link here"), None);
}

#[test]
fn creating_canvases_defaults_on() {
    use crate::mcp::Capability;
    let saved = config::McpSettings::default();
    assert!(saved.tool_selected(Capability::SlackSends, "slack_create_canvas"));
    let off = config::McpSettings {
        disabled_tools: vec!["slack_create_canvas".into()],
        ..config::McpSettings::default()
    };
    assert!(!off.tool_selected(Capability::SlackSends, "slack_create_canvas"));
}

/// Slack answers a picture with an image block, and a bad one in the same
/// reply.
struct BadPicture(Arc<dyn ToolCaller>);

impl ToolCaller for BadPicture {
    fn call(&self, tool: &str, arguments: JsonObject) -> Result<ToolOutput, ProviderError> {
        let mut output = self.0.call(tool, arguments)?;
        output
            .images
            .push(pr_nexus_providers::slack_mcp::schema::ToolImage {
                data: "PGh0bWw+".into(), // "<html>"
                mime_type: "image/png".into(),
            });
        Ok(output)
    }
}

struct BadPictures;

impl Upstream for BadPictures {
    fn caller(&self, state: &AppState, ws: &Exposed) -> Result<Arc<dyn ToolCaller>, AppError> {
        Ok(Arc::new(BadPicture(Fixtures.caller(state, ws)?)))
    }
    fn enterprise(&self, state: &AppState, account: &Account) -> Option<String> {
        Fixtures.enterprise(state, account)
    }
    fn granted_scopes(&self, _state: &AppState, _account: &Account) -> Option<Vec<String>> {
        None
    }
}

#[test]
fn a_screenshot_reaches_the_agent_as_an_image_and_a_fake_one_does_not() {
    let env = env(&[ACME], Arc::new(BadPictures));
    let mut reply = call(
        &env,
        "slack_read_file",
        json!({ "file_id": format!("{ACME}/F0ACME0003") }),
    )
    .unwrap();
    let result = &reply["results"][0];
    assert!(content(&reply).contains("screenshot.png"));
    assert_eq!(
        result["images"],
        json!([{ "index": 0, "mime_type": "image/png", "bytes": 69 }])
    );
    assert_eq!(
        result["images_skipped"],
        json!([{ "mime_type": "image/png", "reason": "not_an_image" }])
    );
    let blocks = crate::mcp::images::take(&mut reply);
    assert_eq!(blocks.len(), 1);
    assert_eq!(
        blocks[0].as_image().unwrap().data,
        super::fixtures::SCREENSHOT_PNG
    );
    assert!(reply.get(crate::mcp::images::IMAGES_KEY).is_none());

    // A text file has no image fields and no images.
    let env = self::env(&[ACME], Arc::new(Fixtures));
    let mut text = call(
        &env,
        "slack_read_file",
        json!({ "file_id": format!("{ACME}/F0ACME0001") }),
    )
    .unwrap();
    assert!(text["results"][0].get("images").is_none());
    assert!(crate::mcp::images::take(&mut text).is_empty());
}

/// Fixtures, but Slack refuses `tool` for a missing scope.
struct ScopeRefused(&'static str);

impl Upstream for ScopeRefused {
    fn caller(&self, state: &AppState, ws: &Exposed) -> Result<Arc<dyn ToolCaller>, AppError> {
        Ok(Arc::new(CanvasRefusedCaller(
            Fixtures.caller(state, ws)?,
            "missing_scope",
            self.0,
        )))
    }
    fn enterprise(&self, state: &AppState, account: &Account) -> Option<String> {
        Fixtures.enterprise(state, account)
    }
    fn granted_scopes(&self, _state: &AppState, _account: &Account) -> Option<Vec<String>> {
        None
    }
}

#[test]
fn a_send_refused_for_a_scope_names_the_scope_to_add() {
    for (tool, arguments, scope) in [
        (
            "slack_send_message",
            json!({ "workspace": "acme", "channel_id": ACME_CHANNEL, "message": "Ship it", "thread_ts": "1761055380.000100" }),
            "chat:write",
        ),
        (
            "slack_add_reaction",
            json!({ "workspace": "acme", "channel_id": ACME_CHANNEL, "message_ts": "1761055380.000100", "emoji": "eyes" }),
            "reactions:write",
        ),
    ] {
        let env = env(&[ACME, GRID_TEAM], Arc::new(ScopeRefused(tool)));
        let mut settings = config::load(&env.state.store).unwrap();
        settings.slack_sends = true;
        settings.slack_send_mode = SlackSendMode::Automatic;
        config::save(&env.state.store, &settings).unwrap();
        let err = call(&env, tool, arguments).unwrap_err();
        assert!(
            err.message.starts_with(tool),
            "Slack's text first: {}",
            err.message
        );
        assert!(
            err.message.contains(&format!("`{scope}`")),
            "{tool}: {}",
            err.message
        );
        assert!(
            err.message.contains("Sign in again"),
            "{tool}: {}",
            err.message
        );
    }
}

#[test]
fn every_send_tool_scope_is_requested_at_sign_in() {
    for spec in super::sends::send_tools() {
        if let Some(scope) = super::sends::send_scope(spec.name) {
            assert!(
                pr_nexus_providers::slack_mcp::USER_SCOPES.contains(&scope),
                "{} needs {scope}",
                spec.name
            );
        }
    }
    assert_eq!(super::sends::send_scope("slack_get_proposal"), None);
}

// Editing a message (SPEC §10.1.3): `chat.update` behind the same proposals.

fn edit() -> Value {
    json!({
        "workspace": "acme",
        "channel_id": ACME_CHANNEL,
        "message_ts": "1700000000.000100",
        "text": "Ship it? (moved to Friday)",
    })
}

#[test]
fn an_edit_waits_for_approval_then_goes_to_chat_update_once() {
    let (env, calls) = sending(&[], false);
    let out = call(&env, "slack_update_message", edit()).unwrap();
    assert_eq!(out["status"], "pending", "{out}");
    assert_eq!(out["held"]["reason"], "not_listed");
    assert_eq!(out["channel_id"], ACME_CHANNEL);
    assert!(writes(&calls).is_empty(), "nothing reaches Slack first");

    let id = app_id(&env, &out["proposal_id"]);
    let sent = super::sends::decide(&env.state, id, true).unwrap();
    assert_eq!(sent.status, super::sends::Status::Sent, "{:?}", sent.error);
    let made = writes(&calls);
    assert_eq!(made.len(), 1);
    let (domain, tool, args) = &made[0];
    assert_eq!(
        (domain.as_str(), tool.as_str()),
        ("acme", "slack_update_message")
    );
    let keys: Vec<&str> = args.keys().map(String::as_str).collect();
    assert_eq!(keys, ["channel_id", "message_ts", "text"]);
    assert_eq!(args["channel_id"], "C0ACME0001", "bare channel ID");
    assert_eq!(args["text"], "Ship it? (moved to Friday)");
    assert_eq!(
        sent.link.as_deref(),
        Some("https://acme.slack.com/archives/C0ACME0001/p1700000000000100")
    );
    assert_eq!(
        super::sends::decide(&env.state, id, true).unwrap_err().kind,
        "conflict"
    );
    assert_eq!(writes(&calls).len(), 1);
}

#[test]
fn an_edit_follows_the_allowlist_and_automatic_mode() {
    let (env, calls) = sending(&[ACME_CHANNEL], false);
    let out = call(&env, "slack_update_message", edit()).unwrap();
    assert_eq!(out["status"], "sent", "{out}");
    assert_eq!(out["auto_sent"], true);
    assert_eq!(writes(&calls).len(), 1);

    with_mode(&env, SlackSendMode::ApproveAll);
    let held = call(&env, "slack_update_message", edit()).unwrap();
    assert_eq!(held["held"]["reason"], "approve_all");
    assert_eq!(writes(&calls).len(), 1);
}

#[test]
fn an_edit_needs_one_workspace_a_message_ts_and_text() {
    let (env, calls) = sending(&[], false);
    with_mode(&env, SlackSendMode::Automatic);
    for (field, value) in [
        ("workspace", json!("all")),
        ("workspace", json!("nowhere")),
        ("message_ts", json!("yesterday")),
        ("text", json!("   ")),
        ("channel_id", json!(LABS_CHANNEL)),
        ("channel_id", json!("U0ACME0001")),
        ("message", json!("wrong field")),
    ] {
        let mut args = edit();
        args[field] = value;
        let err = call(&env, "slack_update_message", args).unwrap_err();
        assert_eq!(err.kind, "validation", "{field}: {}", err.message);
    }
    assert!(writes(&calls).is_empty());
}

/// Fixtures, but `chat.update` answers with `error`.
struct EditRefused(fn() -> ProviderError);

struct EditRefusedCaller(fn() -> ProviderError);

impl ToolCaller for EditRefusedCaller {
    fn call(&self, _tool: &str, _arguments: JsonObject) -> Result<ToolOutput, ProviderError> {
        Err((self.0)())
    }
}

impl Upstream for EditRefused {
    fn caller(&self, state: &AppState, ws: &Exposed) -> Result<Arc<dyn ToolCaller>, AppError> {
        Fixtures.caller(state, ws)
    }
    fn enterprise(&self, state: &AppState, account: &Account) -> Option<String> {
        Fixtures.enterprise(state, account)
    }
    fn granted_scopes(&self, _state: &AppState, _account: &Account) -> Option<Vec<String>> {
        None
    }
    fn web_api(&self, _state: &AppState, _ws: &Exposed) -> Result<Arc<dyn ToolCaller>, AppError> {
        Ok(Arc::new(EditRefusedCaller(self.0)))
    }
}

#[test]
fn edit_errors_say_what_to_do() {
    use pr_nexus_providers::slack_mcp::chat_update::map_error;
    type Case = (fn() -> ProviderError, &'static str, &'static str);
    let cases: [Case; 5] = [
        (
            || map_error("missing_scope", None),
            "forbidden",
            "`chat:write`",
        ),
        (
            || map_error("cant_update_message", None),
            "api",
            "posted yourself",
        ),
        (|| map_error("message_not_found", None), "api", "deleted"),
        (
            || map_error("edit_window_closed", None),
            "api",
            "edit time limit",
        ),
        (
            || map_error("ratelimited", Some(9)),
            "rate_limited",
            "Slack rate limit",
        ),
    ];
    for (error, kind, words) in cases {
        let env = env(&[ACME, GRID_TEAM], Arc::new(EditRefused(error)));
        let mut settings = config::load(&env.state.store).unwrap();
        settings.slack_sends = true;
        settings.slack_send_mode = SlackSendMode::Automatic;
        config::save(&env.state.store, &settings).unwrap();
        let err = call(&env, "slack_update_message", edit()).unwrap_err();
        assert_eq!(err.kind, kind, "{}", err.message);
        assert!(err.message.contains(words), "{kind}: {}", err.message);
        if kind == "forbidden" {
            assert!(err.message.contains("Sign in again"), "{}", err.message);
        }
        let listed = super::sends::list(&env.state);
        assert_eq!(listed[0].status, super::sends::Status::Failed);
    }
}

#[test]
fn an_edit_is_confirmed_in_the_agent_with_the_new_text() {
    let (env, calls) = sending(&[], false);
    let ask = asking(Answer::Accept);
    let out = super::session::with(
        Caller {
            session: Some("s1".into()),
            client: Some("acme-agent".into()),
            ask: Some(ask.clone() as Arc<dyn Ask>),
        },
        || call(&env, "slack_update_message", edit()),
    )
    .unwrap();
    assert_eq!(out["status"], "sent", "{out}");
    let shown = ask.shown.lock().unwrap();
    assert!(
        shown[0].starts_with("Edit this Slack message as you?"),
        "{}",
        shown[0]
    );
    assert!(
        shown[0].contains("Channel: T0ACME0001/C0ACME0001"),
        "{}",
        shown[0]
    );
    assert!(shown[0].contains("Message: 1700000000.000100"));
    assert!(shown[0].contains("New text:\nShip it? (moved to Friday)"));
    assert!(!shown[0].contains("Reaction:"));
    assert_eq!(writes(&calls).len(), 1);
}

#[test]
fn editing_messages_defaults_on() {
    use crate::mcp::Capability;
    let saved = config::McpSettings::default();
    assert!(saved.tool_selected(Capability::SlackSends, "slack_update_message"));
    assert_eq!(
        super::sends::send_scope("slack_update_message"),
        Some("chat:write")
    );
}

// Removing a reaction (SPEC §10.1.3): `reactions.remove` behind the same
// proposals, with slack_add_reaction's arguments.

fn unreact() -> Value {
    json!({
        "workspace": "acme",
        "channel_id": ACME_CHANNEL,
        "message_ts": "1700000000.000100",
        "emoji": "eyes",
    })
}

#[test]
fn a_reaction_removal_waits_for_approval_then_goes_out_once() {
    let (env, calls) = sending(&[], false);
    let out = call(&env, "slack_remove_reaction", unreact()).unwrap();
    assert_eq!(out["status"], "pending", "{out}");
    assert_eq!(out["held"]["reason"], "not_listed");
    assert!(writes(&calls).is_empty(), "nothing reaches Slack first");

    let id = app_id(&env, &out["proposal_id"]);
    let sent = super::sends::decide(&env.state, id, true).unwrap();
    assert_eq!(sent.status, super::sends::Status::Sent, "{:?}", sent.error);
    let made = writes(&calls);
    assert_eq!(made.len(), 1);
    let (domain, tool, args) = &made[0];
    assert_eq!(
        (domain.as_str(), tool.as_str()),
        ("acme", "slack_remove_reaction")
    );
    assert_eq!(
        Value::Object(args.clone()),
        json!({ "channel_id": "C0ACME0001", "message_ts": "1700000000.000100", "emoji": "eyes" })
    );
    assert_eq!(
        sent.link.as_deref(),
        Some("https://acme.slack.com/archives/C0ACME0001/p1700000000000100")
    );
}

#[test]
fn a_reaction_removal_follows_the_send_mode_and_the_workspace() {
    let (env, calls) = sending(&[ACME_CHANNEL], false);
    let out = call(&env, "slack_remove_reaction", unreact()).unwrap();
    assert_eq!(out["status"], "sent", "{out}");
    assert_eq!(out["auto_sent"], true);
    assert_eq!(writes(&calls).len(), 1);

    with_mode(&env, SlackSendMode::ApproveAll);
    let held = call(&env, "slack_remove_reaction", unreact()).unwrap();
    assert_eq!(held["held"]["reason"], "approve_all");

    with_mode(&env, SlackSendMode::Automatic);
    for (field, value) in [
        ("workspace", json!("all")),
        ("channel_id", json!(LABS_CHANNEL)),
    ] {
        let mut args = unreact();
        args[field] = value;
        let err = call(&env, "slack_remove_reaction", args).unwrap_err();
        assert_eq!(err.kind, "validation", "{field}: {}", err.message);
    }
    assert_eq!(writes(&calls).len(), 1);
}

#[test]
fn a_reaction_removal_is_confirmed_in_the_agent() {
    let (env, calls) = sending(&[], false);
    let ask = asking(Answer::Accept);
    let out = super::session::with(
        Caller {
            session: Some("s1".into()),
            client: Some("acme-agent".into()),
            ask: Some(ask.clone() as Arc<dyn Ask>),
        },
        || call(&env, "slack_remove_reaction", unreact()),
    )
    .unwrap();
    assert_eq!(out["status"], "sent", "{out}");
    let shown = ask.shown.lock().unwrap();
    assert!(
        shown[0].starts_with("Remove this Slack reaction as you?"),
        "{}",
        shown[0]
    );
    assert!(
        shown[0].contains("Reaction: :eyes: on message 1700000000.000100"),
        "{}",
        shown[0]
    );
    assert_eq!(writes(&calls).len(), 1);
}

#[test]
fn reaction_removal_errors_say_what_to_do() {
    use pr_nexus_providers::slack_mcp::reactions::map_error;
    type Case = (fn() -> ProviderError, &'static str, &'static [&'static str]);
    let cases: [Case; 2] = [
        (
            || map_error("missing_scope", None),
            "forbidden",
            &["`reactions:write`", "Sign in again"],
        ),
        (|| map_error("message_not_found", None), "api", &["deleted"]),
    ];
    for (error, kind, words) in cases {
        let env = env(&[ACME, GRID_TEAM], Arc::new(EditRefused(error)));
        let mut settings = config::load(&env.state.store).unwrap();
        settings.slack_sends = true;
        settings.slack_send_mode = SlackSendMode::Automatic;
        config::save(&env.state.store, &settings).unwrap();
        let err = call(&env, "slack_remove_reaction", unreact()).unwrap_err();
        assert_eq!(err.kind, kind, "{}", err.message);
        for word in words {
            assert!(err.message.contains(word), "{kind}: {}", err.message);
        }
    }
}

fn schedule() -> Value {
    json!({
        "workspace": "acme",
        "channel_id": ACME_CHANNEL,
        "text": "Standup moves to 10:00",
        "post_at": soon(),
    })
}

fn cancel() -> Value {
    json!({
        "workspace": "acme",
        "channel_id": ACME_CHANNEL,
        "scheduled_message_id": "Q0ACME0001",
    })
}

#[test]
fn scheduling_waits_for_approval_then_goes_to_the_web_api_once() {
    let (env, calls) = sending(&[], false);
    let out = call(&env, "slack_schedule_message", schedule()).unwrap();
    assert_eq!(out["status"], "pending", "{out}");
    assert!(writes(&calls).is_empty());
    let id = app_id(&env, &out["proposal_id"]);
    let approved = super::sends::decide(&env.state, id, true).unwrap();
    assert_eq!(
        approved.status,
        super::sends::Status::Sent,
        "{:?}",
        approved.error
    );
    let made = writes(&calls);
    assert_eq!(made.len(), 1);
    assert_eq!(made[0].1, "slack_schedule_message");
    assert_eq!(made[0].2["channel_id"], "C0ACME0001");
    assert_eq!(made[0].2["message"], "Standup moves to 10:00");
    assert_eq!(made[0].2["post_at"], soon());
    assert!(!made[0].2.contains_key("workspace"));
    let reply = approved.result.as_ref().unwrap().to_string();
    assert!(
        reply.contains("Scheduled message ID: Q0ACME0001"),
        "{reply}"
    );
}

#[test]
fn the_time_may_be_unix_seconds_a_numeric_string_or_iso_with_a_zone() {
    let (env, calls) = sending(&[ACME_CHANNEL], false);
    let at = soon();
    let iso = chrono::DateTime::from_timestamp(at, 0)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    for post_at in [json!(at), json!(at.to_string()), json!(iso)] {
        let mut args = schedule();
        args["post_at"] = post_at.clone();
        let out = call(&env, "slack_schedule_message", args).unwrap();
        assert_eq!(out["status"], "sent", "{post_at}: {out}");
    }
    let made = writes(&calls);
    assert_eq!(made.len(), 3);
    assert!(made.iter().all(|(_, _, a)| a["post_at"] == at));
}

#[test]
fn a_bad_schedule_never_reaches_slack() {
    let (env, calls) = sending(&[ACME_CHANNEL], false);
    let now = Utc::now().timestamp();
    for (field, value, words) in [
        ("post_at", json!(now - 60), "future"),
        ("post_at", json!(now + 130 * 86_400), "120 days"),
        ("post_at", json!("2027-01-15T09:00:00"), "time zone"),
        ("post_at", json!("next week"), "ISO 8601"),
        ("text", json!("  "), "empty"),
        ("text", json!("x".repeat(12_001)), "12000"),
        ("thread_ts", json!("yesterday"), "thread_ts"),
        ("channel_id", json!(LABS_CHANNEL), "belongs to workspace"),
        ("workspace", json!("all"), "workspace"),
    ] {
        let mut args = schedule();
        args[field] = value;
        let err = call(&env, "slack_schedule_message", args).unwrap_err();
        assert_eq!(err.kind, "validation", "{field}: {}", err.message);
        assert!(err.message.contains(words), "{field}: {}", err.message);
    }
    let mut broadcast = schedule();
    broadcast["reply_broadcast"] = json!(true);
    let err = call(&env, "slack_schedule_message", broadcast).unwrap_err();
    assert!(err.message.contains("thread_ts"), "{}", err.message);
    assert!(writes(&calls).is_empty());
    assert!(super::sends::list(&env.state).is_empty());
}

#[test]
fn a_scheduled_reply_names_its_thread() {
    let (env, calls) = sending(&[ACME_CHANNEL], false);
    let mut args = schedule();
    args["thread_ts"] = json!("1700000000.000100");
    args["reply_broadcast"] = json!(true);
    call(&env, "slack_schedule_message", args).unwrap();
    let made = writes(&calls);
    assert_eq!(made[0].2["thread_ts"], "1700000000.000100");
    assert_eq!(made[0].2["reply_broadcast"], true);
}

#[test]
fn a_schedule_is_confirmed_in_the_agent_with_the_time() {
    let (env, calls) = sending(&[], false);
    let ask = asking(Answer::Accept);
    let out = super::session::with(
        Caller {
            session: Some("s1".into()),
            client: Some("acme-agent".into()),
            ask: Some(ask.clone() as Arc<dyn Ask>),
        },
        || call(&env, "slack_schedule_message", schedule()),
    )
    .unwrap();
    assert_eq!(out["status"], "sent", "{out}");
    let shown = ask.shown.lock().unwrap();
    assert!(
        shown[0].starts_with("Schedule this Slack message as you?"),
        "{}",
        shown[0]
    );
    assert!(shown[0].contains("At: "), "{}", shown[0]);
    assert!(shown[0].contains("Standup moves to 10:00"), "{}", shown[0]);
    assert_eq!(writes(&calls).len(), 1);
}

#[test]
fn cancelling_waits_for_approval_and_checks_the_id() {
    let (env, calls) = sending(&[], false);
    for bad in ["", "C0ACME0001", "q0acme0001", "Q0 ACME", "Q0ACME0001/../x"] {
        let mut args = cancel();
        args["scheduled_message_id"] = json!(bad);
        let err = call(&env, "slack_delete_scheduled_message", args).unwrap_err();
        assert_eq!(err.kind, "validation", "{bad}: {}", err.message);
    }
    let mut extra = cancel();
    extra["post_at"] = json!(soon());
    assert!(call(&env, "slack_delete_scheduled_message", extra).is_err());
    assert!(writes(&calls).is_empty());

    let out = call(&env, "slack_delete_scheduled_message", cancel()).unwrap();
    assert_eq!(out["status"], "pending", "{out}");
    assert!(writes(&calls).is_empty());
    let id = app_id(&env, &out["proposal_id"]);
    super::sends::decide(&env.state, id, true).unwrap();
    let made = writes(&calls);
    assert_eq!(made.len(), 1);
    assert_eq!(made[0].1, "slack_delete_scheduled_message");
    assert_eq!(made[0].2["scheduled_message_id"], "Q0ACME0001");
    assert_eq!(made[0].2["channel_id"], "C0ACME0001");
}

#[test]
fn a_cancel_is_confirmed_in_the_agent_with_the_id() {
    let (env, calls) = sending(&[], false);
    let ask = asking(Answer::Accept);
    let out = super::session::with(
        Caller {
            session: Some("s1".into()),
            client: Some("acme-agent".into()),
            ask: Some(ask.clone() as Arc<dyn Ask>),
        },
        || call(&env, "slack_delete_scheduled_message", cancel()),
    )
    .unwrap();
    assert_eq!(out["status"], "sent", "{out}");
    let shown = ask.shown.lock().unwrap();
    assert!(
        shown[0].starts_with("Cancel this scheduled Slack message as you?"),
        "{}",
        shown[0]
    );
    assert!(
        shown[0].contains("Scheduled message ID: Q0ACME0001"),
        "{}",
        shown[0]
    );
    assert_eq!(writes(&calls).len(), 1);
}

#[test]
fn listing_scheduled_messages_qualifies_channels_and_adds_the_iso_time() {
    let (env, calls) = sending(&[], false);
    let out = call(
        &env,
        "slack_list_scheduled_messages",
        json!({ "workspace": "acme", "channel_id": ACME_CHANNEL, "limit": 5 }),
    )
    .unwrap();
    let row = &out["scheduled_messages"][0];
    assert_eq!(row["scheduled_message_id"], "Q0ACME0001");
    assert_eq!(row["channel_id"], "T0ACME0001/C0ACME0001");
    assert_eq!(row["post_at"], 1_900_000_000);
    assert_eq!(row["post_at_iso"], "2030-03-17T17:46:40Z");
    assert_eq!(out["workspace"]["qualifier"], "T0ACME0001");
    // The channel and the page size reach Slack as Slack's own names.
    let (_, tool, args) = calls.lock().unwrap().last().unwrap().clone();
    assert_eq!(tool, "slack_list_scheduled_messages");
    assert_eq!(args["channel_id"], "C0ACME0001");
    assert_eq!(args["limit"], 5);
    // A read: nothing was proposed.
    assert!(super::sends::list(&env.state).is_empty());
}

#[test]
fn listing_needs_one_workspace_and_a_sane_page() {
    let (env, _calls) = sending(&[], false);
    for (field, value) in [
        ("workspace", json!("all")),
        ("limit", json!(0)),
        ("limit", json!(101)),
        ("channel_id", json!(LABS_CHANNEL)),
    ] {
        let mut args = json!({ "workspace": "acme" });
        args[field] = value;
        let err = call(&env, "slack_list_scheduled_messages", args).unwrap_err();
        assert_eq!(err.kind, "validation", "{field}: {}", err.message);
    }
}

#[test]
fn the_scheduled_message_tools_are_on_by_default_with_the_right_scope() {
    use crate::mcp::Capability;
    let saved = config::McpSettings::default();
    for tool in ["slack_schedule_message", "slack_delete_scheduled_message"] {
        assert!(saved.tool_selected(Capability::SlackSends, tool), "{tool}");
        assert_eq!(super::sends::send_scope(tool), Some("chat:write"), "{tool}");
    }
    let listed = super::slack_tools();
    let read = listed
        .iter()
        .find(|spec| spec.name == "slack_list_scheduled_messages")
        .expect("list tool");
    assert_eq!(read.capability, crate::mcp::Capability::SlackReads);
    assert_eq!(
        super::sends::send_scope("slack_list_scheduled_messages"),
        None
    );
}

#[test]
fn scheduling_errors_say_what_to_do() {
    use pr_nexus_providers::slack_mcp::chat_schedule::map_error;
    type Case = (fn() -> ProviderError, &'static str, &'static str);
    let cases: [Case; 4] = [
        (
            || map_error("chat.scheduleMessage", "missing_scope", None),
            "forbidden",
            "`chat:write`",
        ),
        (
            || map_error("chat.scheduleMessage", "time_in_past", None),
            "api",
            "new time",
        ),
        (
            || {
                map_error(
                    "chat.deleteScheduledMessage",
                    "invalid_scheduled_message_id",
                    None,
                )
            },
            "api",
            "60 seconds",
        ),
        (
            || map_error("chat.scheduleMessage", "ratelimited", Some(9)),
            "rate_limited",
            "Slack rate limit",
        ),
    ];
    for (error, kind, words) in cases {
        let env = env(&[ACME, GRID_TEAM], Arc::new(EditRefused(error)));
        let mut settings = config::load(&env.state.store).unwrap();
        settings.slack_sends = true;
        settings.slack_send_mode = SlackSendMode::Automatic;
        config::save(&env.state.store, &settings).unwrap();
        let (tool, args) = if words == "60 seconds" {
            ("slack_delete_scheduled_message", cancel())
        } else {
            ("slack_schedule_message", schedule())
        };
        let err = call(&env, tool, args).unwrap_err();
        assert_eq!(err.kind, kind, "{}", err.message);
        assert!(err.message.contains(words), "{kind}: {}", err.message);
        if kind == "forbidden" {
            assert!(err.message.contains("Sign in again"), "{}", err.message);
        }
    }
}

// Stateless `2026-07-28` callers over HTTP: proposal isolation, safe
// `read_elsewhere` handling and in-agent confirmation (SPEC §10.1.4).

/// The JSON-RPC message in a JSON or SSE body.
fn message(body: &str) -> Value {
    if let Ok(value) = serde_json::from_str(body) {
        return value;
    }
    body.lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
        .find(|value| value.get("id").is_some())
        .unwrap_or_else(|| panic!("no JSON-RPC response in {body}"))
}

const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CAPS: &str = "io.modelcontextprotocol/clientCapabilities";
const META_INFO: &str = "io.modelcontextprotocol/clientInfo";

/// A running HTTP server over the `acme` fixtures.
struct Http {
    env: Env,
    calls: Calls,
    control: Arc<crate::mcp::control::McpControl>,
    url: String,
    token: String,
    http: reqwest::Client,
}

async fn http(auto: &[&str]) -> Http {
    let (env, calls) = sending(auto, false);
    let control = Arc::new(
        crate::mcp::control::McpControl::with_audit(
            env.state.clone(),
            Arc::new(Kept::default()),
            None,
        )
        .unwrap(),
    );
    let view = control
        .update(config::load(&env.state.store).unwrap())
        .await
        .unwrap();
    Http {
        url: view.status.url.unwrap(),
        token: control.token().await.unwrap(),
        env,
        calls,
        control,
        http: reqwest::Client::new(),
    }
}

impl Http {
    fn settings(&self, change: impl FnOnce(&mut McpSettings)) {
        let mut settings = config::load(&self.env.state.store).unwrap();
        change(&mut settings);
        config::save(&self.env.state.store, &settings).unwrap();
    }

    /// One stateless `2026-07-28` request, optionally carrying `session`.
    async fn stateless(
        &self,
        method: &str,
        mut params: Value,
        form: bool,
        session: Option<&str>,
    ) -> Value {
        params["_meta"] = json!({
            META_VERSION: "2026-07-28",
            META_CAPS: if form { json!({ "elicitation": { "form": {} } }) } else { json!({}) },
            META_INFO: { "name": "acme-stateless", "version": "1.0" },
        });
        let mut request = self
            .http
            .post(&self.url)
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", method)
            .header("mcp-name", params["name"].as_str().unwrap_or_default())
            .bearer_auth(&self.token)
            .json(&json!({ "jsonrpc": "2.0", "id": 9, "method": method, "params": params }));
        if let Some(session) = session {
            request = request.header("mcp-session-id", session);
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status, 200, "{body}");
        message(&body)
    }

    async fn call(&self, tool: &str, arguments: Value) -> Value {
        self.stateless(
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
            false,
            None,
        )
        .await["result"]
            .clone()
    }

    async fn legacy_session(&self) -> String {
        let response = self
            .http
            .post(&self.url)
            .header("accept", "application/json, text/event-stream")
            .bearer_auth(&self.token)
            .json(&json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": {"name": "acme-agent", "version": "1.0"}}
            }))
            .send()
            .await
            .unwrap();
        let session = response.headers()["mcp-session-id"]
            .to_str()
            .unwrap()
            .to_owned();
        self.http
            .post(&self.url)
            .header("accept", "application/json, text/event-stream")
            .bearer_auth(&self.token)
            .header("mcp-session-id", &session)
            .json(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .send()
            .await
            .unwrap();
        session
    }

    async fn legacy_call(&self, session: &str, tool: &str, arguments: Value) -> Value {
        let response = self
            .http
            .post(&self.url)
            .header("accept", "application/json, text/event-stream")
            .bearer_auth(&self.token)
            .header("mcp-session-id", session)
            .json(&json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": {"name": tool, "arguments": arguments}}))
            .send()
            .await
            .unwrap();
        message(&response.text().await.unwrap())["result"].clone()
    }

    async fn stop(self) {
        let mut off = config::load(&self.env.state.store).unwrap();
        off.enabled = false;
        self.control.update(off).await.unwrap();
    }
}

fn structured(result: &Value) -> Value {
    result["structuredContent"].clone()
}

fn hello(text: &str) -> Value {
    json!({ "workspace": "acme", "channel_id": ACME_CHANNEL, "message": text })
}

#[tokio::test(flavor = "multi_thread")]
async fn stateless_callers_get_unguessable_proposal_ids_and_cannot_read_each_others() {
    let h = http(&[]).await;
    let a = structured(&h.call("slack_send_message", hello("From A")).await);
    assert_eq!(a["status"], "pending", "{a}");
    let id = a["proposal_id"]
        .as_str()
        .expect("proposal_id is a string")
        .to_owned();
    assert_eq!(id.len(), 32, "{id}");
    assert!(id.chars().all(|c| c.is_ascii_hexdigit()));

    // A reads its own proposal by its token.
    let mine = h
        .call("slack_get_proposal", json!({ "proposal_id": id }))
        .await;
    assert_eq!(structured(&mine)["status"], "pending", "{mine}");

    // B guessing sequential ids, or a near miss, gets nothing.
    for guess in ["1", "2", "0", &id[..31]] {
        let out = h
            .call("slack_get_proposal", json!({ "proposal_id": guess }))
            .await;
        assert_eq!(out["isError"], true, "{guess}: {out}");
    }

    // A session caller never sees a stateless proposal, even with the token.
    let session = h.legacy_session().await;
    let out = h
        .legacy_call(&session, "slack_get_proposal", json!({ "proposal_id": id }))
        .await;
    assert_eq!(out["isError"], true, "{out}");

    // The session's own proposal is invisible to stateless callers, even one
    // that replays the session id.
    let s = structured(
        &h.legacy_call(&session, "slack_send_message", hello("From session"))
            .await,
    );
    let sid = s["proposal_id"].as_str().unwrap().to_owned();
    assert_eq!(
        structured(
            &h.legacy_call(
                &session,
                "slack_get_proposal",
                json!({ "proposal_id": sid })
            )
            .await
        )["status"],
        "pending"
    );
    let replay = h
        .stateless(
            "tools/call",
            json!({ "name": "slack_get_proposal", "arguments": { "proposal_id": sid } }),
            false,
            Some(&session),
        )
        .await;
    assert_eq!(replay["result"]["isError"], true, "{replay}");
    assert!(writes(&h.calls).is_empty());
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stateless_reads_never_reach_another_callers_read_state() {
    let h = http(&[ACME_CHANNEL]).await;
    let session = h.legacy_session().await;

    // A stateless read of acme-labs must not hold the session's allowlisted send.
    let read = h
        .call("slack_read_channel", json!({ "channel_id": LABS_CHANNEL }))
        .await;
    assert_ne!(read["isError"], true, "{read}");
    let sent = structured(
        &h.legacy_call(&session, "slack_send_message", hello("Hi"))
            .await,
    );
    assert_eq!(sent["status"], "sent", "{sent}");

    // A stateless allowlisted send is held while another workspace is exposed,
    // since its own earlier reads cannot be tied to it.
    let held = structured(&h.call("slack_send_message", hello("Stateless")).await);
    assert_eq!(held["status"], "pending", "{held}");
    assert_eq!(held["held"]["reason"], "read_other_workspace", "{held}");

    // A session read of acme-labs does not change that, and still holds its own send.
    h.legacy_call(
        &session,
        "slack_read_channel",
        json!({ "channel_id": LABS_CHANNEL }),
    )
    .await;
    let held = structured(
        &h.legacy_call(&session, "slack_send_message", hello("Again"))
            .await,
    );
    assert_eq!(held["status"], "pending", "{held}");
    assert_eq!(writes(&h.calls).len(), 1);

    // With a single exposed workspace, no cross-workspace read is possible:
    // the stateless allowlisted send goes out.
    h.settings(|s| s.slack_workspaces = vec![ACME.to_owned()]);
    let sent = structured(&h.call("slack_send_message", hello("Only acme")).await);
    assert_eq!(sent["status"], "sent", "{sent}");
    h.stop().await;
}

async fn retry(h: &Http, tool: &str, arguments: Value, state: &str, action: &str) -> Value {
    h.stateless(
        "tools/call",
        json!({ "name": tool, "arguments": arguments,
            "requestState": state,
            "inputResponses": { "confirm": { "action": action } } }),
        true,
        None,
    )
    .await["result"]
        .clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_2026_client_with_form_elicitation_confirms_a_held_send_in_the_agent() {
    let h = http(&[]).await;
    let ask = h
        .stateless(
            "tools/call",
            json!({ "name": "slack_send_message", "arguments": hello("Ship it?") }),
            true,
            None,
        )
        .await["result"]
        .clone();
    assert_eq!(ask["resultType"], "input_required", "{ask}");
    assert_eq!(
        ask["inputRequests"]["confirm"]["method"], "elicitation/create",
        "{ask}"
    );
    assert!(
        ask["inputRequests"]["confirm"]["params"]["message"]
            .as_str()
            .unwrap()
            .contains("Ship it?"),
        "{ask}"
    );
    let state = ask["requestState"].as_str().unwrap().to_owned();
    assert_eq!(state.len(), 32);
    assert!(writes(&h.calls).is_empty());

    // The same handle on another tool is refused and used up.
    let wrong = retry(
        &h,
        "slack_add_reaction",
        hello("Ship it?"),
        &state,
        "accept",
    )
    .await;
    assert_eq!(wrong["isError"], true, "{wrong}");
    let again = retry(
        &h,
        "slack_send_message",
        hello("Ship it?"),
        &state,
        "accept",
    )
    .await;
    assert_eq!(again["isError"], true, "{again}");
    assert!(writes(&h.calls).is_empty());

    // A fresh confirmation, accepted, sends once.
    let ask = h
        .stateless(
            "tools/call",
            json!({ "name": "slack_send_message", "arguments": hello("Ship it?") }),
            true,
            None,
        )
        .await["result"]
        .clone();
    let state = ask["requestState"].as_str().unwrap();
    let done = retry(&h, "slack_send_message", hello("Ship it?"), state, "accept").await;
    let out = structured(&done);
    assert_eq!(out["status"], "sent", "{done}");
    assert_eq!(out["decided_in"], "acme-stateless", "{done}");
    assert_eq!(writes(&h.calls).len(), 1);

    // Declined: never sent.
    let ask = h
        .stateless(
            "tools/call",
            json!({ "name": "slack_send_message", "arguments": hello("Ship it?") }),
            true,
            None,
        )
        .await["result"]
        .clone();
    let state = ask["requestState"].as_str().unwrap();
    let done = retry(
        &h,
        "slack_send_message",
        hello("Ship it?"),
        state,
        "decline",
    )
    .await;
    assert_eq!(structured(&done)["status"], "rejected", "{done}");
    assert_eq!(writes(&h.calls).len(), 1);
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_2026_client_without_elicitation_falls_back_to_app_approval() {
    let h = http(&[]).await;
    let out = h.call("slack_send_message", hello("Ship it?")).await;
    assert!(
        out.get("resultType").is_none_or(|t| t == "complete"),
        "{out}"
    );
    let out = structured(&out);
    assert_eq!(out["status"], "pending", "{out}");

    // "Ask in the agent" off: even a client that can confirm waits in PR Nexus.
    h.settings(|s| s.slack_elicit = false);
    let out = h
        .stateless(
            "tools/call",
            json!({ "name": "slack_send_message", "arguments": hello("Ship it?") }),
            true,
            None,
        )
        .await["result"]
        .clone();
    assert_ne!(out["resultType"], "input_required", "{out}");
    assert_eq!(structured(&out)["status"], "pending", "{out}");
    assert!(writes(&h.calls).is_empty());

    // The user approves in PR Nexus.
    let id = app_id(&h.env, &out["structuredContent"]["proposal_id"]);
    h.control.decide(id, true).await.unwrap();
    assert_eq!(writes(&h.calls).len(), 1);
    h.stop().await;
}

// Response volume (SPEC §10.1.2): file windows, compact search, message fields.

/// Answers every read with one fixed JSON reply.
struct Fixed(String);

impl Upstream for Fixed {
    fn caller(&self, _state: &AppState, _ws: &Exposed) -> Result<Arc<dyn ToolCaller>, AppError> {
        Ok(Arc::new(FixedCaller(self.0.clone())))
    }
    fn enterprise(&self, state: &AppState, account: &Account) -> Option<String> {
        Fixtures.enterprise(state, account)
    }
    fn granted_scopes(&self, _state: &AppState, _account: &Account) -> Option<Vec<String>> {
        None
    }
}

struct FixedCaller(String);

impl ToolCaller for FixedCaller {
    fn call(&self, _tool: &str, _arguments: JsonObject) -> Result<ToolOutput, ProviderError> {
        Ok(ToolOutput {
            text: self.0.clone(),
            structured: None,
            is_error: false,
            images: Vec::new(),
        })
    }
}

fn fixed(reply: Value) -> Env {
    env(&[ACME, GRID_TEAM], Arc::new(Fixed(reply.to_string())))
}

fn result_len(reply: &Value) -> usize {
    reply["results"][0]["content"]
        .as_str()
        .unwrap()
        .chars()
        .count()
}

/// A realistic file: `lines` lines of mixed text, with accents and emoji.
fn big_file(lines: usize) -> String {
    let mut text = String::from("# release-notes.md (ID: F0ACME0001)\nType: markdown\n\n");
    for i in 0..lines {
        text.push_str(&format!(
            "- Change {i}: café déjà vu, équipe, 🚀 release notes for the cache layer and its tests.\n"
        ));
    }
    text
}

#[test]
fn a_long_file_comes_back_in_char_windows_with_its_total_size() {
    let text = big_file(900);
    let text = text.replace("F0ACME0001", "T0ACME0001/F0ACME0001");
    let total = text.trim().chars().count();
    assert!(total > 60_000, "{total}");
    let env = fixed(json!({ "result": text }));
    let file = format!("{ACME}/F0ACME0001");

    let first = call(&env, "slack_read_file", json!({ "file_id": file })).unwrap();
    let result = &first["results"][0];
    assert_eq!(result["total_chars"], total, "{result}");
    assert_eq!(result["offset"], 0);
    assert_eq!(result["returned_chars"], 20_000);
    assert_eq!(result["truncated"], true);
    assert_eq!(result["next_offset"], 20_000);
    assert_eq!(result["content"].as_str().unwrap().chars().count(), 20_000);
    assert_eq!(first["workspace"]["domain"], "acme");

    // Page through with next_offset; the pieces join back into the file.
    let mut joined = result["content"].as_str().unwrap().to_owned();
    let mut next = result["next_offset"].as_u64();
    while let Some(offset) = next {
        let page = call(
            &env,
            "slack_read_file",
            json!({ "file_id": file, "offset": offset }),
        )
        .unwrap();
        let result = &page["results"][0];
        assert_eq!(result["offset"], offset);
        joined.push_str(result["content"].as_str().unwrap());
        next = result["next_offset"].as_u64();
    }
    assert_eq!(joined.chars().count(), total);
    assert_eq!(joined, text.trim());
    let whole = joined.chars().count() + serde_json::to_string(&first).unwrap().chars().count()
        - result_len(&first);
    println!(
        "slack_read_file: default window {} chars, whole reply about {whole} chars, file {total} chars",
        serde_json::to_string(&first).unwrap().chars().count()
    );

    // Offsets count chars, not bytes, and never split a char.
    let emoji = fixed(json!({ "result": "é🚀ab" }));
    let part = call(
        &emoji,
        "slack_read_file",
        json!({ "file_id": file, "offset": 1, "max_chars": 2 }),
    )
    .unwrap();
    let result = &part["results"][0];
    assert_eq!(result["content"], "🚀a", "{result}");
    assert_eq!(result["total_chars"], 4);
    assert_eq!(result["returned_chars"], 2);
    assert_eq!(result["next_offset"], 3);

    // Past the end: empty, not truncated.
    let end = call(
        &emoji,
        "slack_read_file",
        json!({ "file_id": file, "offset": 99 }),
    )
    .unwrap();
    assert_eq!(end["results"][0]["content"], "");
    assert_eq!(end["results"][0]["truncated"], false);

    for bad in [json!(0), json!(200_001)] {
        let err = call(
            &env,
            "slack_read_file",
            json!({ "file_id": file, "max_chars": bad }),
        )
        .unwrap_err();
        assert_eq!(err.kind, "validation");
    }
    let all = call(
        &env,
        "slack_read_file",
        json!({ "file_id": file, "max_chars": 200_000 }),
    )
    .unwrap();
    assert_eq!(all["results"][0]["truncated"], false);
}

/// `count` search hits in Slack's documented shape.
fn search_reply(count: usize) -> Value {
    let mut text = format!("# Search Results\n\n## Messages ({count} results)\n");
    for i in 0..count {
        text.push_str(&format!(
            "### Result {n} of {count}\nChannel: #team-reviews (ID: C0ACME0001)\nFrom: Ada Lovelace <ada@acme.example> (ID: U0ACME0001) \nTime: 2026-10-21 14:03\nMessage_ts: 176105538{i}.000100\nPermalink: [link](https://acme.slack.com/archives/C0ACME0001/p176105538{i}000100)\nText: \nCan someone review the cache PR number {i}? It changes the eviction policy, adds tests for the new path and updates the release notes so the team can follow along.\nSecond line of the message.\n\n---\n\n",
            n = i + 1
        ));
    }
    json!({ "results": text, "pagination_info": "There are no more results.\n" })
}

#[test]
fn search_results_are_one_compact_line_per_match_and_verbose_keeps_slacks_text() {
    let env = fixed(search_reply(20));
    let reply = call(&env, "slack_search_public", json!({ "query": "cache" })).unwrap();
    let result = &reply["results"][0];
    let lines: Vec<&str> = result["content"].as_str().unwrap().lines().collect();
    assert_eq!(lines.len(), 20, "{reply}");
    assert_eq!(result["matches"], 20);
    let first = lines[0];
    assert!(
        first.starts_with("#team-reviews (T0ACME0001/C0ACME0001) | 1761055380.000100 | Ada Lovelace | Can someone review"),
        "{first}"
    );
    assert!(
        first.ends_with("| https://acme.slack.com/archives/C0ACME0001/p1761055380000100"),
        "{first}"
    );
    assert!(
        first.contains("Second line of the message.") || first.contains('…'),
        "{first}"
    );
    let excerpt = first.split(" | ").nth(3).unwrap();
    assert!(excerpt.chars().count() <= 201, "{excerpt}");
    assert!(
        !first.contains("acme.example"),
        "author email dropped: {first}"
    );
    // The workspace is named once, at the top.
    assert_eq!(reply["workspace"]["domain"], "acme");
    assert!(result.get("workspace").is_none());
    assert!(reply.get("note").is_none());
    assert_eq!(reply["untrusted_content"], true);

    let verbose = call(
        &env,
        "slack_search_public",
        json!({ "query": "cache", "verbose": true }),
    )
    .unwrap();
    assert!(content(&verbose).contains("### Result 1 of 20"));
    let short = serde_json::to_string(&reply).unwrap().chars().count();
    let full = serde_json::to_string(&verbose).unwrap().chars().count();
    println!("search 20 hits: compact {short} chars, verbose {full} chars");
    assert!(short < full, "compact {short}, verbose {full}");

    let longer = call(
        &env,
        "slack_search_public",
        json!({ "query": "cache", "max_excerpt_chars": 2000 }),
    )
    .unwrap();
    assert!(content(&longer).contains("Second line of the message."));
}

#[test]
fn private_search_needs_the_private_search_setting_and_the_old_name_still_works() {
    let env = both();
    let refused = call(
        &env,
        "slack_search_public",
        json!({ "query": "agenda", "private": true }),
    )
    .unwrap_err();
    assert_eq!(refused.kind, "forbidden");
    assert!(
        refused.message.contains("Slack private search"),
        "{}",
        refused.message
    );

    let mut settings = config::load(&env.state.store).unwrap();
    settings.slack_private_search = true;
    // The user switched the old private tool off under Permissions.
    settings.disabled_tools = vec!["slack_search_public_and_private".into()];
    config::save(&env.state.store, &settings).unwrap();
    let refused = call(
        &env,
        "slack_search_public",
        json!({ "query": "agenda", "private": true }),
    )
    .unwrap_err();
    assert_eq!(refused.kind, "forbidden");

    let mut settings = config::load(&env.state.store).unwrap();
    settings.disabled_tools.clear();
    config::save(&env.state.store, &settings).unwrap();
    let reply = call(
        &env,
        "slack_search_public",
        json!({ "query": "agenda", "private": true }),
    )
    .unwrap();
    assert!(content(&reply).contains("leads-private"), "{reply}");
    let public = call(&env, "slack_search_public", json!({ "query": "agenda" })).unwrap();
    assert!(!content(&public).contains("leads-private"), "{public}");
}

/// `count` channel messages in Slack's documented shape, some long.
fn channel_reply(count: usize) -> Value {
    let mut text = String::from("Channel: #team-reviews (C0ACME0001)\n");
    for i in 0..count {
        let body = if i % 5 == 0 {
            "é🚀 long message ".repeat(300)
        } else {
            format!("Message {i}: can someone review the cache PR? Thanks <@U0ACME0001>.")
        };
        text.push_str(&format!(
            "\n=== Message from Ada Lovelace (U0ACME0001) at 2026-10-21 14:{:02} UTC === \nMessage TS: 17610553{i:02}.000100\n{body}\n",
            i % 60
        ));
    }
    json!({ "messages": text, "pagination_info": "There are no more messages available.\n" })
}

fn thread_reply(count: usize) -> Value {
    let mut text = String::from(
        "=== THREAD PARENT MESSAGE ===\nFrom: Ada Lovelace <ada@acme.example> (U0ACME0001)\nTime: 2026-10-21 14:03 UTC\nMessage TS: 1761055380.000100\nCan someone review the cache PR?\n",
    );
    text.push_str(&format!("\n=== THREAD REPLIES ({count} total) ===\n"));
    for i in 0..count {
        let body = if i % 4 == 0 {
            "Reply with details: ".to_owned() + &"déjà vu 🚀 ".repeat(250)
        } else {
            format!("Reply {i}: on it.")
        };
        text.push_str(&format!(
            "\n--- Reply {n} of {count} ---\nFrom: Grace Hopper (U0ACME0002)\nTime: 2026-10-21 15:00 UTC\nMessage TS: 17610554{i:02}.000200\n{body}\n",
            n = i + 1
        ));
    }
    json!({ "messages": text, "pagination_info": "There are no more messages in this thread.\n" })
}

#[test]
fn channel_and_thread_reads_pick_fields_and_cut_long_messages() {
    let channel = format!("{ACME}/C0ACME0001");
    let env = fixed(channel_reply(50));
    let reply = call(&env, "slack_read_channel", json!({ "channel_id": channel })).unwrap();
    let messages = reply["results"][0]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 50, "{reply}");
    let mut keys: Vec<&str> = messages[1]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["author", "text", "ts"]);
    assert_eq!(messages[1]["author"], "Ada Lovelace");
    assert_eq!(messages[1]["ts"], "1761055301.000100");
    let long = messages[0]["text"].as_str().unwrap();
    assert!(long.contains("… [truncated, 4799 chars total]"), "{long}");
    assert!(reply["results"][0].get("content").is_none());

    let full = call(
        &env,
        "slack_read_channel",
        json!({ "channel_id": channel, "max_message_chars": 0, "fields": ["ts", "author", "time", "text"] }),
    )
    .unwrap();
    let messages = full["results"][0]["messages"].as_array().unwrap();
    assert_eq!(messages[0]["text"].as_str().unwrap().chars().count(), 4799);
    assert_eq!(messages[0]["time"], "2026-10-21 14:00 UTC");
    let lean = serde_json::to_string(&reply).unwrap().chars().count();
    let whole = serde_json::to_string(&full).unwrap().chars().count();
    let before = channel_reply(50)["messages"]
        .as_str()
        .unwrap()
        .chars()
        .count();
    println!(
        "channel 50 messages: default {lean} chars, uncut {whole} chars, Slack text {before} chars"
    );
    assert!(lean < whole);

    let only_ts = call(
        &env,
        "slack_read_channel",
        json!({ "channel_id": channel, "fields": ["ts"] }),
    )
    .unwrap();
    assert_eq!(
        only_ts["results"][0]["messages"][0],
        json!({ "ts": "1761055300.000100" })
    );
    let bad = call(
        &env,
        "slack_read_channel",
        json!({ "channel_id": channel, "fields": ["body"] }),
    )
    .unwrap_err();
    assert_eq!(bad.kind, "validation");

    let env = fixed(thread_reply(40));
    let reply = call(
        &env,
        "slack_read_thread",
        json!({ "channel_id": channel, "message_ts": "1761055380.000100" }),
    )
    .unwrap();
    let messages = reply["results"][0]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 41, "{reply}");
    assert_eq!(messages[0]["author"], "Ada Lovelace");
    assert_eq!(messages[0]["text"], "Can someone review the cache PR?");
    assert_eq!(messages[1]["author"], "Grace Hopper");
    assert!(
        messages[1]["text"]
            .as_str()
            .unwrap()
            .contains("[truncated,")
    );
    let uncut = call(
        &env,
        "slack_read_thread",
        json!({ "channel_id": channel, "message_ts": "1761055380.000100", "max_message_chars": 0 }),
    )
    .unwrap();
    let lean = serde_json::to_string(&reply).unwrap().chars().count();
    let whole = serde_json::to_string(&uncut).unwrap().chars().count();
    let before = thread_reply(40)["messages"]
        .as_str()
        .unwrap()
        .chars()
        .count();
    println!(
        "thread 41 messages: default {lean} chars, uncut {whole} chars, Slack text {before} chars"
    );
    assert!(lean < whole);

    // The demo bullet format parses too.
    let demo = both();
    let reply = call(
        &demo,
        "slack_read_channel",
        json!({ "channel_id": channel }),
    )
    .unwrap();
    assert_eq!(
        reply["results"][0]["messages"][0]["author"], "Ada Lovelace",
        "{reply}"
    );
}

#[test]
fn char_helpers_never_split_a_char() {
    use super::compact::{cut_message, truncate_chars, window};
    assert_eq!(truncate_chars("é🚀a", 2), ("é🚀", true));
    assert_eq!(truncate_chars("abc", 5), ("abc", false));
    assert_eq!(cut_message("ééé", 2), "éé… [truncated, 3 chars total]");
    assert_eq!(cut_message("ééé", 0), "ééé");
    let w = window("a🚀b", 1, 1);
    assert_eq!(w["content"], "🚀");
    assert_eq!(w["next_offset"], 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_old_private_search_name_is_callable_but_not_listed() {
    let h = http(&[]).await;
    let session = h.legacy_session().await;
    let listed = |reply: &Value| -> Vec<String> {
        reply["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let names = listed(&{
        let response = h
            .http
            .post(&h.url)
            .header("accept", "application/json, text/event-stream")
            .bearer_auth(&h.token)
            .header("mcp-session-id", &session)
            .json(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}))
            .send()
            .await
            .unwrap();
        message(&response.text().await.unwrap())
    });
    assert!(names.iter().any(|n| n == "slack_search_public"));
    assert!(
        !names.iter().any(|n| n == "slack_search_public_and_private"),
        "{names:?}"
    );

    // Private search off: the old name is refused like private: true.
    let refused = h
        .legacy_call(
            &session,
            "slack_search_public_and_private",
            json!({ "query": "agenda" }),
        )
        .await;
    assert_eq!(refused["isError"], true, "{refused}");
    assert_eq!(structured(&refused)["kind"], "forbidden", "{refused}");

    h.settings(|s| s.slack_private_search = true);
    let reply = h
        .legacy_call(
            &session,
            "slack_search_public_and_private",
            json!({ "query": "agenda" }),
        )
        .await;
    assert!(
        structured(&reply)["results"][0]["content"]
            .as_str()
            .unwrap()
            .contains("leads-private"),
        "{reply}"
    );

    // Switched off under Permissions: refused, and slack_search_public stays usable.
    h.settings(|s| s.disabled_tools = vec!["slack_search_public_and_private".into()]);
    let refused = h
        .legacy_call(
            &session,
            "slack_search_public_and_private",
            json!({ "query": "agenda" }),
        )
        .await;
    assert_eq!(structured(&refused)["kind"], "forbidden", "{refused}");
    let refused = h
        .legacy_call(
            &session,
            "slack_search_public",
            json!({ "query": "agenda", "private": true }),
        )
        .await;
    assert_eq!(structured(&refused)["kind"], "forbidden", "{refused}");
    let public = h
        .legacy_call(&session, "slack_search_public", json!({ "query": "cache" }))
        .await;
    assert_ne!(public["isError"], true, "{public}");
    h.stop().await;
}

// Editing a canvas (SPEC §10.1.3): `canvases.edit` behind the same
// proposals as creating one.

fn canvas_update(operation: &str) -> Value {
    let mut args = json!({
        "workspace": "acme",
        "canvas_id": "T0ACME0001/F0ACME0002",
        "operation": operation,
    });
    match operation {
        "insert_after" | "insert_before" => {
            args["section_id"] = json!("temp:C:abc123");
            args["content"] = json!("## Next week");
        }
        "insert_at_start" | "insert_at_end" => args["content"] = json!("## Next week"),
        "replace" => args["content"] = json!("# Review rota\n\n## Next week"),
        "delete" => args["section_id"] = json!("temp:C:abc123"),
        "rename" => args["title"] = json!("Review rota 2027"),
        _ => {}
    }
    args
}

#[test]
fn a_canvas_edit_waits_with_the_allowlist_then_goes_to_canvases_edit_once() {
    let (env, calls) = sending(&[ACME_CHANNEL], false);
    let out = call(&env, "slack_update_canvas", canvas_update("insert_after")).unwrap();
    assert_eq!(out["status"], "pending", "{out}");
    assert_eq!(out["held"]["reason"], "no_channel");
    assert!(out["channel_id"].is_null());
    assert!(writes(&calls).is_empty(), "nothing reaches Slack first");

    let id = app_id(&env, &out["proposal_id"]);
    let listed = super::sends::list(&env.state);
    assert_eq!(
        listed[0].arguments["canvas_id"], "F0ACME0002",
        "bare canvas ID"
    );
    let sent = super::sends::decide(&env.state, id, true).unwrap();
    assert_eq!(sent.status, super::sends::Status::Sent, "{:?}", sent.error);
    let made = writes(&calls);
    assert_eq!(made.len(), 1);
    let (domain, tool, args) = &made[0];
    assert_eq!(
        (domain.as_str(), tool.as_str()),
        ("acme", "slack_update_canvas")
    );
    assert_eq!(args["operation"], "insert_after");
    assert_eq!(args["section_id"], "temp:C:abc123");
    assert_eq!(args["content"], "## Next week");
    assert!(sent.result.is_some() && sent.error.is_none());
    assert_eq!(
        sent.link.as_deref(),
        Some("https://acme.slack.com/docs/T0ACME0001/F0ACME0002")
    );
    assert_eq!(
        super::sends::decide(&env.state, id, true).unwrap_err().kind,
        "conflict"
    );
    assert_eq!(writes(&calls).len(), 1);
}

#[test]
fn a_canvas_edit_follows_the_other_send_modes() {
    let (env, calls) = sending(&[], false);
    with_mode(&env, SlackSendMode::ApproveAll);
    let held = call(&env, "slack_update_canvas", canvas_update("rename")).unwrap();
    assert_eq!(held["held"]["reason"], "approve_all");

    with_mode(&env, SlackSendMode::Allowlist);
    let crossed = as_session("s1", || {
        call(
            &env,
            "slack_read_channel",
            json!({ "channel_id": LABS_CHANNEL }),
        )
        .unwrap();
        call(&env, "slack_update_canvas", canvas_update("delete")).unwrap()
    });
    assert_eq!(crossed["held"]["reason"], "read_other_workspace");
    assert!(writes(&calls).is_empty());

    with_mode(&env, SlackSendMode::Automatic);
    let out = call(&env, "slack_update_canvas", canvas_update("replace")).unwrap();
    assert_eq!(out["status"], "sent", "{out}");
    assert_eq!(out["auto_sent"], true);
    assert_eq!(
        out["link"],
        "https://acme.slack.com/docs/T0ACME0001/F0ACME0002"
    );
    assert_eq!(writes(&calls).len(), 1);
}

#[test]
fn every_canvas_operation_keeps_only_its_own_fields() {
    let (env, calls) = sending(&[], false);
    with_mode(&env, SlackSendMode::Automatic);
    for operation in [
        "insert_after",
        "insert_before",
        "insert_at_start",
        "insert_at_end",
        "replace",
        "delete",
        "rename",
    ] {
        let mut args = canvas_update(operation);
        args["canvas_id"] = json!("F0ACME0002");
        let out = call(&env, "slack_update_canvas", args).unwrap();
        assert_eq!(out["status"], "sent", "{operation}: {out}");
    }
    let mut section = canvas_update("replace");
    section["section_id"] = json!("temp:C:abc123");
    call(&env, "slack_update_canvas", section).unwrap();
    let mut upper = canvas_update("rename");
    upper["operation"] = json!(" Rename ");
    call(&env, "slack_update_canvas", upper).unwrap();

    let made = writes(&calls);
    assert_eq!(made.len(), 9);
    let keys = |i: usize| -> Vec<String> {
        let mut keys: Vec<String> = made[i].2.keys().cloned().collect();
        keys.sort();
        keys
    };
    assert_eq!(keys(0), ["canvas_id", "content", "operation", "section_id"]);
    assert_eq!(keys(2), ["canvas_id", "content", "operation"]);
    assert_eq!(keys(4), ["canvas_id", "content", "operation"]);
    assert_eq!(keys(5), ["canvas_id", "operation", "section_id"]);
    assert_eq!(keys(6), ["canvas_id", "operation", "title"]);
    assert_eq!(made[6].2["title"], "Review rota 2027");
    assert_eq!(keys(7), ["canvas_id", "content", "operation", "section_id"]);
    assert_eq!(made[8].2["operation"], "rename");
    assert!(
        made.iter()
            .all(|(_, _, args)| args["canvas_id"] == "F0ACME0002")
    );
}

#[test]
fn a_canvas_edit_checks_its_workspace_canvas_and_operation_fields() {
    let (env, calls) = sending(&[], false);
    with_mode(&env, SlackSendMode::Automatic);
    let bad: Vec<(&str, Value)> = vec![
        ("workspace", json!("all")),
        ("workspace", json!("")),
        ("workspace", json!("nowhere")),
        ("canvas_id", json!("not an id")),
        ("canvas_id", json!("T0ACME0001/C0ACME0001")),
        ("canvas_id", json!("E0ACMELAB1/F0ACMELAB0002")),
        ("operation", json!("append")),
        ("changes", json!([])),
    ];
    for (field, value) in bad {
        let mut args = canvas_update("insert_after");
        args[field] = value;
        let err = call(&env, "slack_update_canvas", args).unwrap_err();
        assert_eq!(err.kind, "validation", "{field}: {}", err.message);
    }
    // Each operation takes only its fields.
    let cases: Vec<(&str, &str, Option<Value>)> = vec![
        ("insert_after", "section_id", None),
        ("insert_before", "content", Some(json!("  "))),
        (
            "insert_at_start",
            "section_id",
            Some(json!("temp:C:abc123")),
        ),
        ("insert_at_end", "content", None),
        ("replace", "content", None),
        ("delete", "content", Some(json!("x"))),
        ("delete", "section_id", None),
        ("rename", "title", Some(json!(" "))),
        ("rename", "content", Some(json!("x"))),
        ("rename", "section_id", Some(json!("temp:C:abc123"))),
        ("insert_at_end", "title", Some(json!("Nope"))),
        ("delete", "section_id", Some(json!("bad id!"))),
    ];
    for (operation, field, value) in cases {
        let mut args = canvas_update(operation);
        match value {
            Some(value) => args[field] = value,
            None => {
                args.as_object_mut().unwrap().remove(field);
            }
        }
        let err = call(&env, "slack_update_canvas", args).unwrap_err();
        assert_eq!(
            err.kind, "validation",
            "{operation} {field}: {}",
            err.message
        );
    }
    let mut long = canvas_update("insert_at_end");
    long["content"] = json!("x".repeat(1024 * 1024 + 1));
    let err = call(&env, "slack_update_canvas", long).unwrap_err();
    assert!(err.message.contains("1 MiB"), "{}", err.message);
    assert!(writes(&calls).is_empty());

    // The Grid workspace's own team ID qualifies its canvases too.
    let mut labs = canvas_update("rename");
    labs["workspace"] = json!("acme-labs");
    labs["canvas_id"] = json!("T0ACMELAB1/F0ACMELAB0002");
    let out = call(&env, "slack_update_canvas", labs).unwrap();
    assert_eq!(out["status"], "sent", "{out}");
    assert_eq!(writes(&calls)[0].0, "acme-labs");
    assert_eq!(
        out["link"],
        "https://acme-labs.slack.com/docs/T0ACMELAB1/F0ACMELAB0002"
    );
}

/// Fixtures, but `canvases.edit` answers with `error`.
struct CanvasEditRefused(fn() -> ProviderError);

impl Upstream for CanvasEditRefused {
    fn caller(&self, state: &AppState, ws: &Exposed) -> Result<Arc<dyn ToolCaller>, AppError> {
        Fixtures.caller(state, ws)
    }
    fn enterprise(&self, state: &AppState, account: &Account) -> Option<String> {
        Fixtures.enterprise(state, account)
    }
    fn granted_scopes(&self, _state: &AppState, _account: &Account) -> Option<Vec<String>> {
        None
    }
    fn web_api(&self, _state: &AppState, _ws: &Exposed) -> Result<Arc<dyn ToolCaller>, AppError> {
        Ok(Arc::new(EditRefusedCaller(self.0)))
    }
}

#[test]
fn canvas_edit_errors_say_what_to_do() {
    use pr_nexus_providers::slack_mcp::canvases_edit::map_error;
    type Case = (fn() -> ProviderError, &'static str, &'static str);
    let cases: [Case; 6] = [
        (
            || map_error("missing_scope", None),
            "forbidden",
            "`canvases:write`",
        ),
        (
            || map_error("canvas_not_found", None),
            "api",
            "may have been deleted",
        ),
        (
            || map_error("canvas_editing_failed", None),
            "api",
            "section ID",
        ),
        (|| map_error("cant_edit_canvas", None), "api", "permission"),
        (
            || map_error("free_team_not_allowed", None),
            "api",
            "free plan",
        ),
        (
            || map_error("ratelimited", Some(9)),
            "rate_limited",
            "Slack rate limit",
        ),
    ];
    for (error, kind, words) in cases {
        let env = env(&[ACME, GRID_TEAM], Arc::new(CanvasEditRefused(error)));
        let mut settings = config::load(&env.state.store).unwrap();
        settings.slack_sends = true;
        settings.slack_send_mode = SlackSendMode::Automatic;
        config::save(&env.state.store, &settings).unwrap();
        let err = call(&env, "slack_update_canvas", canvas_update("delete")).unwrap_err();
        assert_eq!(err.kind, kind, "{}", err.message);
        assert!(err.message.contains(words), "{kind}: {}", err.message);
        if kind == "forbidden" {
            assert!(err.message.contains("Sign in again"), "{}", err.message);
        }
        let listed = super::sends::list(&env.state);
        assert_eq!(listed[0].status, super::sends::Status::Failed);
        assert!(listed[0].link.is_none());
    }
}

#[test]
fn a_canvas_edit_is_confirmed_in_the_agent_with_its_operation() {
    let (env, calls) = sending(&[], false);
    let ask = asking(Answer::Accept);
    let out = super::session::with(
        Caller {
            session: Some("s1".into()),
            client: Some("acme-agent".into()),
            ask: Some(ask.clone() as Arc<dyn Ask>),
        },
        || call(&env, "slack_update_canvas", canvas_update("insert_after")),
    )
    .unwrap();
    assert_eq!(out["status"], "sent", "{out}");
    assert_eq!(out["decided_in"], "acme-agent");
    {
        let shown = ask.shown.lock().unwrap();
        assert!(
            shown[0].starts_with("Update this Slack canvas as you?"),
            "{}",
            shown[0]
        );
        assert!(
            shown[0].contains("Canvas: T0ACME0001/F0ACME0002"),
            "{}",
            shown[0]
        );
        assert!(shown[0].contains("Operation: insert after a section"));
        assert!(shown[0].contains("Section: temp:C:abc123"));
        assert!(shown[0].contains("Content:\n## Next week"));
        assert!(!shown[0].contains("Channel:"));
    }
    assert_eq!(writes(&calls).len(), 1);

    let ask = asking(Answer::Decline);
    let out = super::session::with(
        Caller {
            session: Some("s1".into()),
            client: Some("acme-agent".into()),
            ask: Some(ask.clone() as Arc<dyn Ask>),
        },
        || call(&env, "slack_update_canvas", canvas_update("rename")),
    )
    .unwrap();
    assert_eq!(out["status"], "rejected", "{out}");
    let shown = ask.shown.lock().unwrap();
    assert!(shown[0].contains("Operation: rename the canvas"));
    assert!(shown[0].contains("Title: Review rota 2027"));
    assert_eq!(writes(&calls).len(), 1);
}

#[test]
fn updating_canvases_defaults_on_and_is_destructive() {
    use crate::mcp::Capability;
    let saved = config::McpSettings::default();
    assert!(saved.tool_selected(Capability::SlackSends, "slack_update_canvas"));
    let off = config::McpSettings {
        disabled_tools: vec!["slack_update_canvas".into()],
        ..config::McpSettings::default()
    };
    assert!(!off.tool_selected(Capability::SlackSends, "slack_update_canvas"));
    assert!(off.tool_selected(Capability::SlackSends, "slack_create_canvas"));
    assert_eq!(
        super::sends::send_scope("slack_update_canvas"),
        Some("canvases:write")
    );
    assert!(super::sends::web_api_tool("slack_update_canvas"));
    assert_eq!(super::upstream::per_minute("slack_update_canvas"), 50);
    let spec = super::sends::send_tools()
        .into_iter()
        .find(|spec| spec.name == "slack_update_canvas")
        .unwrap();
    assert!(spec.destructive);
    assert_eq!(spec.capability, Capability::SlackSends);
    let schema = serde_json::to_value((spec.input_schema)()).unwrap();
    let mut required: Vec<&str> = schema["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    required.sort();
    assert_eq!(required, ["canvas_id", "operation", "workspace"]);
    let mut props: Vec<&str> = schema["properties"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    props.sort();
    assert_eq!(
        props,
        [
            "canvas_id",
            "content",
            "operation",
            "section_id",
            "title",
            "workspace"
        ]
    );
}
