//! `reactions.remove` (§7.11) against a mocked Web API: the request Slack
//! gets, the reply, and the errors. No real Slack.

use pr_nexus_core::error::ProviderError;
use pr_nexus_providers::slack_mcp::reactions::remove_reaction;
use pr_nexus_providers::vault::Vault;
use serde_json::{Value, json};
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "slack:T0ACME:U0ADA";
const TS: &str = "1700000000.000100";

/// Remove `emoji` while Slack answers `reply`; Slack must get exactly one
/// request, with the stored user token and the bare emoji name.
fn remove(emoji: &str, reply: Value) -> Result<bool, ProviderError> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let server = runtime.block_on(MockServer::start());
    runtime.block_on(
        Mock::given(method("POST"))
            .and(path("/reactions.remove"))
            .and(header("authorization", "Bearer xoxp-acme-test"))
            .and(body_json(json!({
                "channel": "C0TEAMREV1",
                "timestamp": TS,
                "name": "eyes",
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(reply))
            .expect(1)
            .mount(&server),
    );
    let vault = Vault::memory("test");
    let stored = json!({ "token_response": { "access_token": "xoxp-acme-test" } });
    vault.set(KEY, &stored.to_string()).unwrap();
    let removed = remove_reaction(&server.uri(), &vault, KEY, "C0TEAMREV1", TS, emoji);
    runtime.block_on(server.verify());
    removed
}

#[test]
fn removes_with_the_stored_user_token_and_the_bare_name() {
    for emoji in ["eyes", ":eyes:"] {
        assert!(remove(emoji, json!({ "ok": true })).unwrap(), "{emoji}");
    }
}

#[test]
fn a_reaction_that_is_not_there_is_not_an_error() {
    assert!(!remove("eyes", json!({ "ok": false, "error": "no_reaction" })).unwrap());
}

#[test]
fn missing_scope_names_reactions_write_and_never_shows_the_token() {
    let err = remove("eyes", json!({ "ok": false, "error": "missing_scope" })).unwrap_err();
    let shown = err.to_string();
    assert!(matches!(err, ProviderError::Forbidden(_)), "{shown}");
    assert!(shown.contains("`reactions:write`"), "{shown}");
    assert!(!shown.contains("xoxp"), "{shown}");
}

#[test]
fn other_slack_errors_keep_their_code_and_have_words() {
    for (code, words) in [
        ("message_not_found", "deleted"),
        ("invalid_name", "emoji name"),
        ("channel_not_found", "channel"),
        ("something_new", "something_new"),
    ] {
        match remove("eyes", json!({ "ok": false, "error": code })).unwrap_err() {
            ProviderError::Api { code: got, message } => {
                assert_eq!(got, code);
                assert!(message.contains(words), "{code}: {message}");
            }
            other => panic!("{code}: {other:?}"),
        }
    }
    assert!(matches!(
        remove("eyes", json!({ "ok": false, "error": "token_revoked" })),
        Err(ProviderError::Unauthorized(_))
    ));
    assert!(matches!(
        remove("eyes", json!({ "ok": false, "error": "ratelimited" })),
        Err(ProviderError::RateLimited { .. })
    ));
}
