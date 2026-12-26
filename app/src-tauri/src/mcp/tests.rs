//! The server end to end on an ephemeral port: auth, DNS-rebinding
//! checks, `tools/list` and every read tool over the demo seed. Nothing
//! here leaves 127.0.0.1.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::audit::{AuditEvent, AuditSink, Outcome};
use super::control::{McpControl, ServerState};
use pr_nexus_core::store::AuditOutcome;

use super::config::{self, SlackSendMode};
use super::{Capability, McpSettings};
use crate::state::AppState;

#[derive(Default)]
struct Recorder(Mutex<Vec<AuditEvent>>);

impl AuditSink for Recorder {
    fn record(&self, event: &AuditEvent) {
        self.0.lock().unwrap().push(event.clone());
    }
}

struct Harness {
    state: Arc<AppState>,
    control: Arc<McpControl>,
    audit: Arc<Recorder>,
    url: String,
    token: String,
    http: reqwest::Client,
    _dir: tempfile::TempDir,
}

async fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let state = Arc::new(AppState::for_tests(&dir.path().join("test.db"), true));
    crate::demo::seed_if_empty(&state.store).unwrap();
    let audit = Arc::new(Recorder::default());
    let control = Arc::new(McpControl::with_audit(state.clone(), audit.clone(), None).unwrap());
    let view = control
        .update(McpSettings {
            enabled: true,
            ..McpSettings::default()
        })
        .await
        .unwrap();
    assert_eq!(
        view.status.state,
        ServerState::Running,
        "{:?}",
        view.status.error
    );
    let url = view.status.url.unwrap();
    assert!(url.starts_with("http://127.0.0.1:"));
    let token = control.token().await.unwrap();
    Harness {
        state,
        control,
        audit,
        url,
        token,
        http: reqwest::Client::new(),
        _dir: dir,
    }
}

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

impl Harness {
    fn post(&self, body: &Value) -> reqwest::RequestBuilder {
        self.http
            .post(&self.url)
            .header("accept", "application/json, text/event-stream")
            .json(body)
    }

    /// `initialize` plus `notifications/initialized`; returns the session id.
    async fn session(&self) -> String {
        let response = self
            .post(&json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "acme-agent", "version": "1.0"}}
            }))
            .bearer_auth(&self.token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let session = response.headers()["mcp-session-id"]
            .to_str()
            .unwrap()
            .to_owned();
        let init = message(&response.text().await.unwrap());
        assert_eq!(init["result"]["serverInfo"]["name"], "pr-nexus");
        assert!(init["result"]["capabilities"]["tools"].is_object());
        assert!(init["result"]["capabilities"]["prompts"].is_object());
        let ack = self
            .post(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .bearer_auth(&self.token)
            .header("mcp-session-id", &session)
            .send()
            .await
            .unwrap();
        assert!(ack.status().is_success());
        session
    }

    async fn writes(&self, on: bool) {
        self.control
            .update(McpSettings {
                enabled: true,
                local_writes: on,
                ..McpSettings::default()
            })
            .await
            .unwrap();
    }

    fn store(&self) -> &pr_nexus_core::store::Store {
        &self.control.app_state().store
    }

    async fn rpc(&self, session: &str, id: u64, method: &str, params: Value) -> Value {
        let response = self
            .post(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .bearer_auth(&self.token)
            .header("mcp-session-id", session)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        message(&response.text().await.unwrap())
    }

    async fn call(&self, session: &str, tool: &str, arguments: Value) -> Value {
        let reply = self
            .rpc(
                session,
                7,
                "tools/call",
                json!({"name": tool, "arguments": arguments}),
            )
            .await;
        reply["result"].clone()
    }
}

fn initialize() -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "acme-agent", "version": "1.0"}}})
}

#[tokio::test(flavor = "multi_thread")]
async fn prompts_return_context_and_do_not_send() {
    let h = harness().await;
    let session = h.session().await;
    let listed = h.rpc(&session, 2, "prompts/list", json!({})).await;
    let names: Vec<&str> = listed["result"]["prompts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|prompt| prompt["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec![
            "summarize_pr",
            "prepare_review_request",
            "triage_my_reviews"
        ]
    );
    let summarized = h
        .rpc(
            &session,
            3,
            "prompts/get",
            json!({"name": "summarize_pr", "arguments": {"pr": "acme/widgets#4"}}),
        )
        .await;
    let summarized_text = summarized.to_string();
    assert!(summarized.get("error").is_none(), "{summarized}");
    assert!(
        summarized_text.contains("Document the latch"),
        "{summarized_text}"
    );
    assert!(summarized_text.contains("Do not send"), "{summarized_text}");
    let prepared = h
        .rpc(
            &session,
            4,
            "prompts/get",
            json!({
                "name": "prepare_review_request",
                "arguments": {"pr": "https://github.com/acme/widgets/pull/4"}
            }),
        )
        .await;
    let prepared_text = prepared.to_string();
    assert!(
        prepared_text.contains("Do not send the note"),
        "{prepared_text}"
    );
    assert!(
        prepared_text.contains("Document the latch"),
        "{prepared_text}"
    );
    let triaged = h
        .rpc(
            &session,
            5,
            "prompts/get",
            json!({"name": "triage_my_reviews"}),
        )
        .await;
    let triaged_text = triaged.to_string();
    assert!(triaged.get("error").is_none(), "{triaged}");
    assert!(
        triaged_text.contains("Document the latch"),
        "{triaged_text}"
    );
    assert!(triaged_text.contains("Do not send"), "{triaged_text}");
    assert!(!triaged_text.contains("Add a latch"), "{triaged_text}");
    let unknown = h
        .rpc(&session, 6, "prompts/get", json!({"name": "nope"}))
        .await;
    assert!(
        unknown["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Unknown prompt")
    );
    let missing = h
        .rpc(
            &session,
            8,
            "prompts/get",
            json!({"name": "summarize_pr", "arguments": {"pr": "acme/widgets#99"}}),
        )
        .await;
    assert!(missing.get("error").is_some(), "{missing}");
    let events = h.audit.0.lock().unwrap().clone();
    let logged = events
        .iter()
        .find(|event| event.tool == "summarize_pr" && event.outcome == Outcome::Ok)
        .unwrap();
    assert!(logged.summary.contains("acme/widgets#4"));
    let logged_args = serde_json::to_string(&logged.arguments).unwrap();
    assert!(!logged_args.contains("Demo pull request"));
    h.control
        .update(McpSettings {
            enabled: true,
            reads: false,
            ..McpSettings::default()
        })
        .await
        .unwrap();
    let hidden = h.rpc(&session, 9, "prompts/list", json!({})).await;
    assert!(hidden["result"]["prompts"].as_array().unwrap().is_empty());
    let denied = h
        .rpc(
            &session,
            10,
            "prompts/get",
            json!({"name": "triage_my_reviews"}),
        )
        .await;
    assert!(
        denied["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Reads are turned off")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_without_the_right_token_are_rejected() {
    let h = harness().await;
    let missing = h.post(&initialize()).send().await.unwrap();
    assert_eq!(missing.status(), 401);
    assert_eq!(missing.headers()["www-authenticate"], "Bearer");
    let wrong = h
        .post(&initialize())
        .bearer_auth("pnx_not-the-token")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), 401);
    let scheme = h
        .post(&initialize())
        .header("authorization", &h.token)
        .send()
        .await
        .unwrap();
    assert_eq!(scheme.status(), 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn foreign_origins_and_hosts_are_rejected() {
    let h = harness().await;
    let origin = h
        .post(&initialize())
        .bearer_auth(&h.token)
        .header("origin", "https://evil.acme-labs.example")
        .send()
        .await
        .unwrap();
    assert_eq!(origin.status(), 403);
    let rebound = h
        .post(&initialize())
        .bearer_auth(&h.token)
        .header("host", "rebind.acme-labs.example")
        .send()
        .await
        .unwrap();
    assert_eq!(rebound.status(), 403);
    let port = h
        .url
        .trim_start_matches("http://127.0.0.1:")
        .trim_end_matches("/mcp")
        .to_owned();
    let own = h
        .post(&initialize())
        .bearer_auth(&h.token)
        .header("origin", format!("http://localhost:{port}"))
        .header("host", format!("localhost:{port}"))
        .send()
        .await
        .unwrap();
    assert_eq!(own.status(), 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_extra_host_is_allowed_on_the_same_port_and_the_token_stays_required() {
    let h = harness().await;
    let port: u16 = h
        .url
        .trim_start_matches("http://127.0.0.1:")
        .trim_end_matches("/mcp")
        .parse()
        .unwrap();
    let blocked = h
        .post(&initialize())
        .bearer_auth(&h.token)
        .header("host", format!("host.docker.internal:{port}"))
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status(), 403);
    assert!(blocked.text().await.unwrap().contains("Host not allowed"));

    let view = h
        .control
        .update(McpSettings {
            enabled: true,
            extra_allowed_hosts: vec![
                " Host.Docker.Internal ".into(),
                "*".into(),
                "http://host.docker.internal".into(),
                format!("only.acme-labs.example:{port}"),
            ],
            ..McpSettings::default()
        })
        .await
        .unwrap();
    assert_eq!(view.status.url.as_deref(), Some(h.url.as_str()));
    assert!(
        std::net::TcpListener::bind(("127.0.0.1", port)).is_err(),
        "the extra-host restart released {port}"
    );
    assert_eq!(
        view.settings.extra_allowed_hosts,
        vec![
            "host.docker.internal".to_owned(),
            format!("only.acme-labs.example:{port}"),
        ]
    );

    // A fresh client: the previous connection belonged to the process we just rebound.
    let http = reqwest::Client::new();
    let allowed = http
        .post(&h.url)
        .header("accept", "application/json, text/event-stream")
        .header("host", format!("Host.Docker.Internal:{port}"))
        .bearer_auth(&h.token)
        .json(&initialize())
        .send()
        .await
        .unwrap();
    let allowed_status = allowed.status();
    let allowed_body = allowed.text().await.unwrap();
    assert_eq!(allowed_status, 200, "{allowed_body}");

    let specific = http
        .post(&h.url)
        .header("accept", "application/json, text/event-stream")
        .header("host", format!("only.acme-labs.example:{port}"))
        .header("origin", format!("http://only.acme-labs.example:{port}"))
        .bearer_auth(&h.token)
        .json(&initialize())
        .send()
        .await
        .unwrap();
    assert_eq!(specific.status(), 200);

    let other = if port == 1 { 2 } else { port - 1 };
    let wrong_port = http
        .post(&h.url)
        .header("accept", "application/json, text/event-stream")
        .header("host", format!("only.acme-labs.example:{other}"))
        .bearer_auth(&h.token)
        .json(&initialize())
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_port.status(), 403);

    let v6 = http
        .post(&h.url)
        .header("accept", "application/json, text/event-stream")
        .header("host", format!("[::1]:{port}"))
        .bearer_auth(&h.token)
        .json(&initialize())
        .send()
        .await
        .unwrap();
    let v6_status = v6.status();
    let v6_body = v6.text().await.unwrap();
    assert_eq!(v6_status, 200, "{v6_body}");

    let foreign = http
        .post(&h.url)
        .header("accept", "application/json, text/event-stream")
        .header("host", "rebind.acme-labs.example")
        .bearer_auth(&h.token)
        .json(&initialize())
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 403);

    let bad_origin = http
        .post(&h.url)
        .header("accept", "application/json, text/event-stream")
        .header("origin", "https://host.docker.internal")
        .bearer_auth(&h.token)
        .json(&initialize())
        .send()
        .await
        .unwrap();
    assert_eq!(bad_origin.status(), 403);
    assert!(
        bad_origin
            .text()
            .await
            .unwrap()
            .contains("Origin not allowed")
    );

    let no_token = http
        .post(&h.url)
        .header("accept", "application/json, text/event-stream")
        .header("host", format!("host.docker.internal:{port}"))
        .json(&initialize())
        .send()
        .await
        .unwrap();
    assert_eq!(no_token.status(), 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_first_uses_share_one_stored_token() {
    let dir = tempfile::tempdir().unwrap();
    let state = Arc::new(AppState::for_tests(&dir.path().join("test.db"), true));
    let control = Arc::new(McpControl::new(state.clone(), None).unwrap());
    let calls: Vec<_> = (0..8)
        .map(|_| {
            let control = Arc::clone(&control);
            tokio::spawn(async move { control.token().await.unwrap() })
        })
        .collect();
    let mut tokens = Vec::new();
    for call in calls {
        tokens.push(call.await.unwrap());
    }
    assert!(tokens.iter().all(|token| token == &tokens[0]), "{tokens:?}");
    let stored = super::token::ensure(&state.vault.global()).unwrap();
    assert_eq!(stored, tokens[0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_regenerated_token_replaces_the_old_one_live() {
    let h = harness().await;
    h.control.regenerate().await.unwrap();
    let old = h
        .post(&initialize())
        .bearer_auth(&h.token)
        .send()
        .await
        .unwrap();
    assert_eq!(old.status(), 401);
    let fresh = h.control.token().await.unwrap();
    let new = h
        .post(&initialize())
        .bearer_auth(&fresh)
        .send()
        .await
        .unwrap();
    assert_eq!(new.status(), 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn tools_list_has_the_read_tools_with_schemas() {
    let h = harness().await;
    let session = h.session().await;
    let reply = h.rpc(&session, 2, "tools/list", json!({})).await;
    let tools = reply["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "list_profiles",
            "list_projects",
            "get_project",
            "list_prs",
            "get_pr",
            "get_review_stats"
        ]
    );
    for tool in tools {
        assert_eq!(tool["annotations"]["readOnlyHint"], true, "{tool}");
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        assert!(tool["description"].as_str().unwrap().len() > 80);
    }
    let list_prs = &tools[3]["inputSchema"];
    let schema = list_prs.to_string();
    for status in ["merge_ready", "ci_trouble", "no_review", "idle"] {
        assert!(schema.contains(status), "{status} missing from {schema}");
    }
    assert!(list_prs["properties"]["limit"].is_object());
}

/// Every `description` string anywhere in `value`.
fn descriptions<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                match (key.as_str(), child) {
                    ("description", Value::String(text)) => out.push(text),
                    _ => descriptions(child, out),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| descriptions(item, out)),
        _ => {}
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_facing_text_has_no_rust_doc_syntax() {
    let h = harness().await;
    h.writes(true).await;
    let session = h.session().await;
    let reply = h.rpc(&session, 2, "tools/list", json!({})).await;
    let mut texts = Vec::new();
    descriptions(&reply["result"]["tools"], &mut texts);
    assert!(texts.len() > 20, "{texts:?}");
    for text in texts {
        for bad in ["Some(", "[`", "::", "\n"] {
            assert!(!text.contains(bad), "{bad:?} in description {text:?}");
        }
    }
    let tools = reply["result"]["tools"].as_array().unwrap();
    assert!(tools.len() > 4, "write tools missing from the check");
    let starred = &tools[3]["inputSchema"]["properties"]["starred"]["description"];
    assert_eq!(
        starred,
        "true: starred only; false: not starred; omit: any."
    );
    for tool in [&tools[2], &tools[3]] {
        let limit = &tool["inputSchema"]["properties"]["limit"];
        assert_eq!(limit["minimum"], 1, "{limit}");
        assert_eq!(limit["maximum"], 200, "{limit}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn out_of_range_limits_are_refused() {
    let h = harness().await;
    let session = h.session().await;
    for limit in [0, 201] {
        let reply = h.call(&session, "list_prs", json!({"limit": limit})).await;
        assert_eq!(reply["isError"], true, "{reply}");
        assert_eq!(reply["structuredContent"]["kind"], "validation");
    }
    let ok = h.call(&session, "list_prs", json!({"limit": 200})).await;
    assert_ne!(ok["isError"], true, "{ok}");
}

#[tokio::test(flavor = "multi_thread")]
async fn read_tools_answer_from_the_store() {
    let h = harness().await;
    let session = h.session().await;

    let projects = h.call(&session, "list_projects", json!({})).await;
    assert_eq!(projects["isError"], false, "{projects}");
    let list = projects["structuredContent"]["projects"]
        .as_array()
        .unwrap();
    assert!(!list.is_empty());
    assert!(list.iter().all(|project| project["archived"] == false));
    let project = list
        .iter()
        .find(|project| project["pr_count"].as_u64() > Some(0))
        .expect("a project with PRs");
    let project_id = project["id"].as_i64().unwrap();
    assert!(project["jira_links"].is_array());
    assert!(project["open_pr_count"].as_u64() <= project["pr_count"].as_u64());

    let detail = h
        .call(
            &session,
            "get_project",
            json!({"project_id": project_id, "limit": 1}),
        )
        .await;
    let detail = &detail["structuredContent"];
    assert_eq!(detail["project"]["id"], project_id);
    assert_eq!(detail["prs"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(detail["prs"]["total"], project["pr_count"]);

    let all = h.call(&session, "list_prs", json!({})).await["structuredContent"].clone();
    let total = all["total"].as_u64().unwrap();
    assert!(total > 2);
    let page = h.call(&session, "list_prs", json!({"limit": 2})).await["structuredContent"].clone();
    assert_eq!(page["items"].as_array().unwrap().len(), 2);
    let cursor = page["next_cursor"].as_str().unwrap().to_owned();
    let next = h
        .call(&session, "list_prs", json!({"limit": 2, "cursor": cursor}))
        .await["structuredContent"]
        .clone();
    assert_ne!(next["items"][0]["id"], page["items"][0]["id"]);

    let status = all["items"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|item| {
            item["statuses"]
                .as_array()
                .and_then(|list| list.first())
                .cloned()
        })
        .expect("a seeded PR with a status");
    let matching = h
        .call(&session, "list_prs", json!({"statuses": [status]}))
        .await["structuredContent"]
        .clone();
    let matching = matching["items"].as_array().unwrap();
    assert!(!matching.is_empty());
    assert!(
        matching
            .iter()
            .all(|item| item["statuses"].as_array().unwrap().contains(&status))
    );

    let pr_id = all["items"][0]["id"].as_i64().unwrap();
    let pr = h.call(&session, "get_pr", json!({"pr_id": pr_id})).await;
    assert_eq!(pr["isError"], false, "{pr}");
    let pr = &pr["structuredContent"];
    assert_eq!(pr["id"], pr_id);
    assert!(pr["note"].is_string());
    assert!(pr.get("starred").is_some());
    assert!(pr.get("slack").is_some());
    assert!(pr["branch"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_arguments_and_unknown_ids_are_tool_errors() {
    let h = harness().await;
    let session = h.session().await;
    let bad = h
        .call(&session, "list_prs", json!({"statuses": ["shipped"]}))
        .await;
    assert_eq!(bad["isError"], true);
    assert_eq!(bad["structuredContent"]["kind"], "validation");
    let extra = h
        .call(&session, "list_projects", json!({"archived_too": true}))
        .await;
    assert_eq!(extra["structuredContent"]["kind"], "validation");
    let missing = h.call(&session, "get_pr", json!({"pr_id": 999_999})).await;
    assert_eq!(missing["structuredContent"]["kind"], "not_found");
    let unknown = h
        .rpc(
            &session,
            9,
            "tools/call",
            json!({"name": "delete_everything", "arguments": {}}),
        )
        .await;
    assert!(unknown["error"].is_object(), "{unknown}");
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_reads_off_hides_and_refuses_the_tools() {
    let h = harness().await;
    let session = h.session().await;
    h.call(&session, "list_projects", json!({})).await;
    h.control
        .update(McpSettings {
            enabled: true,
            reads: false,
            ..McpSettings::default()
        })
        .await
        .unwrap();
    let reply = h.rpc(&session, 3, "tools/list", json!({})).await;
    assert!(reply["result"]["tools"].as_array().unwrap().is_empty());
    let denied = h.call(&session, "list_projects", json!({})).await;
    assert_eq!(denied["structuredContent"]["kind"], "forbidden");

    let events = h.audit.0.lock().unwrap().clone();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].outcome, Outcome::Ok);
    assert_eq!(events[0].client.as_deref(), Some("acme-agent"));
    assert_eq!(events[1].outcome, Outcome::Denied);
    assert_eq!(events[1].capability, Capability::Reads);
}

fn tool_names(reply: &Value) -> Vec<&str> {
    reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disabled_tool_is_hidden_refused_and_audited() {
    let h = harness().await;
    let session = h.session().await;
    h.control
        .update(McpSettings {
            enabled: true,
            disabled_tools: vec!["list_projects".into()],
            ..McpSettings::default()
        })
        .await
        .unwrap();
    assert_eq!(
        h.control.settings().disabled_tools,
        vec!["list_projects".to_owned()]
    );

    let listed = h.rpc(&session, 3, "tools/list", json!({})).await;
    let names = tool_names(&listed);
    assert!(!names.contains(&"list_projects"), "{names:?}");
    assert!(names.contains(&"get_project"), "{names:?}");

    let denied = h.call(&session, "list_projects", json!({})).await;
    assert_eq!(denied["isError"], true);
    assert_eq!(denied["structuredContent"]["kind"], "forbidden");
    let message = denied["structuredContent"]["message"].as_str().unwrap();
    assert!(
        message.contains("list_projects") && message.contains("Permissions"),
        "{message}"
    );

    let rows = h.store().mcp_audit(None, 10).unwrap();
    assert_eq!(rows[0].tool, "list_projects");
    assert_eq!(rows[0].outcome, AuditOutcome::Denied);
    assert_eq!(rows[0].capability, "reads");
    assert!(rows[0].error.as_deref().unwrap().contains("Permissions"));
}

#[tokio::test(flavor = "multi_thread")]
async fn category_off_overrides_a_selected_tool_and_turning_it_on_restores_it() {
    let h = harness().await;
    let session = h.session().await;
    let selected = McpSettings {
        enabled: true,
        reads: true,
        disabled_tools: vec!["get_pr".into()],
        ..McpSettings::default()
    };
    h.control.update(selected.clone()).await.unwrap();

    h.control
        .update(McpSettings {
            reads: false,
            ..selected.clone()
        })
        .await
        .unwrap();
    let hidden = h.rpc(&session, 3, "tools/list", json!({})).await;
    assert!(tool_names(&hidden).is_empty(), "{hidden}");
    let denied = h.call(&session, "list_projects", json!({})).await;
    assert_eq!(denied["structuredContent"]["kind"], "forbidden");
    let message = denied["structuredContent"]["message"].as_str().unwrap();
    assert!(
        message.contains("turned off") && !message.contains("Permissions"),
        "{message}"
    );
    assert_eq!(
        h.control.settings().disabled_tools,
        vec!["get_pr".to_owned()],
        "the capability switch does not clear the tool selection"
    );

    h.control.update(selected).await.unwrap();
    let listed = h.rpc(&session, 4, "tools/list", json!({})).await;
    let names = tool_names(&listed);
    assert!(names.contains(&"list_projects"), "{names:?}");
    assert!(!names.contains(&"get_pr"), "{names:?}");
    let page = h.call(&session, "list_projects", json!({})).await;
    assert_eq!(page["isError"], false, "{page}");
    let still = h.call(&session, "get_pr", json!({"pr_id": 1})).await;
    assert_eq!(still["structuredContent"]["kind"], "forbidden");
    assert!(
        still["structuredContent"]["message"]
            .as_str()
            .unwrap()
            .contains("Permissions")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn one_slack_send_tool_can_be_off_while_the_category_is_on() {
    let h = harness().await;
    let session = h.session().await;
    h.control
        .update(McpSettings {
            enabled: true,
            slack_reads: true,
            slack_sends: true,
            disabled_tools: vec!["slack_send_message".into()],
            ..McpSettings::default()
        })
        .await
        .unwrap();
    let listed = h.rpc(&session, 3, "tools/list", json!({})).await;
    let names = tool_names(&listed);
    assert!(!names.contains(&"slack_send_message"), "{names:?}");
    assert!(names.contains(&"slack_schedule_message"), "{names:?}");
    let denied = h.call(&session, "slack_send_message", json!({})).await;
    assert_eq!(denied["structuredContent"]["kind"], "forbidden");
    let rows = h.store().mcp_audit(None, 5).unwrap();
    assert_eq!(rows[0].tool, "slack_send_message");
    assert_eq!(rows[0].outcome, AuditOutcome::Denied);
    assert_eq!(rows[0].capability, "slack_sends");
}

#[test]
fn the_settings_catalog_is_the_registry() {
    let tools = super::tools::catalog();
    let registry = super::tools::registry();
    assert_eq!(tools.len(), registry.len());
    for (info, spec) in tools.iter().zip(&registry) {
        assert_eq!(info.name, spec.name);
        assert_eq!(info.category, spec.capability);
        assert!(!info.description.is_empty());
        assert!(!info.description.contains('\n'));
        assert!(info.defaults_on, "{} defaults off", spec.name);
    }
    for name in [
        "request_reviews",
        "slack_add_reaction",
        "slack_get_proposal",
        "slack_remove_reaction",
        "slack_schedule_message",
        "slack_send_message",
        "slack_send_message_draft",
        "slack_update_canvas",
    ] {
        let spec = registry.iter().find(|spec| spec.name == name);
        assert!(
            spec.is_some_and(|spec| spec.capability == Capability::SlackSends),
            "{name} is not a Slack send tool"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_the_server_off_closes_the_port() {
    let h = harness().await;
    let view = h.control.update(McpSettings::default()).await.unwrap();
    assert_eq!(view.status.state, ServerState::Off);
    assert!(
        h.post(&initialize())
            .bearer_auth(&h.token)
            .send()
            .await
            .is_err()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_taken_port_is_reported_not_fatal() {
    let h = harness().await;
    let port: u16 = h
        .url
        .trim_start_matches("http://127.0.0.1:")
        .trim_end_matches("/mcp")
        .parse()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let other = Arc::new(AppState::for_tests(&dir.path().join("other.db"), true));
    let second = McpControl::new(other, None).unwrap();
    let view = second
        .update(McpSettings {
            enabled: true,
            port: Some(port),
            ..McpSettings::default()
        })
        .await
        .unwrap();
    assert_eq!(view.status.state, ServerState::Error);
    assert!(view.status.error.unwrap().contains("in use"));
}

fn ok(reply: &Value) -> &Value {
    assert_eq!(reply["isError"], false, "{reply}");
    &reply["structuredContent"]
}

fn kind(reply: &Value) -> &str {
    assert_eq!(reply["isError"], true, "{reply}");
    reply["structuredContent"]["kind"].as_str().unwrap()
}

const WRITE_TOOLS: [&str; 11] = [
    "create_project",
    "update_project",
    "archive_project",
    "unarchive_project",
    "add_prs_to_project",
    "remove_prs_from_project",
    "set_project_jira_links",
    "add_jira_link",
    "remove_jira_link",
    "set_pr_note",
    "set_pr_starred",
];

/// Two PR ids from the demo seed.
async fn two_prs(h: &Harness, session: &str) -> (i64, i64) {
    let page = h.call(session, "list_prs", json!({"limit": 2})).await;
    let items = ok(&page)["items"].as_array().unwrap().clone();
    (
        items[0]["id"].as_i64().unwrap(),
        items[1]["id"].as_i64().unwrap(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_are_hidden_refused_and_logged_while_off() {
    let h = harness().await;
    let session = h.session().await;
    let reply = h.rpc(&session, 2, "tools/list", json!({})).await;
    let names: Vec<&str> = reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert!(
        WRITE_TOOLS.iter().all(|tool| !names.contains(tool)),
        "{names:?}"
    );

    let (pr, _) = two_prs(&h, &session).await;
    let denied = h
        .call(
            &session,
            "set_pr_starred",
            json!({"pr_id": pr, "starred": true}),
        )
        .await;
    assert_eq!(kind(&denied), "forbidden");
    assert!(
        !h.store()
            .is_pr_starred(pr_nexus_core::domain::PrId(pr))
            .unwrap()
    );

    let rows = h.store().mcp_audit(None, 10).unwrap();
    assert_eq!(rows[0].tool, "set_pr_starred");
    assert_eq!(rows[0].outcome, AuditOutcome::Denied);
    assert_eq!(rows[0].capability, "local_writes");
    assert_eq!(rows[0].client_name, "acme-agent");
    assert_eq!(rows[0].target_ids, format!("pr:{pr}"));
    assert!(rows[0].error.as_deref().unwrap().contains("turned off"));
    assert_eq!(rows[1].tool, "list_prs", "reads are logged too");
    assert_eq!(rows[1].outcome, AuditOutcome::Allowed);
}

#[tokio::test(flavor = "multi_thread")]
async fn write_tools_are_listed_with_honest_hints_and_no_delete() {
    let h = harness().await;
    h.writes(true).await;
    let session = h.session().await;
    let reply = h.rpc(&session, 2, "tools/list", json!({})).await;
    let tools = reply["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    for tool in WRITE_TOOLS {
        assert!(names.contains(&tool), "{tool} missing");
    }
    assert!(
        names.iter().all(|name| !name.contains("delete")),
        "{names:?}"
    );
    let hint = |name: &str, key: &str| {
        tools.iter().find(|tool| tool["name"] == name).unwrap()["annotations"][key].clone()
    };
    for tool in WRITE_TOOLS {
        assert_eq!(hint(tool, "readOnlyHint"), false, "{tool}");
        assert_eq!(hint(tool, "openWorldHint"), false, "{tool}");
    }
    for tool in [
        "set_pr_note",
        "remove_prs_from_project",
        "set_project_jira_links",
        "remove_jira_link",
        "update_project",
    ] {
        assert_eq!(hint(tool, "destructiveHint"), true, "{tool}");
    }
    for tool in [
        "set_pr_starred",
        "archive_project",
        "add_prs_to_project",
        "create_project",
    ] {
        assert_eq!(hint(tool, "destructiveHint"), false, "{tool}");
    }
    assert_eq!(hint("set_pr_starred", "idempotentHint"), true);
    assert_eq!(hint("create_project", "idempotentHint"), false);
    let deleted = h
        .rpc(
            &session,
            3,
            "tools/call",
            json!({"name": "delete_project", "arguments": {"project_id": 1}}),
        )
        .await;
    assert!(deleted["error"].is_object(), "{deleted}");
}

#[tokio::test(flavor = "multi_thread")]
async fn every_write_tool_changes_the_store() {
    use pr_nexus_core::domain::{PrId, ProjectId};
    let h = harness().await;
    h.writes(true).await;
    let session = h.session().await;
    let (a, b) = two_prs(&h, &session).await;
    let revision = h.control.app_state().sync.lock().unwrap().revision;

    let created = h
        .call(
            &session,
            "create_project",
            json!({"name": "Acme rollout", "description": "Q3", "color": "#3b82f6"}),
        )
        .await;
    let project = ok(&created)["project"].clone();
    let id = project["id"].as_i64().unwrap();
    assert_eq!(project["description"], "Q3");
    assert_eq!(project["color"], "#3b82f6");
    assert!(
        h.control.app_state().sync.lock().unwrap().revision > revision,
        "writes bump the revision"
    );

    let updated = h
        .call(
            &session,
            "update_project",
            json!({"project_id": id, "name": "Acme launch", "description": ""}),
        )
        .await;
    assert_eq!(ok(&updated)["project"]["name"], "Acme launch");
    assert_eq!(ok(&updated)["project"]["description"], "");
    assert_eq!(
        kind(
            &h.call(&session, "update_project", json!({"project_id": id}))
                .await
        ),
        "validation"
    );

    let added = h
        .call(
            &session,
            "add_prs_to_project",
            json!({"project_id": id, "pr_ids": [a, b]}),
        )
        .await;
    assert_eq!(ok(&added)["changed"], 2);
    let again = h
        .call(
            &session,
            "add_prs_to_project",
            json!({"project_id": id, "pr_ids": [a, b]}),
        )
        .await;
    assert_eq!(ok(&again)["changed"], 0);
    let removed = h
        .call(
            &session,
            "remove_prs_from_project",
            json!({"project_id": id, "pr_ids": [b]}),
        )
        .await;
    assert_eq!(ok(&removed)["removed"], 1);
    let read = h
        .call(&session, "get_project", json!({"project_id": id}))
        .await;
    let ids: Vec<i64> = ok(&read)["prs"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pr| pr["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, [a]);
    let set = h
        .call(&session, "set_project_jira_links", json!({"project_id": id, "links": ["ACME-1", "https://acme.atlassian.net/browse/ACME-2"]}))
        .await;
    assert_eq!(ok(&set)["jira_links"].as_array().unwrap().len(), 2);
    let one = h
        .call(
            &session,
            "add_jira_link",
            json!({"project_id": id, "link": "acme-3"}),
        )
        .await;
    assert_eq!(ok(&one)["jira_link"]["key"], "ACME-3");
    let gone = h
        .call(
            &session,
            "remove_jira_link",
            json!({"project_id": id, "link": "ACME-2"}),
        )
        .await;
    assert_eq!(ok(&gone)["removed"]["key"], "ACME-2");
    assert_eq!(
        kind(
            &h.call(
                &session,
                "remove_jira_link",
                json!({"project_id": id, "link": "ACME-2"})
            )
            .await
        ),
        "not_found"
    );
    // §10.1.1: the audit row names the failure, never the argument value.
    let failed = h.store().mcp_audit(None, 1).unwrap();
    let error = failed[0].error.as_deref().unwrap();
    assert!(!error.contains("ACME-2"), "{error}");
    let keys: Vec<String> = h
        .store()
        .list_jira_links(ProjectId(id))
        .unwrap()
        .into_iter()
        .map(|link| link.key)
        .collect();
    assert_eq!(keys, ["ACME-1", "ACME-3"]);
    assert_eq!(
        kind(
            &h.call(
                &session,
                "add_jira_link",
                json!({"project_id": id, "link": "not a key"})
            )
            .await
        ),
        "validation"
    );

    let note = h
        .call(
            &session,
            "set_pr_note",
            json!({"pr_id": a, "note": "secret plan"}),
        )
        .await;
    assert_eq!(ok(&note)["note"], "secret plan");
    assert_eq!(
        h.store().pr_note(PrId(a)).unwrap().unwrap().note,
        "secret plan"
    );
    ok(&h
        .call(&session, "set_pr_note", json!({"pr_id": a, "note": ""}))
        .await);
    assert!(h.store().pr_note(PrId(a)).unwrap().is_none());

    let star = h
        .call(
            &session,
            "set_pr_starred",
            json!({"pr_id": a, "starred": true}),
        )
        .await;
    assert_eq!(ok(&star)["starred"], true);
    assert!(h.store().is_pr_starred(PrId(a)).unwrap());
    ok(&h
        .call(
            &session,
            "set_pr_starred",
            json!({"pr_id": a, "starred": false}),
        )
        .await);
    assert!(!h.store().is_pr_starred(PrId(a)).unwrap());

    let archived = h
        .call(&session, "archive_project", json!({"project_id": id}))
        .await;
    assert_eq!(ok(&archived)["project"]["archived"], true);
    let visible = h.call(&session, "list_projects", json!({})).await;
    assert!(
        ok(&visible)["projects"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["id"] != id)
    );
    let back = h
        .call(&session, "unarchive_project", json!({"project_id": id}))
        .await;
    assert_eq!(ok(&back)["project"]["archived"], false);
    assert!(
        h.store().get_project(ProjectId(id)).unwrap().is_some(),
        "archive never deletes"
    );

    assert_eq!(
        kind(
            &h.call(&session, "archive_project", json!({"project_id": 99999}))
                .await
        ),
        "not_found"
    );
    assert_eq!(
        kind(
            &h.call(
                &session,
                "set_pr_starred",
                json!({"pr_id": 99999, "starred": true})
            )
            .await
        ),
        "not_found"
    );
    assert_eq!(
        kind(
            &h.call(
                &session,
                "add_prs_to_project",
                json!({"project_id": id, "pr_ids": [a, 99999]})
            )
            .await
        ),
        "not_found"
    );
    assert_eq!(
        kind(
            &h.call(
                &session,
                "add_prs_to_project",
                json!({"project_id": id, "pr_ids": []})
            )
            .await
        ),
        "validation"
    );
    assert_eq!(
        kind(
            &h.call(
                &session,
                "set_pr_starred",
                json!({"pr_id": a, "starred": true, "extra": 1})
            )
            .await
        ),
        "validation"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_audit_keeps_ids_and_summaries_never_note_text() {
    let h = harness().await;
    h.writes(true).await;
    let session = h.session().await;
    let (a, b) = two_prs(&h, &session).await;
    h.call(
        &session,
        "set_pr_note",
        json!({"pr_id": a, "note": "TOP-SECRET acme merger"}),
    )
    .await;
    h.call(
        &session,
        "set_pr_starred",
        json!({"pr_id": a, "starred": true}),
    )
    .await;
    h.call(
        &session,
        "add_prs_to_project",
        json!({"project_id": 1, "pr_ids": [a, b]}),
    )
    .await;
    h.call(
        &session,
        "set_pr_starred",
        json!({"pr_id": 99999, "starred": true}),
    )
    .await;

    let rows = h.store().mcp_audit(None, 50).unwrap();
    let dump = format!("{rows:?}");
    assert!(!dump.contains("TOP-SECRET"), "{dump}");
    assert!(!dump.contains("merger"), "{dump}");
    let note = rows.iter().find(|row| row.tool == "set_pr_note").unwrap();
    assert_eq!(note.fields, "note,pr_id");
    assert!(note.summary.starts_with("set note on "), "{}", note.summary);
    let star = rows
        .iter()
        .find(|row| row.tool == "set_pr_starred" && row.outcome == AuditOutcome::Allowed)
        .unwrap();
    assert!(
        star.summary.starts_with("starred ") && star.summary.contains('#'),
        "{}",
        star.summary
    );
    let added = rows
        .iter()
        .find(|row| row.tool == "add_prs_to_project")
        .unwrap();
    assert_eq!(added.summary, "added 2 PRs to project 1");
    assert_eq!(added.target_ids, format!("project:1,pr:{a},pr:{b}"));
    let failed = &rows[0];
    assert_eq!(failed.outcome, AuditOutcome::Error);
    assert_eq!(
        failed.error.as_deref(),
        Some("No pull request with id 99999")
    );

    let filtered = h.store().mcp_audit(Some(AuditOutcome::Error), 50).unwrap();
    assert_eq!(filtered.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_audit_is_bounded_through_the_server() {
    use pr_nexus_core::store::{AUDIT_KEEP_ROWS, AuditEntry};
    let h = harness().await;
    let old = chrono::Utc::now() - chrono::Duration::days(91);
    // One commit for the fill; the call below appends through the real trimming path.
    h.store()
        .seed_mcp_audit(
            (0..AUDIT_KEEP_ROWS)
                .map(|index| AuditEntry {
                    id: 0,
                    at: if index == 0 { old } else { chrono::Utc::now() },
                    client_name: "acme-agent".into(),
                    tool: format!("filler{index}"),
                    capability: "reads".into(),
                    outcome: AuditOutcome::Allowed,
                    fields: String::new(),
                    target_ids: String::new(),
                    summary: String::new(),
                    error: None,
                    duration_ms: 0,
                    link: None,
                })
                .collect(),
        )
        .unwrap();
    // Opened after the fill, so a slow runner cannot idle the session out.
    let session = h.session().await;
    h.call(&session, "list_projects", json!({})).await;
    let rows = h.store().mcp_audit(None, 10_000).unwrap();
    assert_eq!(rows.len() as i64, AUDIT_KEEP_ROWS);
    assert_eq!(rows[0].tool, "list_projects");
    assert!(
        rows.iter().all(|row| row.tool != "filler0"),
        "older than 90 days"
    );
    assert_eq!(rows.last().unwrap().tool, "filler1");
    h.call(&session, "list_prs", json!({})).await;
    let rows = h.store().mcp_audit(None, 10_000).unwrap();
    assert_eq!(rows.len() as i64, AUDIT_KEEP_ROWS);
    assert_eq!(
        rows.last().unwrap().tool,
        "filler2",
        "the oldest row makes room"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn slack_reads_are_off_by_default_then_audited_without_text() {
    use pr_nexus_core::domain::{Account, AccountId, AccountKind, AuthMode};
    let h = harness().await;
    h.store()
        .insert_account(Account {
            id: AccountId(0),
            kind: AccountKind::Slack,
            display_name: "Acme".into(),
            host: "acme.slack.com".into(),
            external_id: "T0ACME0001:U0ALICE01".into(),
            slack_workspace: Some("acme".into()),
            login: "alice".into(),
            auth_mode: AuthMode::SlackMcpOauth,
            keychain_key: Some("slack-acme".into()),
            created_at: chrono::Utc::now(),
        })
        .unwrap();
    let session = h.session().await;
    let reply = h.rpc(&session, 2, "tools/list", json!({})).await;
    let names: Vec<&str> = reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(
        !names.iter().any(|name| name.starts_with("slack_")),
        "{names:?}"
    );
    let denied = h
        .call(
            &session,
            "slack_search_public",
            json!({"query": "secret plans"}),
        )
        .await;
    assert_eq!(kind(&denied), "forbidden");

    h.control
        .update(McpSettings {
            enabled: true,
            slack_reads: true,
            slack_workspaces: vec!["T0ACME0001".into()],
            ..McpSettings::default()
        })
        .await
        .unwrap();
    let reply = h.rpc(&session, 3, "tools/list", json!({})).await;
    let tools = reply["result"]["tools"].as_array().unwrap();
    let search = tools
        .iter()
        .find(|tool| tool["name"] == "slack_search_public")
        .expect("slack tools listed once on");
    assert_eq!(search["annotations"]["readOnlyHint"], true);
    let found = h
        .call(
            &session,
            "slack_read_channel",
            json!({"channel_id": "C0ACME0001"}),
        )
        .await;
    assert_eq!(ok(&found)["untrusted_content"], true);
    let searched = h
        .call(
            &session,
            "slack_search_public",
            json!({"query": "secret plans"}),
        )
        .await;
    ok(&searched);
    let picture = h
        .call(
            &session,
            "slack_read_file",
            json!({"file_id": "F0ACME0003"}),
        )
        .await;
    let listed = &ok(&picture)["results"][0]["images"];
    assert_eq!(listed[0]["index"], 0, "{picture}");
    assert!(ok(&picture).get("_images").is_none(), "{picture}");
    let blocks = picture["content"].as_array().unwrap();
    assert_eq!(blocks[0]["type"], "text");
    assert_eq!(blocks[1]["type"], "image");
    assert_eq!(blocks[1]["mimeType"], "image/png");
    let png = crate::mcp::slack::fixtures::SCREENSHOT_PNG;
    assert_eq!(blocks[1]["data"], png);
    assert!(!blocks[0]["text"].as_str().unwrap().contains(png));

    let events = h.audit.0.lock().unwrap().clone();
    assert!(
        !format!("{events:?}").contains(png),
        "no image data in the audit"
    );
    let slack: Vec<_> = events
        .iter()
        .filter(|e| e.tool.starts_with("slack_"))
        .collect();
    assert_eq!(slack.len(), 4);
    assert_eq!(slack[0].outcome, Outcome::Denied);
    assert_eq!(slack[0].capability, Capability::SlackReads);
    assert_eq!(slack[1].target_ids(), "slack:C0ACME0001");
    for event in &slack {
        assert!(!event.summary.contains("secret"), "{}", event.summary);
    }
    let rows = h.store().mcp_audit(None, 50).unwrap();
    let text = format!("{rows:?}");
    assert!(text.contains("slack:C0ACME0001"), "{text}");
    assert!(!text.contains("secret plans"), "{text}");
    assert!(!text.contains(png), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn tools_take_a_profile_and_default_to_the_active_one() {
    let h = harness().await;
    let (labs, _) = h.state.profiles.create("Acme Labs", &[]).unwrap();
    let session = h.session().await;

    let listed = h.call(&session, "list_profiles", json!({})).await;
    let profiles = &listed["structuredContent"]["profiles"];
    assert_eq!(profiles.as_array().unwrap().len(), 2, "{listed}");
    assert_eq!(listed["structuredContent"]["active"], "default");

    let active = h.call(&session, "list_projects", json!({})).await;
    let by_name = h
        .call(&session, "list_projects", json!({"profile": "Acme Labs"}))
        .await;
    let by_id = h
        .call(&session, "list_projects", json!({"profile": labs.id}))
        .await;
    assert_ne!(
        active["structuredContent"], by_name["structuredContent"],
        "{by_name}"
    );
    assert_eq!(by_name["structuredContent"], by_id["structuredContent"]);

    let unknown = h
        .call(&session, "list_projects", json!({"profile": "nope"}))
        .await;
    assert_eq!(unknown["isError"], true, "{unknown}");

    let reply = h.rpc(&session, 3, "tools/list", json!({})).await;
    for tool in reply["result"]["tools"].as_array().unwrap() {
        if tool["name"] != "list_profiles" {
            assert!(
                tool["inputSchema"]["properties"]["profile"].is_object(),
                "{tool}"
            );
        }
    }
    let audited = h.audit.0.lock().unwrap();
    assert!(
        audited
            .iter()
            .any(|e| e.profile.as_deref() == Some(labs.id.as_str()))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_settings_show_and_keep_the_new_profiles_send_policy_after_a_switch() {
    let dir = tempfile::tempdir().unwrap();
    let state = Arc::new(AppState::for_tests(&dir.path().join("test.db"), true));
    let control = McpControl::new(state.clone(), None).unwrap();
    control
        .update(McpSettings {
            slack_send_mode: SlackSendMode::Automatic,
            ..McpSettings::default()
        })
        .await
        .unwrap();
    // Creating a profile switches to it; it keeps the default policy.
    crate::profiles::commands::create(&state, "Second", &[]).unwrap();
    let stored = config::load(&state.store).unwrap();
    assert_ne!(stored.slack_send_mode, SlackSendMode::Automatic);

    // What Settings → Agents shows now.
    let shown = control.current_view().await.unwrap().settings;
    assert_eq!(shown.slack_send_mode, stored.slack_send_mode);
    // The UI saves `{ ...view.settings, ...patch }`, e.g. turning Reads off.
    control
        .update(McpSettings {
            reads: false,
            ..shown
        })
        .await
        .unwrap();
    assert_eq!(
        config::load(&state.store).unwrap().slack_send_mode,
        stored.slack_send_mode,
        "an unrelated save must not change the new profile's send policy"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn tools_list_schemas_are_compact_valid_and_bounded() {
    let h = harness().await;
    h.control
        .update(McpSettings {
            enabled: true,
            reads: true,
            local_writes: true,
            slack_sends: true,
            slack_reads: true,
            slack_private_search: true,
            ..McpSettings::default()
        })
        .await
        .unwrap();
    let session = h.session().await;
    let list = h.rpc(&session, 2, "tools/list", json!({})).await;
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 44);
    fn check(schema: &Value, refs: &mut Vec<String>) {
        match schema {
            Value::Object(map) => {
                assert!(!map.contains_key("$schema"), "{schema}");
                assert!(!map.contains_key("format"), "{schema}");
                assert_ne!(map.get("default"), Some(&Value::Null), "{schema}");
                if let Some(Value::String(reference)) = map.get("$ref") {
                    refs.push(reference.clone());
                }
                // Every property a schema requires is declared.
                if let Some(required) = map.get("required").and_then(Value::as_array) {
                    let properties = map.get("properties").and_then(Value::as_object);
                    for name in required {
                        assert!(
                            properties.is_some_and(|p| p.contains_key(name.as_str().unwrap())),
                            "{name} required but not declared in {schema}"
                        );
                    }
                }
                if let Some(kind) = map.get("type") {
                    let kinds: Vec<&str> = match kind {
                        Value::String(k) => vec![k.as_str()],
                        Value::Array(ks) => ks.iter().map(|k| k.as_str().unwrap()).collect(),
                        _ => panic!("bad type {kind}"),
                    };
                    for k in kinds {
                        assert!(
                            [
                                "object", "array", "string", "number", "integer", "boolean", "null"
                            ]
                            .contains(&k),
                            "{k}"
                        );
                    }
                }
                map.values().for_each(|v| check(v, refs));
            }
            Value::Array(items) => items.iter().for_each(|v| check(v, refs)),
            _ => {}
        }
    }
    for tool in tools {
        let schema = &tool["inputSchema"];
        assert_eq!(schema["type"], "object", "{tool}");
        assert!(schema["title"].is_null(), "root title left in {tool}");
        assert!(schema["properties"]["profile"].is_object(), "{tool}");
        let mut refs = Vec::new();
        check(schema, &mut refs);
        for reference in refs {
            let name = reference.strip_prefix("#/$defs/").expect("local ref");
            assert!(
                schema["$defs"][name].is_object(),
                "{reference} unresolved in {tool}"
            );
        }
        assert!(tool["description"].as_str().is_some_and(|d| !d.is_empty()));
    }
    let bytes = serde_json::to_string(&list["result"]["tools"])
        .unwrap()
        .len();
    assert!(
        bytes <= 48_500,
        "tools/list grew to {bytes} bytes; keep it compact (was 47,956 with slack_update_canvas)"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn edits_and_scheduled_cancellations_are_marked_destructive() {
    let h = harness().await;
    h.control
        .update(McpSettings {
            enabled: true,
            reads: true,
            local_writes: true,
            slack_sends: true,
            slack_reads: true,
            slack_private_search: true,
            ..McpSettings::default()
        })
        .await
        .unwrap();
    let session = h.session().await;
    let list = h.rpc(&session, 2, "tools/list", json!({})).await;
    let mut destructive: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|tool| tool["annotations"]["destructiveHint"] == true)
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    destructive.sort_unstable();
    assert_eq!(
        destructive,
        [
            "remove_jira_link",
            "remove_prs_from_project",
            "set_pr_note",
            "set_project_jira_links",
            "slack_delete_scheduled_message",
            "slack_update_canvas",
            "slack_update_message",
            "update_project",
        ]
    );
}
