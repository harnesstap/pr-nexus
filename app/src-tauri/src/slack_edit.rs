//! Editing a posted Slack review request (§7.10, §7.11).
//!
//! The PR detail's "Edit Slack request" lists the request messages PR Nexus
//! posted for a pull request, with their stored text, and replaces one with
//! `chat.update`. That is a direct Web API call with the workspace's
//! signed-in user token, because Slack's MCP server has no edit tool. The
//! agent tool `slack_update_message` (§10.1.3) uses the same call through
//! [`update_message`].

use chrono::SecondsFormat;
use pr_nexus_core::domain::{
    Account, AccountKind, ReviewMessage, ReviewMessageKind, ReviewMessageOrigin,
};
use pr_nexus_core::error::{CoreError, ProviderError};
use pr_nexus_providers::slack_mcp::{self, chat_update};
use pr_nexus_providers::vault::Vault;
use serde::Serialize;
use tauri::State;

use crate::blocking;
use crate::error::AppError;
use crate::slack::{ensure_enabled, load_pr, mark_rejected, slack_error, token_usable};
use crate::state::AppState;

type Shared<'a> = State<'a, std::sync::Arc<AppState>>;

/// One request message PR Nexus posted for a pull request.
#[derive(Debug, Clone, Serialize)]
pub struct RequestMessage {
    pub id: i64,
    /// Team name of the workspace, else its domain.
    pub workspace: String,
    pub channel_id: String,
    pub channel_name: String,
    pub ts: String,
    pub text: String,
    pub permalink: Option<String>,
    pub posted_at: String,
    /// Other pull requests listed in the same message (a batch request).
    pub other_prs: usize,
    /// Why it cannot be edited right now (signed out, workspace off).
    pub blocked: Option<String>,
}

/// Request messages posted for `pr_id`, newest first.
#[tauri::command]
pub async fn slack_request_messages(
    app: Shared<'_>,
    pr_id: i64,
) -> Result<Vec<RequestMessage>, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || request_messages(app.inner(), pr_id)).await
}

/// Replace the text of request message `message_id` in Slack, then store it.
#[tauri::command]
pub async fn edit_slack_request(
    app: Shared<'_>,
    message_id: i64,
    text: String,
) -> Result<RequestMessage, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || edit_request(app.inner(), message_id, &text)).await
}

pub(crate) fn request_messages(
    state: &AppState,
    pr_id: i64,
) -> Result<Vec<RequestMessage>, AppError> {
    let pr = load_pr(&state.store, pr_id)?;
    let mut out = Vec::new();
    for message in state.store.list_review_messages_for_pr(pr.id)? {
        if !editable(&message) {
            continue;
        }
        out.push(describe(state, message)?);
    }
    out.sort_by(|a, b| b.posted_at.cmp(&a.posted_at).then(b.id.cmp(&a.id)));
    Ok(out)
}

/// Requests PR Nexus posted; bumps and imported messages are left out.
fn editable(message: &ReviewMessage) -> bool {
    message.kind == ReviewMessageKind::Request && message.origin == ReviewMessageOrigin::Posted
}

fn describe(state: &AppState, message: ReviewMessage) -> Result<RequestMessage, AppError> {
    let account = state.store.get_account(message.slack_account_id)?;
    let blocked = match &account {
        Some(account) => usable(state, account, false).err().map(|err| err.message),
        None => Some("This Slack workspace is no longer connected.".to_owned()),
    };
    let workspace = account
        .as_ref()
        .map(|account| {
            if account.display_name.is_empty() {
                account.slack_workspace.clone().unwrap_or_default()
            } else {
                account.display_name.clone()
            }
        })
        .unwrap_or_default();
    let other_prs = state
        .store
        .list_review_message_prs(message.id)?
        .len()
        .saturating_sub(1);
    Ok(RequestMessage {
        id: message.id,
        workspace,
        channel_id: message.channel_id,
        channel_name: message.channel_name,
        ts: message.ts,
        text: message.text,
        permalink: message.permalink,
        posted_at: message.posted_at.to_rfc3339_opts(SecondsFormat::Secs, true),
        other_prs,
        blocked,
    })
}

/// The account can edit now: signed in and its workspace turned on.
fn usable(state: &AppState, account: &Account, wait: bool) -> Result<(), AppError> {
    if account.kind != AccountKind::Slack {
        return Err(AppError::new("validation", "Not a Slack account."));
    }
    if !token_usable(state, account, wait) {
        return Err(AppError::new(
            "unauthorized",
            format!(
                "Sign in to {} again in Settings → Slack to edit this message.",
                account.display_name
            ),
        ));
    }
    ensure_enabled(state, account)
}

pub(crate) fn edit_request(
    state: &AppState,
    message_id: i64,
    text: &str,
) -> Result<RequestMessage, AppError> {
    let message = state
        .store
        .get_review_message(message_id)?
        .filter(editable)
        .ok_or_else(|| AppError::new("not_found", "This Slack request is not stored anymore."))?;
    if text.trim().is_empty() {
        return Err(AppError::new("validation", "The message can't be empty."));
    }
    if text == message.text {
        return Err(AppError::new("validation", "Nothing changed."));
    }
    let account = state
        .store
        .get_account(message.slack_account_id)?
        .ok_or_else(|| {
            AppError::new(
                "unauthorized",
                "This Slack workspace is no longer connected.",
            )
        })?;
    usable(state, &account, true)?;
    update_message(
        &state.vault,
        state.demo,
        &account,
        &message.channel_id,
        &message.ts,
        text,
    )
    .map_err(|err| edit_error(state, &account, err))?;
    state
        .store
        .set_review_message_text(message.id, text.to_owned())?;
    // The detail's card reads the thread from Slack again.
    let root = message
        .thread_root_ts
        .clone()
        .unwrap_or_else(|| message.ts.clone());
    state
        .store
        .forget_chat_thread(account.id, message.channel_id.clone(), root)?;
    tracing::info!(
        message = message.id,
        channel = %message.channel_id,
        "edited a Slack request message"
    );
    let stored = state
        .store
        .get_review_message(message.id)?
        .ok_or_else(|| AppError::new("not_found", "This Slack request is not stored anymore."))?;
    describe(state, stored)
}

/// `chat.update` as `account`, with the grant in `vault`. The demo answers
/// without calling Slack.
pub(crate) fn update_message(
    vault: &Vault,
    demo: bool,
    account: &Account,
    channel: &str,
    ts: &str,
    text: &str,
) -> Result<chat_update::Updated, ProviderError> {
    if demo {
        return Ok(chat_update::Updated {
            channel: channel.to_owned(),
            ts: ts.to_owned(),
            text: text.to_owned(),
        });
    }
    chat_update::update_message(
        slack_mcp::SLACK_WEB_API,
        vault,
        account.keychain_key.as_deref().unwrap_or_default(),
        channel,
        ts,
        text,
    )
}

/// What to do next for `err`, in the app's words.
pub(crate) fn edit_error(state: &AppState, account: &Account, err: ProviderError) -> AppError {
    match err {
        ProviderError::Unauthorized(message) => {
            mark_rejected(state, account.id.0);
            AppError::new("unauthorized", message)
        }
        ProviderError::Forbidden(message) if message.contains("missing_scope") => AppError::new(
            "forbidden",
            format!(
                "{message} Add it under OAuth & Permissions → User Token Scopes in your Slack app, then sign in to this workspace again in Settings → Slack."
            ),
        ),
        ProviderError::Api { code, message } => AppError::new(&code, message),
        other => slack_error(CoreError::Provider(other)),
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use pr_nexus_core::domain::{AccountId, AuthMode, PrId, ReviewMessagePr};

    use super::*;

    struct Fixture {
        _dir: tempfile::TempDir,
        state: AppState,
        pr: PrId,
        request: i64,
        bump: i64,
    }

    fn message(account: AccountId, ts: &str, kind: ReviewMessageKind) -> ReviewMessage {
        ReviewMessage {
            id: 0,
            slack_account_id: account,
            channel_id: "C0ACMEREV1".into(),
            channel_name: "team-reviews".into(),
            ts: ts.into(),
            thread_root_ts: None,
            kind,
            origin: ReviewMessageOrigin::Posted,
            permalink: None,
            text: "Hello team\nCould someone please review `fix: parser`?\n".into(),
            batch_id: None,
            posted_at: Utc::now(),
        }
    }

    /// Demo data, an `acme` Slack workspace, and one request (shared with a
    /// second pull request) plus one bump for the first pull request.
    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("test.db"), true);
        crate::demo::seed_if_empty(&state.store).unwrap();
        let github = crate::state::github_account(&state.store).unwrap().unwrap();
        let prs = state
            .store
            .list_pull_requests_for_account(github.id)
            .unwrap();
        let slack = state
            .store
            .upsert_account(Account {
                id: AccountId(0),
                kind: AccountKind::Slack,
                display_name: "Acme".into(),
                host: "acme.slack.com".into(),
                external_id: "T0ACMEEDIT:U0ADA".into(),
                slack_workspace: Some("acme-edit".into()),
                login: "ada".into(),
                auth_mode: AuthMode::SlackMcpOauth,
                keychain_key: Some("slack:T0ACMEEDIT:U0ADA".into()),
                created_at: Utc::now(),
            })
            .unwrap();
        let link = |message_id: i64, pr: PrId| {
            state
                .store
                .insert_review_message_pr(ReviewMessagePr {
                    message_id,
                    pr_id: pr,
                    head_sha: None,
                    teams_json: "[]".into(),
                })
                .unwrap();
        };
        let request = state
            .store
            .insert_review_message(message(
                slack.id,
                "1700000000.000100",
                ReviewMessageKind::Request,
            ))
            .unwrap()
            .id;
        link(request, prs[0].id);
        link(request, prs[1].id);
        let bump = state
            .store
            .insert_review_message(message(
                slack.id,
                "1700000500.000200",
                ReviewMessageKind::Bump,
            ))
            .unwrap()
            .id;
        link(bump, prs[0].id);
        Fixture {
            _dir: dir,
            pr: prs[0].id,
            state,
            request,
            bump,
        }
    }

    #[test]
    fn lists_only_posted_requests_with_their_channel_and_batch() {
        let f = fixture();
        let listed = request_messages(&f.state, f.pr.0).unwrap();
        assert_eq!(listed.len(), 1, "{listed:?}");
        let only = &listed[0];
        assert_eq!(only.id, f.request);
        assert_eq!(only.workspace, "Acme");
        assert_eq!(only.channel_name, "team-reviews");
        assert_eq!(only.other_prs, 1);
        assert_eq!(only.blocked, None);
    }

    #[test]
    fn an_edit_replaces_the_stored_text() {
        let f = fixture();
        let edited = edit_request(
            &f.state,
            f.request,
            "Hello team\nPlease review `fix: parser` today.\n",
        )
        .unwrap();
        assert_eq!(
            edited.text,
            "Hello team\nPlease review `fix: parser` today.\n"
        );
        assert_eq!(
            f.state
                .store
                .get_review_message(f.request)
                .unwrap()
                .unwrap()
                .text,
            edited.text
        );
    }

    #[test]
    fn empty_unchanged_and_bump_edits_are_refused() {
        let f = fixture();
        let stored = f
            .state
            .store
            .get_review_message(f.request)
            .unwrap()
            .unwrap();
        assert_eq!(
            edit_request(&f.state, f.request, "  \n").unwrap_err().kind,
            "validation"
        );
        assert_eq!(
            edit_request(&f.state, f.request, &stored.text)
                .unwrap_err()
                .kind,
            "validation"
        );
        assert_eq!(
            edit_request(&f.state, f.bump, "new").unwrap_err().kind,
            "not_found"
        );
    }

    #[test]
    fn slack_errors_read_as_next_steps() {
        let f = fixture();
        let account = f
            .state
            .store
            .get_account(
                f.state
                    .store
                    .get_review_message(f.request)
                    .unwrap()
                    .unwrap()
                    .slack_account_id,
            )
            .unwrap()
            .unwrap();
        let err = edit_error(
            &f.state,
            &account,
            chat_update::map_error("cant_update_message", None),
        );
        assert_eq!(err.kind, "cant_update_message");
        assert!(err.message.contains("posted yourself"), "{}", err.message);
        let err = edit_error(
            &f.state,
            &account,
            chat_update::map_error("missing_scope", None),
        );
        assert_eq!(err.kind, "forbidden");
        assert!(err.message.contains("`chat:write`"), "{}", err.message);
        assert!(err.message.contains("sign in"), "{}", err.message);
        let err = edit_error(
            &f.state,
            &account,
            chat_update::map_error("ratelimited", Some(5)),
        );
        assert_eq!(err.kind, "rate_limited");
        assert!(err.message.contains("Slack"), "{}", err.message);
        assert!(err.retry_at.is_some());
    }
}
