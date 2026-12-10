//! `chat.scheduleMessage`, `chat.scheduledMessages.list` and
//! `chat.deleteScheduledMessage` (§7.11) against a mocked Web API: the
//! requests Slack gets, the replies, and the errors. No real Slack.

use chrono::Utc;
use pr_nexus_core::error::ProviderError;
use pr_nexus_providers::slack_mcp::chat_schedule::{
    ListFilter, delete_scheduled, list_scheduled, schedule_message,
};
use pr_nexus_providers::vault::Vault;
use serde_json::json;
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "slack:T0ACME:U0ADA";

fn grant(vault: &Vault) {
    let stored = json!({
        "client_id": "1111111111.2222222222",
        "token_response": {
            "access_token": "xoxp-acme-test",
            "token_type": "user",
            "scope": "chat:write",
        },
        "granted_scopes": ["chat:write"],
    });
    vault.set(KEY, &stored.to_string()).unwrap();
}

/// A mocked Web API on its own runtime, so the blocking client can call it.
fn server() -> (tokio::runtime::Runtime, MockServer) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let server = runtime.block_on(MockServer::start());
    (runtime, server)
}

fn mount(
    runtime: &tokio::runtime::Runtime,
    server: &MockServer,
    endpoint: &str,
    response: ResponseTemplate,
) {
    runtime.block_on(
        Mock::given(method("POST"))
            .and(path(format!("/{endpoint}")))
            .respond_with(response)
            .mount(server),
    );
}

fn in_a_day() -> i64 {
    Utc::now().timestamp() + 86_400
}

#[test]
fn schedules_with_the_stored_user_token_and_markdown_text() {
    let (runtime, server) = server();
    let at = in_a_day();
    runtime.block_on(
        Mock::given(method("POST"))
            .and(path("/chat.scheduleMessage"))
            .and(header("authorization", "Bearer xoxp-acme-test"))
            .and(body_json(json!({
                "channel": "C0TEAMREV1",
                "post_at": at,
                "markdown_text": "Standup notes are **in**",
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": true,
                "channel": "C0TEAMREV1",
                "scheduled_message_id": "Q0ACME0001",
                "post_at": at.to_string(),
                "message": { "text": "Standup notes are *in*" },
            })))
            .expect(1)
            .mount(&server),
    );
    let vault = Vault::memory("test");
    grant(&vault);
    let scheduled = schedule_message(
        &server.uri(),
        &vault,
        KEY,
        "C0TEAMREV1",
        at,
        "Standup notes are **in**",
        None,
        false,
    )
    .unwrap();
    assert_eq!(scheduled.scheduled_message_id, "Q0ACME0001");
    assert_eq!(scheduled.channel, "C0TEAMREV1");
    assert_eq!(scheduled.post_at, at);
    assert_eq!(scheduled.text, "Standup notes are *in*");
    runtime.block_on(server.verify());
}

#[test]
fn a_thread_reply_can_be_broadcast_but_a_broadcast_needs_a_thread() {
    let (runtime, server) = server();
    let at = in_a_day();
    runtime.block_on(
        Mock::given(method("POST"))
            .and(path("/chat.scheduleMessage"))
            .and(body_json(json!({
                "channel": "C0TEAMREV1",
                "post_at": at,
                "markdown_text": "Later",
                "thread_ts": "1700000000.000100",
                "reply_broadcast": true,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": true,
                "channel": "C0TEAMREV1",
                "scheduled_message_id": "Q0ACME0002",
                "post_at": at,
            })))
            .expect(1)
            .mount(&server),
    );
    let vault = Vault::memory("test");
    grant(&vault);
    let scheduled = schedule_message(
        &server.uri(),
        &vault,
        KEY,
        "C0TEAMREV1",
        at,
        "Later",
        Some("1700000000.000100"),
        true,
    )
    .unwrap();
    assert_eq!(scheduled.scheduled_message_id, "Q0ACME0002");
    // Slack's reply left the message out: the text sent is kept.
    assert_eq!(scheduled.text, "Later");
    runtime.block_on(server.verify());
}

#[test]
fn lists_with_a_channel_a_limit_and_a_cursor() {
    let (runtime, server) = server();
    let at = in_a_day();
    runtime.block_on(
        Mock::given(method("POST"))
            .and(path("/chat.scheduledMessages.list"))
            .and(header("authorization", "Bearer xoxp-acme-test"))
            .and(body_json(json!({
                "channel": "C0TEAMREV1",
                "limit": 2,
                "cursor": "dXNlcjpVMDYx",
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": true,
                "scheduled_messages": [
                    { "id": "Q0ACME0001", "channel_id": "C0TEAMREV1", "post_at": at, "date_created": at - 600, "text": "First" },
                    { "id": 1298393284, "channel_id": "C0TEAMREV1", "post_at": at.to_string(), "text": "Second" },
                    { "channel_id": "C0TEAMREV1", "post_at": at, "text": "No id: skipped" },
                ],
                "response_metadata": { "next_cursor": "dXNlcjpVMDYy" },
            })))
            .expect(1)
            .mount(&server),
    );
    let vault = Vault::memory("test");
    grant(&vault);
    let page = list_scheduled(
        &server.uri(),
        &vault,
        KEY,
        &ListFilter {
            channel: Some("C0TEAMREV1"),
            limit: Some(2),
            cursor: Some("dXNlcjpVMDYx"),
        },
    )
    .unwrap();
    assert_eq!(page.messages.len(), 2);
    assert_eq!(page.messages[0].scheduled_message_id, "Q0ACME0001");
    assert_eq!(page.messages[0].date_created, Some(at - 600));
    assert_eq!(page.messages[1].scheduled_message_id, "1298393284");
    assert_eq!(page.messages[1].post_at, at);
    assert_eq!(page.next_cursor.as_deref(), Some("dXNlcjpVMDYy"));
    runtime.block_on(server.verify());
}

#[test]
fn an_empty_list_has_no_next_page() {
    let (runtime, server) = server();
    runtime.block_on(
        Mock::given(method("POST"))
            .and(path("/chat.scheduledMessages.list"))
            .and(body_json(json!({})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": true,
                "scheduled_messages": [],
                "response_metadata": { "next_cursor": "" },
            })))
            .expect(1)
            .mount(&server),
    );
    let vault = Vault::memory("test");
    grant(&vault);
    let page = list_scheduled(&server.uri(), &vault, KEY, &ListFilter::default()).unwrap();
    assert!(page.messages.is_empty());
    assert_eq!(page.next_cursor, None);
    runtime.block_on(server.verify());
}

#[test]
fn deletes_by_channel_and_scheduled_message_id() {
    let (runtime, server) = server();
    runtime.block_on(
        Mock::given(method("POST"))
            .and(path("/chat.deleteScheduledMessage"))
            .and(header("authorization", "Bearer xoxp-acme-test"))
            .and(body_json(json!({
                "channel": "C0TEAMREV1",
                "scheduled_message_id": "Q0ACME0001",
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "ok": true })))
            .expect(1)
            .mount(&server),
    );
    let vault = Vault::memory("test");
    grant(&vault);
    delete_scheduled(&server.uri(), &vault, KEY, "C0TEAMREV1", "Q0ACME0001").unwrap();
    runtime.block_on(server.verify());
}

#[test]
fn slacks_errors_come_back_with_words() {
    let vault = Vault::memory("test");
    grant(&vault);
    let at = in_a_day();
    for (endpoint, code, check) in [
        ("chat.scheduleMessage", "time_in_past", "ask again"),
        (
            "chat.scheduleMessage",
            "restricted_too_many",
            "30 scheduled",
        ),
        (
            "chat.scheduleMessage",
            "channel_not_found",
            "find this channel",
        ),
        (
            "chat.deleteScheduledMessage",
            "invalid_scheduled_message_id",
            "60 seconds",
        ),
        ("chat.scheduledMessages.list", "invalid_cursor", "cursor"),
    ] {
        let (runtime, server) = server();
        mount(
            &runtime,
            &server,
            endpoint,
            ResponseTemplate::new(200).set_body_json(json!({ "ok": false, "error": code })),
        );
        let err = match endpoint {
            "chat.scheduleMessage" => schedule_message(
                &server.uri(),
                &vault,
                KEY,
                "C0TEAMREV1",
                at,
                "x",
                None,
                false,
            )
            .map(|_| ()),
            "chat.deleteScheduledMessage" => {
                delete_scheduled(&server.uri(), &vault, KEY, "C0TEAMREV1", "Q0ACME0001")
            }
            _ => list_scheduled(&server.uri(), &vault, KEY, &ListFilter::default()).map(|_| ()),
        }
        .unwrap_err();
        match err {
            ProviderError::Api { code: got, message } => {
                assert_eq!(got, code);
                assert!(message.contains(check), "{code}: {message}");
            }
            other => panic!("{code}: {other:?}"),
        }
    }
}

#[test]
fn missing_scope_names_chat_write_and_never_shows_the_token() {
    let (runtime, server) = server();
    mount(
        &runtime,
        &server,
        "chat.scheduleMessage",
        ResponseTemplate::new(200).set_body_json(
            json!({ "ok": false, "error": "missing_scope", "needed": "chat:write" }),
        ),
    );
    let vault = Vault::memory("test");
    grant(&vault);
    let err = schedule_message(
        &server.uri(),
        &vault,
        KEY,
        "C0TEAMREV1",
        in_a_day(),
        "x",
        None,
        false,
    )
    .unwrap_err();
    let shown = err.to_string();
    assert!(matches!(err, ProviderError::Forbidden(_)), "{shown}");
    assert!(shown.contains("chat:write"), "{shown}");
    assert!(!shown.contains("xoxp"), "{shown}");
}

#[test]
fn http_429_waits_for_retry_after() {
    let vault = Vault::memory("test");
    grant(&vault);
    let (runtime, server) = server();
    mount(
        &runtime,
        &server,
        "chat.scheduledMessages.list",
        ResponseTemplate::new(429).insert_header("Retry-After", "7"),
    );
    let before = Utc::now();
    match list_scheduled(&server.uri(), &vault, KEY, &ListFilter::default()).unwrap_err() {
        ProviderError::RateLimited { reset_at, .. } => {
            let wait = (reset_at - before).num_seconds();
            assert!((6..=8).contains(&wait), "{wait}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn bad_input_never_reaches_slack_and_a_missing_grant_asks_to_sign_in() {
    let vault = Vault::memory("test");
    // Port 9 discards: any request would fail as network, not Api.
    let base = "http://127.0.0.1:9";
    let past = Utc::now().timestamp() - 10;
    let err =
        schedule_message(base, &vault, KEY, "C0TEAMREV1", past, "x", None, false).unwrap_err();
    assert!(matches!(err, ProviderError::Api { code, .. } if code == "time_in_past"));
    let err = delete_scheduled(base, &vault, KEY, "C0TEAMREV1", "not-an-id").unwrap_err();
    assert!(matches!(err, ProviderError::Api { .. }), "{err:?}");
    let err = list_scheduled(base, &vault, KEY, &ListFilter::default()).unwrap_err();
    assert!(matches!(err, ProviderError::Unauthorized(_)), "{err:?}");
}
