//! `chat.update` (§7.11) against a mocked Web API: the request Slack gets,
//! the reply, and the errors. No real Slack.

use pr_nexus_core::error::ProviderError;
use pr_nexus_providers::slack_mcp::chat_update::update_message;
use pr_nexus_providers::vault::Vault;
use serde_json::json;
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "slack:T0ACME:U0ADA";
const TS: &str = "1700000000.000100";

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

fn mount(runtime: &tokio::runtime::Runtime, server: &MockServer, response: ResponseTemplate) {
    runtime.block_on(
        Mock::given(method("POST"))
            .and(path("/chat.update"))
            .respond_with(response)
            .mount(server),
    );
}

#[test]
fn edits_with_the_stored_user_token_and_markdown_text() {
    let (runtime, server) = server();
    runtime.block_on(
        Mock::given(method("POST"))
            .and(path("/chat.update"))
            .and(header("authorization", "Bearer xoxp-acme-test"))
            .and(body_json(json!({
                "channel": "C0TEAMREV1",
                "ts": TS,
                "markdown_text": "Hello team\nCould someone please review `fix: parser`?",
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": true,
                "channel": "C0TEAMREV1",
                "ts": TS,
                "text": "Hello team\nCould someone please review `fix: parser`?",
            })))
            .expect(1)
            .mount(&server),
    );
    let vault = Vault::memory("test");
    grant(&vault);
    let updated = update_message(
        &server.uri(),
        &vault,
        KEY,
        "C0TEAMREV1",
        TS,
        "Hello team\nCould someone please review `fix: parser`?",
    )
    .unwrap();
    assert_eq!(updated.channel, "C0TEAMREV1");
    assert_eq!(updated.ts, TS);
    assert!(updated.text.starts_with("Hello team"));
    runtime.block_on(server.verify());
}

#[test]
fn slack_errors_come_back_with_words() {
    let vault = Vault::memory("test");
    grant(&vault);
    for (code, check) in [
        ("cant_update_message", "posted yourself"),
        ("message_not_found", "deleted"),
        ("edit_window_closed", "edit time limit"),
    ] {
        let (runtime, server) = server();
        mount(
            &runtime,
            &server,
            ResponseTemplate::new(200).set_body_json(json!({ "ok": false, "error": code })),
        );
        let err = update_message(&server.uri(), &vault, KEY, "C0TEAMREV1", TS, "new").unwrap_err();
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
        ResponseTemplate::new(200).set_body_json(
            json!({ "ok": false, "error": "missing_scope", "needed": "chat:write" }),
        ),
    );
    let vault = Vault::memory("test");
    grant(&vault);
    let err = update_message(&server.uri(), &vault, KEY, "C0TEAMREV1", TS, "new").unwrap_err();
    let shown = err.to_string();
    assert!(matches!(err, ProviderError::Forbidden(_)), "{shown}");
    assert!(shown.contains("chat:write"), "{shown}");
    assert!(!shown.contains("xoxp"), "{shown}");
}

#[test]
fn http_429_and_ratelimited_wait_for_retry_after() {
    let vault = Vault::memory("test");
    grant(&vault);
    for response in [
        ResponseTemplate::new(429).insert_header("Retry-After", "7"),
        ResponseTemplate::new(200)
            .insert_header("Retry-After", "7")
            .set_body_json(json!({ "ok": false, "error": "ratelimited" })),
    ] {
        let (runtime, server) = server();
        mount(&runtime, &server, response);
        let before = chrono::Utc::now();
        match update_message(&server.uri(), &vault, KEY, "C0TEAMREV1", TS, "new").unwrap_err() {
            ProviderError::RateLimited { reset_at, .. } => {
                let wait = (reset_at - before).num_seconds();
                assert!((6..=8).contains(&wait), "{wait}");
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_revoked_token_asks_to_sign_in_again() {
    let (runtime, server) = server();
    mount(
        &runtime,
        &server,
        ResponseTemplate::new(200).set_body_json(json!({ "ok": false, "error": "token_revoked" })),
    );
    let vault = Vault::memory("test");
    grant(&vault);
    let err = update_message(&server.uri(), &vault, KEY, "C0TEAMREV1", TS, "new").unwrap_err();
    assert!(matches!(err, ProviderError::Unauthorized(_)), "{err:?}");
}
