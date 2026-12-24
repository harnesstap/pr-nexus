//! `canvases.edit` against a mocked Web API: the request Slack gets, the
//! reply, and the errors. No real Slack.

use pr_nexus_core::error::ProviderError;
use pr_nexus_providers::slack_mcp::canvases_edit::{Change, edit_canvas};
use pr_nexus_providers::vault::Vault;
use serde_json::{Value, json};
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "slack:T0ACME:U0ADA";

fn edit(
    canvas_id: &str,
    change: &Change<'_>,
    expected: Value,
    reply: Value,
) -> Result<Value, ProviderError> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let server = runtime.block_on(MockServer::start());
    runtime.block_on(
        Mock::given(method("POST"))
            .and(path("/canvases.edit"))
            .and(header("authorization", "Bearer xoxp-acme-test"))
            .and(body_json(expected))
            .respond_with(ResponseTemplate::new(200).set_body_json(reply))
            .expect(1)
            .mount(&server),
    );
    let vault = Vault::memory("test");
    let stored = json!({ "token_response": { "access_token": "xoxp-acme-test" } });
    vault.set(KEY, &stored.to_string()).unwrap();
    let edited = edit_canvas(&server.uri(), &vault, KEY, canvas_id, change);
    runtime.block_on(server.verify());
    edited
}

fn insert_after() -> Change<'static> {
    Change {
        operation: "insert_after",
        section_id: Some("temp:C:abc123"),
        content: Some("## Next week"),
        title: None,
    }
}

#[test]
fn sends_one_change_with_the_stored_user_token() {
    let reply = edit(
        "F0ACME0002",
        &insert_after(),
        json!({
            "canvas_id": "F0ACME0002",
            "changes": [{
                "operation": "insert_after",
                "section_id": "temp:C:abc123",
                "document_content": { "type": "markdown", "markdown": "## Next week" },
            }],
        }),
        json!({ "ok": true }),
    )
    .unwrap();
    assert_eq!(reply["ok"], true);
}

#[test]
fn a_rename_sends_title_content() {
    let rename = Change {
        operation: "rename",
        section_id: None,
        content: None,
        title: Some("Review rota 2027"),
    };
    edit(
        "F0ACME0002",
        &rename,
        json!({
            "canvas_id": "F0ACME0002",
            "changes": [{
                "operation": "rename",
                "title_content": { "type": "markdown", "markdown": "Review rota 2027" },
            }],
        }),
        json!({ "ok": true }),
    )
    .unwrap();
}

#[test]
fn slack_errors_keep_their_code_and_have_words() {
    for (code, words) in [
        ("canvas_not_found", "may have been deleted"),
        ("canvas_editing_failed", "could not apply"),
        ("cant_edit_canvas", "permission"),
        ("something_new", "something_new"),
    ] {
        match edit(
            "F0ACME0002",
            &insert_after(),
            json!({
                "canvas_id": "F0ACME0002",
                "changes": [{
                    "operation": "insert_after",
                    "section_id": "temp:C:abc123",
                    "document_content": { "type": "markdown", "markdown": "## Next week" },
                }],
            }),
            json!({ "ok": false, "error": code }),
        )
        .unwrap_err()
        {
            ProviderError::Api { code: got, message } => {
                assert_eq!(got, code);
                assert!(message.contains(words), "{code}: {message}");
            }
            other => panic!("{code}: {other:?}"),
        }
    }
}

#[test]
fn missing_scope_names_canvases_write_and_never_shows_the_token() {
    let err = edit(
        "F0ACME0002",
        &insert_after(),
        json!({
            "canvas_id": "F0ACME0002",
            "changes": [{
                "operation": "insert_after",
                "section_id": "temp:C:abc123",
                "document_content": { "type": "markdown", "markdown": "## Next week" },
            }],
        }),
        json!({ "ok": false, "error": "missing_scope" }),
    )
    .unwrap_err();
    let shown = err.to_string();
    assert!(matches!(err, ProviderError::Forbidden(_)), "{shown}");
    assert!(shown.contains("`canvases:write`"), "{shown}");
    assert!(!shown.contains("xoxp"), "{shown}");
}
