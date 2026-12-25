//! Slack workspaces, sign-in, and the single-PR request/bump flow (§7.7, §7.11).
//!
//! Every Slack call goes through the official MCP server. Demo mode signs in
//! and posts nothing: it records the message against a made-up permalink.

use std::sync::{Arc, Mutex};

use chrono::Utc;
use pr_nexus_core::domain::{
    Account, AccountId, AccountKind, AuthMode, ChatKind, ChecksState, MergeStateStatus, PrId,
    PrState, PullRequest, SlackChannel, SyncStateEntry,
};
use pr_nexus_core::error::{CoreError, ProviderError};
use pr_nexus_core::mapping::lookup_mapping;
use pr_nexus_core::providers::{
    ChatChannel, ChatProvider, ChatUser, OutgoingMessage, Page, PostedMessage, SearchHit,
    ThreadMessage, ThreadReplies,
};
use pr_nexus_core::review::lifecycle::Target;
use pr_nexus_core::review::route::{self, Workspace};
use pr_nexus_core::settings;
use pr_nexus_core::store::Store;
use pr_nexus_providers::slack_mcp::{
    self, CancelHandle, ConnectConfig, SessionConfig, SlackAuthError, TokenState,
};
use serde::{Deserialize, Serialize};
use tauri::{Manager, State};
use tauri_plugin_opener::OpenerExt;

use crate::blocking;
use crate::commands::SlackIndicator;
use crate::error::AppError;
use crate::services::review;
use crate::state::{AppState, SlackTokenCheck};

type Shared<'a> = State<'a, Arc<AppState>>;

#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct SlackWorkspace {
    pub id: i64,
    pub team_name: String,
    /// `acme` for `acme.slack.com`.
    pub domain: String,
    pub user_name: String,
    /// The grant is saved and Slack has not rejected it.
    pub signed_in: bool,
    /// Was connected, but the token is gone or rejected: show Reconnect.
    pub needs_sign_in: bool,
    /// Slack team (`T…`): the routing key (§7.11).
    pub team_id: String,
    /// Off: the grant stays, but nothing searches, sends, bumps or reads here.
    pub enabled: bool,
    /// 0 is tried first.
    pub priority: usize,
    /// Scopes PR Nexus now asks for that this grant lacks: signing in again
    /// adds them. Empty when the grant does not list its scopes.
    #[serde(default)]
    pub scopes_missing: Vec<String>,
    /// `connected`, `expired`, `missing`, `failed`, or `unchecked`.
    #[serde(default)]
    pub check: String,
    /// When this grant was last checked. Absent until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<String>,
    /// Set when `check` is `failed`. Never a token.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub check_error: String,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct ReviewTarget {
    /// Domain; a hint only, since a pasted link can carry the org host.
    pub workspace: String,
    /// Slack team (`T…`) when known; routes before the domain.
    #[serde(default)]
    pub team_id: Option<String>,
    /// Team name for display; empty when unknown.
    #[serde(default)]
    pub workspace_name: String,
    pub channel_id: String,
    pub channel_name: String,
}

#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct TargetChoice {
    pub target: ReviewTarget,
    /// Teams whose mapping points here, `org/slug`.
    pub teams: Vec<String>,
    /// `request` when an active request lives in this channel and it is still
    /// mapped, `mapping` for a mapped channel without one, `previous` for an
    /// active request in a channel the teams are no longer mapped to,
    /// `unresolved` for a mapping that names a channel but has no ID yet
    /// (never preselected or sent to; the picker searches for it by name).
    pub source: String,
}

/// One target picker search result (§7.11): a channel, or a member who
/// gets a direct message (the user ID is the send target).
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct TargetMatch {
    pub target: ReviewTarget,
    /// `channel` or `member`.
    pub kind: String,
}

/// Results per kind; the MCP tools return at most 20.
const TARGET_SEARCH_LIMIT: u32 = 10;

#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct ReviewPreview {
    pub target: ReviewTarget,
    /// `request` or `bump`.
    pub action: String,
    pub text: String,
    pub warnings: Vec<String>,
    /// Structured warnings about the PR itself (a draft, …), for the dialog
    /// and for MCP tools that relay the same warning to agents.
    pub pr_warnings: Vec<PrWarning>,
    pub signed_in: bool,
    pub bump_count: u32,
    pub permalink: Option<String>,
    /// A bump is also sent to the channel (`review.bump_broadcast`).
    pub broadcast: bool,
}

/// A non-blocking warning about a PR in a review-request preview.
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct PrWarning {
    /// `draft`, `checks`, `behind` or `pending`.
    pub kind: String,
    pub pr_id: i64,
    pub number: u64,
    pub message: String,
}

/// What reviewers should know before a request goes out: the PR is still a
/// draft, has failing checks, or its branch is behind its base. Sending
/// stays allowed.
pub fn pr_warnings(pr: &PullRequest) -> Vec<PrWarning> {
    if pr.state != PrState::Open {
        return Vec::new();
    }
    let mut warnings = Vec::new();
    if pr.is_draft {
        warnings.push(PrWarning {
            kind: "draft".into(),
            pr_id: pr.id.0,
            number: pr.number,
            message: format!(
                "#{} is still a draft. Reviewers may skip it until it's marked ready.",
                pr.number
            ),
        });
    }
    if matches!(pr.checks, ChecksState::Failure | ChecksState::Error) {
        warnings.push(PrWarning {
            kind: "checks".into(),
            pr_id: pr.id.0,
            number: pr.number,
            message: format!("#{} has failing checks.", pr.number),
        });
    }
    if pr.merge_state == MergeStateStatus::Behind {
        let base = if pr.base_ref.is_empty() {
            "its base branch"
        } else {
            pr.base_ref.as_str()
        };
        warnings.push(PrWarning {
            kind: "behind".into(),
            pr_id: pr.id.0,
            number: pr.number,
            message: format!("#{} is behind {base}.", pr.number),
        });
    }
    warnings
}

/// The note for a PR the user chose to send while its checks still run.
pub fn pending_warning(pr: &PullRequest) -> PrWarning {
    PrWarning {
        kind: "pending".into(),
        pr_id: pr.id.0,
        number: pr.number,
        message: format!(
            "#{} still has checks running. It will be sent anyway.",
            pr.number
        ),
    }
}

/// Slack accounts, newest last.
pub fn workspace_accounts(store: &Store) -> Result<Vec<Account>, CoreError> {
    Ok(store
        .list_accounts()?
        .into_iter()
        .filter(|account| account.kind == AccountKind::Slack)
        .collect())
}

pub fn workspace_dto(state: &AppState, account: &Account) -> SlackWorkspace {
    let workspaces = route::workspaces(&state.store).unwrap_or_default();
    workspace_from(state, account, &workspaces)
}

/// One workspace row. `workspaces` is the routing list, read once per screen.
pub(crate) fn workspace_from(
    state: &AppState,
    account: &Account,
    workspaces: &[Workspace],
) -> SlackWorkspace {
    let team_id = account.slack_team_id().unwrap_or_default().to_owned();
    let priority = workspaces
        .iter()
        .position(|ws| ws.team_id == team_id)
        .unwrap_or(workspaces.len());
    let enabled = workspaces.get(priority).is_none_or(|ws| ws.enabled);
    let connected = account.keychain_key.is_some();
    let usable = connected && token_usable(state, account, false);
    let (check, checked_at, check_error) = check_fields(state, account);
    SlackWorkspace {
        team_id,
        enabled,
        priority,
        id: account.id.0,
        team_name: account.display_name.clone(),
        domain: account.slack_workspace.clone().unwrap_or_default(),
        user_name: account.login.clone(),
        signed_in: usable,
        needs_sign_in: connected && !usable,
        scopes_missing: if usable {
            granted_scopes(state, account)
                .map(|granted| slack_mcp::missing_scopes(&granted))
                .unwrap_or_default()
        } else {
            Vec::new()
        },
        check,
        checked_at,
        check_error,
    }
}

fn check_fields(state: &AppState, account: &Account) -> (String, Option<String>, String) {
    let cached = lock(&state.slack_tokens).get(&account.id.0).cloned();
    if state.demo {
        let at = cached
            .as_ref()
            .map(|item| item.checked_at)
            .unwrap_or_else(Utc::now);
        return ("connected".into(), Some(at.to_rfc3339()), String::new());
    }
    let Some(item) = cached else {
        return ("unchecked".into(), None, String::new());
    };
    let kind = match item.state {
        TokenState::Valid => "connected",
        TokenState::Rejected => "expired",
        TokenState::Missing => "missing",
        TokenState::Unknown => "failed",
    };
    (kind.into(), Some(item.checked_at.to_rfc3339()), item.error)
}

/// The scopes the saved grant lists, without waiting on a keychain prompt.
/// `None` in demo mode and for grants that do not list them.
pub(crate) fn granted_scopes(state: &AppState, account: &Account) -> Option<Vec<String>> {
    if state.demo {
        return None;
    }
    let raw = state.vault.peek(account.keychain_key.as_ref()?).ok()??;
    slack_mcp::granted_scopes(&raw)
}

/// The grant is in the vault and the last check did not reject it. An
/// in-memory vault loses grants on restart, so the row alone proves nothing.
/// `wait` waits for a pending keychain prompt; display code passes `false`
/// so it never blocks on one.
pub(crate) fn token_usable(state: &AppState, account: &Account, wait: bool) -> bool {
    if state.demo {
        return true;
    }
    let Some(key) = &account.keychain_key else {
        return false;
    };
    let rejected = matches!(
        lock(&state.slack_tokens)
            .get(&account.id.0)
            .map(|item| item.state),
        Some(TokenState::Missing | TokenState::Rejected)
    );
    let saved = if wait {
        state.vault.get(key)
    } else {
        state.vault.peek(key)
    };
    !rejected && saved.ok().flatten().is_some()
}

/// Check every saved grant not checked yet with `auth.test` (startup and
/// the first workspace list). A later refresh ignores this cache.
///
/// Concurrent callers share one check: the second waits, then
/// [`refresh_grants`] sees the cache and does not call Slack again.
pub async fn validate_tokens(state: &AppState) {
    #[cfg(test)]
    state
        .token_validations
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if state.demo {
        return;
    }
    let _ = refresh_grants(state, slack_mcp::SLACK_WEB_API, None, false).await;
}

const DISCOVERY_KEY: &str = "slack.oauth_discovery";

/// Open MCP sessions for enabled workspaces that already have a token.
/// Runs off the UI thread after [`validate_tokens`]. Never posts.
pub fn warm_sessions(state: Arc<AppState>) {
    if state.demo {
        return;
    }
    if let Ok(Some(entry)) = state.store.get_sync_state(DISCOVERY_KEY.to_owned())
        && Utc::now().signed_duration_since(entry.updated_at) < chrono::Duration::hours(24)
    {
        let _ = slack_mcp::seed_discovery(&entry.value_json);
    }
    let Ok(workspaces) = route::workspaces(&state.store) else {
        return;
    };
    for workspace in workspaces {
        if !workspace.enabled || !token_usable(&state, &workspace.account, false) {
            continue;
        }
        let key = workspace.team_id.clone();
        let state = Arc::clone(&state);
        std::thread::spawn(move || {
            if let Ok(chat) = chat_for(&state, &key) {
                let _ = chat.warm();
            }
            if let Some(json) = slack_mcp::export_discovery() {
                let _ = state.store.put_sync_state(SyncStateEntry {
                    key: DISCOVERY_KEY.to_owned(),
                    value_json: json,
                    updated_at: Utc::now(),
                });
            }
        });
    }
}

/// Remember that Slack rejected an account's token, so Settings offers Reconnect.
pub(crate) fn mark_rejected(state: &AppState, account: i64) {
    lock(&state.chats).remove(&account);
    record_check(state, account, TokenState::Rejected, "");
}

fn record_check(state: &AppState, account: i64, token_state: TokenState, error: &str) {
    lock(&state.slack_tokens).insert(
        account,
        SlackTokenCheck {
            state: token_state,
            checked_at: Utc::now(),
            error: error.to_owned(),
        },
    );
}

/// Re-run `auth.test` for every saved grant, or one account. The session
/// cache is ignored. Token state, team name, domain, and handle are updated
/// from Slack's answer. A failed check is a row status, not a command error.
#[tauri::command]
pub async fn slack_refresh_workspaces(
    app: Shared<'_>,
    account_id: Option<i64>,
) -> Result<Vec<SlackWorkspace>, AppError> {
    let state = app.inner().clone();
    // The account reads and writes around `auth.test` are SQLite.
    blocking::run(move || {
        tokio::runtime::Handle::current().block_on(refresh_grants(
            &state,
            slack_mcp::SLACK_WEB_API,
            account_id,
            true,
        ))
    })
    .await
}

async fn refresh_grants(
    state: &AppState,
    base: &str,
    account_id: Option<i64>,
    force: bool,
) -> Result<Vec<SlackWorkspace>, AppError> {
    // One check at a time. The second caller waits, then the cache recorded
    // by the first means it does not call Slack again. An explicit refresh
    // (`force`) still checks.
    let _guard = if force {
        None
    } else {
        #[cfg(test)]
        state
            .token_validations
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some(state.slack_validation.lock().await)
    };
    let accounts = workspace_accounts(&state.store)?;
    if let Some(id) = account_id
        && !accounts.iter().any(|account| account.id.0 == id)
    {
        return Err(AppError::new("not_found", "Slack workspace not found"));
    }
    if state.demo {
        for account in &accounts {
            if account_id.is_some_and(|id| id != account.id.0) {
                continue;
            }
            if account.keychain_key.is_some() {
                record_check(state, account.id.0, TokenState::Valid, "");
            }
        }
        return workspace_list(state);
    }
    let mut jobs = Vec::new();
    for account in &accounts {
        if account_id.is_some_and(|id| id != account.id.0) {
            continue;
        }
        let Some(key) = account.keychain_key.clone() else {
            continue;
        };
        if !force && lock(&state.slack_tokens).contains_key(&account.id.0) {
            continue;
        }
        jobs.push(ProbeJob {
            id: account.id.0,
            key,
            team_id: account.slack_team_id().map(str::to_owned),
        });
    }
    let probed = probe_saved_grants(state, base, jobs).await?;
    let mut by_id: std::collections::HashMap<i64, slack_mcp::GrantProbe> =
        probed.into_iter().collect();
    for account in &accounts {
        let Some(probe) = by_id.remove(&account.id.0) else {
            continue;
        };
        if probe.state == TokenState::Valid
            && let Some(identity) = probe.identity.as_ref()
        {
            apply_identity(state, account, identity)?;
        }
        record_check(state, account.id.0, probe.state, &probe.error);
    }
    workspace_list(state)
}

struct ProbeJob {
    id: i64,
    key: String,
    team_id: Option<String>,
}

/// `auth.test` for every job, at most [`TOKEN_CHECKS`] at a time. Results
/// are not ordered; the caller applies them in account order.
async fn probe_saved_grants(
    state: &AppState,
    base: &str,
    jobs: Vec<ProbeJob>,
) -> Result<Vec<(i64, slack_mcp::GrantProbe)>, AppError> {
    if jobs.is_empty() {
        return Ok(Vec::new());
    }
    #[cfg(test)]
    state
        .token_probes
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let limit = TOKEN_CHECKS.max(1).min(jobs.len());
    let permits = std::sync::Arc::new(tokio::sync::Semaphore::new(limit));
    let mut tasks = tokio::task::JoinSet::new();
    for job in jobs {
        let permits = permits.clone();
        let base = base.to_owned();
        let vault = state.vault.clone();
        tasks.spawn(async move {
            let _permit = permits
                .acquire_owned()
                .await
                .expect("token check semaphore");
            let probe =
                slack_mcp::probe_grant(&base, vault, &job.key, job.team_id.as_deref()).await;
            (job.id, probe)
        });
    }
    let mut out = Vec::with_capacity(tasks.len());
    while let Some(joined) = tasks.join_next().await {
        out.push(joined.map_err(|err| AppError::new("internal", err.to_string()))?);
    }
    Ok(out)
}

/// Write the name, domain, and handle onto this account id. A domain that is
/// only the lowercased team id does not replace a real stored domain, and a
/// name or host for a different team is not applied.
fn apply_identity(
    state: &AppState,
    account: &Account,
    identity: &slack_mcp::WorkspaceIdentity,
) -> Result<(), CoreError> {
    let Some(row_team) = account.slack_team_id() else {
        return Ok(());
    };
    if identity.team_id != row_team {
        return Ok(());
    }
    let domain = kept_domain(
        account.slack_workspace.as_deref(),
        &identity.domain,
        row_team,
    );
    let name = if identity.team_name == identity.team_id
        && !account.display_name.is_empty()
        && account.display_name != identity.team_id
    {
        account.display_name.clone()
    } else {
        identity.team_name.clone()
    };
    let login = if identity.user_name.is_empty() {
        account.login.clone()
    } else {
        identity.user_name.clone()
    };
    if name == account.display_name
        && account.slack_workspace.as_deref() == Some(domain.as_str())
        && login == account.login
    {
        return Ok(());
    }
    state
        .store
        .update_slack_profile(account.id, name, domain, login)
}

fn kept_domain(stored: Option<&str>, next: &str, team_id: &str) -> String {
    let fallback = team_id.to_ascii_lowercase();
    if next.eq_ignore_ascii_case(&fallback)
        && let Some(stored) = stored
            .map(str::trim)
            .filter(|domain| !domain.is_empty() && !domain.eq_ignore_ascii_case(&fallback))
    {
        return stored.to_owned();
    }
    next.to_owned()
}

/// Stored workspaces, validating tokens only when `validate` is true.
///
/// Settings omits the flag and waits on the check. The review dialog passes
/// false so the list returns at once, then validates in the background.
pub(crate) async fn load_workspaces(
    state: &AppState,
    validate: bool,
) -> Result<Vec<SlackWorkspace>, AppError> {
    if validate {
        validate_tokens(state).await;
    }
    workspace_list(state)
}

#[tauri::command]
pub async fn slack_workspaces(
    app: Shared<'_>,
    validate: Option<bool>,
) -> Result<Vec<SlackWorkspace>, AppError> {
    let state = app.inner().clone();
    // The list (and the token check's account writes) are SQLite.
    blocking::run(move || {
        tokio::runtime::Handle::current()
            .block_on(load_workspaces(&state, validate.unwrap_or(true)))
    })
    .await
}

/// Every workspace, in priority order.
pub(crate) fn workspace_list(state: &AppState) -> Result<Vec<SlackWorkspace>, AppError> {
    let accounts = workspace_accounts(&state.store)?;
    let workspaces = route::workspaces(&state.store).unwrap_or_default();
    let mut list: Vec<SlackWorkspace> = accounts
        .iter()
        .map(|account| workspace_from(state, account, &workspaces))
        .collect();
    list.sort_by_key(|ws| (ws.priority, ws.id));
    Ok(list)
}

/// Turn a workspace on or off for routing (§7.11). The grant is kept.
#[tauri::command]
pub async fn slack_set_workspace_enabled(
    app: Shared<'_>,
    team_id: String,
    enabled: bool,
) -> Result<Vec<SlackWorkspace>, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        known_team(state, &team_id)?;
        settings::set_slack_workspace_enabled(&state.store, &team_id, enabled)?;
        workspace_list(state)
    })
    .await
}

/// Save the routing priority: `team_ids` first to last (§7.11).
#[tauri::command]
pub async fn slack_set_workspace_order(
    app: Shared<'_>,
    team_ids: Vec<String>,
) -> Result<Vec<SlackWorkspace>, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        for team in &team_ids {
            known_team(state, team)?;
        }
        settings::set_slack_workspace_order(&state.store, &team_ids)?;
        workspace_list(state)
    })
    .await
}

fn known_team(state: &AppState, team_id: &str) -> Result<(), AppError> {
    if workspace_accounts(&state.store)?
        .iter()
        .any(|account| account.slack_team_id() == Some(team_id))
    {
        Ok(())
    } else {
        Err(AppError::new("not_found", "Slack workspace not found"))
    }
}

/// Browser sign-in for one workspace. Resolves when the redirect arrives,
/// the 10-minute timeout fires, or [`slack_cancel_connect`] runs.
#[tauri::command]
pub async fn slack_connect(
    app: tauri::AppHandle,
    state: Shared<'_>,
) -> Result<SlackWorkspace, AppError> {
    let state = state.inner().clone();
    let agents = app
        .try_state::<Arc<crate::mcp::control::McpControl>>()
        .map(|agents| agents.inner().clone());
    if state.demo {
        return blocking::run(move || {
            note_slack_added(&state, agents.as_deref());
            expose_slack_workspace(&state, agents.as_deref(), "T0DEMO");
            demo_connect(&state)
        })
        .await;
    }
    // SQLite, and a keychain read that can wait on a macOS prompt.
    let reader = state.clone();
    let config = blocking::run(move || {
        let state = reader.as_ref();
        let client_id = settings::slack_client_id(&state.store)?.trim().to_owned();
        let client_secret = if client_id.is_empty() {
            None
        } else {
            state.vault.get(&slack_mcp::client_secret_key(&client_id))?
        };
        Ok(ConnectConfig {
            mcp_url: settings::slack_mcp_url(&state.store)?,
            web_api_base: slack_mcp::SLACK_WEB_API.to_owned(),
            client_id,
            client_secret,
            redirect_uri: settings::slack_redirect_uri(&state.store)?,
            scopes: slack_mcp::USER_SCOPES
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            timeout: slack_mcp::loopback::CALLBACK_TIMEOUT,
        })
    })
    .await?;
    let cancel = CancelHandle::new();
    if let Some(previous) = lock(&state.slack_cancel).replace(cancel.clone()) {
        previous.cancel();
    }
    let opener = app.clone();
    let result = slack_mcp::connect(
        &config,
        state.vault.clone(),
        move |url| open_browser(&opener, url),
        &cancel,
    )
    .await;
    // A newer sign-in may have replaced this one's handle: leave it in place
    // so that sign-in can still be cancelled.
    {
        let mut slot = lock(&state.slack_cancel);
        if slot.as_ref().is_some_and(|current| current.same(&cancel)) {
            slot.take();
        }
    }
    let connected = result.map_err(auth_error)?;
    blocking::run(move || {
        note_slack_added(&state, agents.as_deref());
        expose_slack_workspace(&state, agents.as_deref(), &connected.team_id);
        let account = state.store.upsert_account(Account {
            id: AccountId(0),
            kind: AccountKind::Slack,
            display_name: connected.team_name.clone(),
            host: format!("{}.slack.com", connected.domain),
            external_id: format!("{}:{}", connected.team_id, connected.user_id),
            slack_workspace: Some(connected.domain.clone()),
            login: connected.user_name.clone(),
            auth_mode: AuthMode::SlackMcpOauth,
            keychain_key: Some(connected.keychain_key.clone()),
            created_at: Utc::now(),
        })?;
        lock(&state.chats).remove(&account.id.0);
        record_check(&state, account.id.0, TokenState::Valid, "");
        Ok(workspace_dto(&state, &account))
    })
    .await
}

#[tauri::command]
pub async fn slack_cancel_connect(app: Shared<'_>) -> Result<(), AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        if let Some(cancel) = lock(&app.slack_cancel).take() {
            cancel.cancel();
        }
        Ok(())
    })
    .await
}

/// Deletes the local grant. Never calls `auth.revoke` (§7.13 R1). The row
/// stays, signed out, when messages reference it, so history keeps its links.
#[tauri::command]
pub async fn slack_remove_workspace(app: Shared<'_>, id: i64) -> Result<(), AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || remove_workspace(app.inner().as_ref(), id)).await
}

fn remove_workspace(state: &AppState, id: i64) -> Result<(), AppError> {
    let account = state
        .store
        .get_account(AccountId(id))?
        .filter(|account| account.kind == AccountKind::Slack)
        .ok_or_else(|| AppError::new("not_found", "Slack workspace not found"))?;
    lock(&state.chats).remove(&id);
    // A kept row has no key, so no later check would replace a "connected".
    lock(&state.slack_tokens).remove(&id);
    if let Some(key) = &account.keychain_key {
        state.vault.remove(key)?;
    }
    if state.store.delete_account(account.id).is_err() {
        state.store.upsert_account(Account {
            keychain_key: None,
            ..account
        })?;
    }
    Ok(())
}

/// Channels for the PR: active requests first, then the mapping rows of
/// `teams` (`org/slug`).
#[tauri::command]
pub async fn review_targets(
    app: Shared<'_>,
    pr_id: i64,
    teams: Vec<String>,
    cached_names: Option<bool>,
) -> Result<Vec<TargetChoice>, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        let cached = cached_names.unwrap_or(false);
        let _span = tracing::debug_span!("review_targets", pr = pr_id, cached).entered();
        let started = std::time::Instant::now();
        let pr = load_pr(&state.store, pr_id)?;
        let mut choices = targets_for(&state.store, &pr, &teams)?;
        let targets: Vec<_> = choices.iter().map(|choice| choice.target.clone()).collect();
        let names = if cached { Names::Cached } else { Names::Live };
        let resolved = resolve_targets(state, &review::LiveChats, targets, names);
        for (choice, target) in choices.iter_mut().zip(resolved) {
            choice.target = target;
        }
        tracing::debug!(
            pr = pr_id,
            cached,
            ms = started.elapsed().as_millis() as u64,
            "review targets"
        );
        Ok(choices)
    })
    .await
}

/// Active requests first, then the mapping rows of `teams` (`org/slug`).
///
/// §7.11 remap rule: when the teams have a mapping and an active request
/// lives in a channel none of those mappings point to any more (the team was
/// remapped since the request), that request is not a default. It is listed
/// after the mapped channels with source `previous`, so the dialogs open on
/// a new request in the mapped channel and the old thread stays one explicit
/// pick away. Bulk leaves `previous` channels out (see `services::bulk`).
pub(crate) fn targets_for(
    store: &Store,
    pr: &PullRequest,
    teams: &[String],
) -> Result<Vec<TargetChoice>, AppError> {
    let workspaces = route::workspaces(store)?;
    let rows = store.list_mappings()?;
    let mut mapped: Vec<TargetChoice> = Vec::new();
    let mut unresolved: Vec<TargetChoice> = Vec::new();
    for team in teams {
        let Some((org, slug)) = team.trim_start_matches('@').split_once('/') else {
            continue;
        };
        if let Some(row) = lookup_mapping(&rows, org, slug, "") {
            if row.slack_channel_id.trim().is_empty() {
                // A name-only row (CSV or wizard import) can't be sent to:
                // list it so the picker can search for it by name, but
                // never preselect or route to it (§7.11).
                let name = row.slack_channel_name.trim().trim_start_matches('#');
                if name.is_empty() {
                    continue;
                }
                if let Some(existing) = unresolved
                    .iter_mut()
                    .find(|choice| choice.target.channel_name.eq_ignore_ascii_case(name))
                {
                    if !existing.teams.contains(team) {
                        existing.teams.push(team.clone());
                    }
                } else {
                    unresolved.push(TargetChoice {
                        target: labeled(
                            &workspaces,
                            ReviewTarget {
                                workspace: row.slack_workspace.clone(),
                                team_id: row.slack_team_id.clone(),
                                workspace_name: String::new(),
                                channel_id: String::new(),
                                channel_name: name.to_owned(),
                            },
                        ),
                        teams: vec![team.clone()],
                        source: "unresolved".into(),
                    });
                }
                continue;
            }
            push_choice(
                &mut mapped,
                labeled(
                    &workspaces,
                    ReviewTarget {
                        workspace: row.slack_workspace.clone(),
                        team_id: row.slack_team_id.clone(),
                        workspace_name: String::new(),
                        channel_id: row.slack_channel_id.clone(),
                        channel_name: row.slack_channel_name.clone(),
                    },
                ),
                Some(team),
                "mapping",
            );
        }
    }
    let mut current: Vec<TargetChoice> = Vec::new();
    let mut previous: Vec<TargetChoice> = Vec::new();
    for request in store.list_review_requests(pr.id)? {
        if request.status != pr_nexus_core::domain::RequestStatus::Active {
            continue;
        }
        let target = labeled(
            &workspaces,
            ReviewTarget {
                workspace: request.workspace,
                team_id: request.team_id,
                workspace_name: String::new(),
                channel_id: request.channel_id,
                channel_name: request.channel_name,
            },
        );
        let still_mapped = mapped.is_empty()
            || mapped
                .iter()
                .any(|choice| same_channel(&choice.target, &target));
        if still_mapped {
            push_choice(&mut current, target, None, "request");
        } else {
            push_choice(&mut previous, target, None, "previous");
        }
    }
    for choice in mapped {
        if let Some(existing) = current
            .iter_mut()
            .find(|existing| same_channel(&existing.target, &choice.target))
        {
            for team in choice.teams {
                if !existing.teams.contains(&team) {
                    existing.teams.push(team);
                }
            }
            continue;
        }
        current.push(choice);
    }
    current.extend(unresolved);
    current.extend(previous);
    Ok(current)
}

/// Same channel: same ID and same team when both know it, else same domain.
fn same_channel(a: &ReviewTarget, b: &ReviewTarget) -> bool {
    a.channel_id == b.channel_id
        && match (&a.team_id, &b.team_id) {
            (Some(x), Some(y)) => x == y,
            _ => a.workspace.eq_ignore_ascii_case(&b.workspace),
        }
}

/// `target` with the name of the workspace it names, else its domain.
pub(crate) fn labeled(workspaces: &[Workspace], target: ReviewTarget) -> ReviewTarget {
    let ws = route::find(workspaces, target.team_id.as_deref(), &target.workspace);
    ReviewTarget {
        workspace_name: ws.map_or_else(|| target.workspace.clone(), |ws| ws.label().to_owned()),
        ..target
    }
}

pub(crate) fn to_core(target: &ReviewTarget) -> Target {
    Target {
        workspace: target.workspace.clone(),
        team_id: target.team_id.clone(),
        channel_id: target.channel_id.clone(),
        channel_name: target.channel_name.clone(),
    }
}

pub(crate) fn from_core(workspaces: &[Workspace], target: Target) -> ReviewTarget {
    labeled(
        workspaces,
        ReviewTarget {
            workspace: target.workspace,
            team_id: target.team_id,
            workspace_name: String::new(),
            channel_id: target.channel_id,
            channel_name: target.channel_name,
        },
    )
}

fn push_choice(
    choices: &mut Vec<TargetChoice>,
    target: ReviewTarget,
    team: Option<&String>,
    source: &str,
) {
    if let Some(existing) = choices.iter_mut().find(|choice| {
        choice.target.channel_id == target.channel_id
            && match (&choice.target.team_id, &target.team_id) {
                (Some(a), Some(b)) => a == b,
                _ => choice
                    .target
                    .workspace
                    .eq_ignore_ascii_case(&target.workspace),
            }
    }) {
        if let Some(team) = team
            && !existing.teams.contains(team)
        {
            existing.teams.push(team.clone());
        }
        return;
    }
    choices.push(TargetChoice {
        target,
        teams: team.into_iter().cloned().collect(),
        source: source.to_owned(),
    });
}

/// Search every enabled workspace for a send target, in priority order
/// (§7.11). `#term` searches channels, `@term` members, a bare term both.
/// Results are merged, a channel seen by several workspaces is kept once
/// (the first), and each is labeled with its workspace. An empty term
/// returns nothing without calling Slack.
#[tauri::command]
pub async fn slack_search_targets(
    app: Shared<'_>,
    query: String,
) -> Result<Vec<TargetMatch>, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        let (channels, members, term) = target_query(&query);
        if term.is_empty() {
            return Ok(Vec::new());
        }
        let workspaces: Vec<Workspace> = route::workspaces(&state.store)?
            .into_iter()
            .filter(|ws| ws.enabled)
            .collect();
        search_all(&workspaces, term, channels, members, |ws| {
            chat_for(state, &ws.team_id)
        })
    })
    .await
}

/// One channel to name for Settings → Mappings.
#[derive(Debug, Deserialize)]
pub struct ChannelRef {
    pub workspace: String,
    #[serde(default)]
    pub team_id: Option<String>,
    pub channel_id: String,
}

/// The current Slack name of each channel id, in order; `null` when Slack
/// can't say (offline, not visible, or the read gives no name). Read-only.
#[tauri::command]
pub async fn slack_channel_names(
    app: Shared<'_>,
    channels: Vec<ChannelRef>,
) -> Result<Vec<Option<String>>, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        Ok(crate::parallel::bounded_map(
            &channels,
            NAME_LOOKUPS,
            |channel| {
                channel_name(
                    state,
                    &review::LiveChats,
                    &channel.workspace,
                    channel.team_id.as_deref(),
                    channel.channel_id.trim(),
                )
            },
        ))
    })
    .await
}

/// [`search_targets`] over `workspaces`, merged and deduped. Errors only
/// when no workspace answered.
pub(crate) fn search_all(
    workspaces: &[Workspace],
    term: &str,
    channels: bool,
    members: bool,
    mut chat_for: impl FnMut(&Workspace) -> Result<Arc<dyn ChatProvider>, AppError>,
) -> Result<Vec<TargetMatch>, AppError> {
    if workspaces.is_empty() {
        return Err(AppError::new(
            "validation",
            "No enabled Slack workspace. Turn one on in Settings → Slack.",
        ));
    }
    let mut found: Vec<TargetMatch> = Vec::new();
    let mut failure = None;
    let mut answered = false;
    for ws in workspaces {
        let base = ReviewTarget {
            workspace: ws.domain().to_owned(),
            team_id: Some(ws.team_id.clone()),
            workspace_name: ws.label().to_owned(),
            channel_id: String::new(),
            channel_name: String::new(),
        };
        let hits = chat_for(ws)
            .and_then(|chat| search_targets(chat.as_ref(), &base, term, channels, members));
        match hits {
            Ok(hits) => {
                answered = true;
                for hit in hits {
                    if !found
                        .iter()
                        .any(|seen| seen.target.channel_id == hit.target.channel_id)
                    {
                        found.push(hit);
                    }
                }
            }
            Err(err) => failure = failure.or(Some(err)),
        }
    }
    match failure {
        Some(err) if !answered => Err(err),
        _ => Ok(found),
    }
}

/// `(search channels, search members, term)` for a picker query.
pub(crate) fn target_query(query: &str) -> (bool, bool, &str) {
    let query = query.trim();
    if let Some(term) = query.strip_prefix('#') {
        (true, false, term.trim())
    } else if let Some(term) = query.strip_prefix('@') {
        (false, true, term.trim())
    } else {
        (true, true, query)
    }
}

/// Channels first, then members. With both kinds asked, one kind failing
/// still returns the other; the error surfaces only when nothing worked.
pub(crate) fn search_targets(
    chat: &dyn ChatProvider,
    base: &ReviewTarget,
    term: &str,
    channels: bool,
    members: bool,
) -> Result<Vec<TargetMatch>, AppError> {
    let mut found = Vec::new();
    let mut failure = None;
    if channels {
        match chat.search_channels(term, TARGET_SEARCH_LIMIT) {
            Ok(items) => found.extend(items.into_iter().map(|channel| TargetMatch {
                target: ReviewTarget {
                    channel_id: channel.id,
                    channel_name: channel.name,
                    ..base.clone()
                },
                kind: "channel".into(),
            })),
            Err(err) => failure = Some(err),
        }
    }
    if members {
        match chat.search_users(term, TARGET_SEARCH_LIMIT) {
            Ok(items) => found.extend(items.into_iter().map(|user| TargetMatch {
                target: ReviewTarget {
                    channel_id: user.id,
                    channel_name: user.name,
                    ..base.clone()
                },
                kind: "member".into(),
            })),
            Err(err) => failure = failure.or(Some(err)),
        }
    }
    match failure {
        Some(err) if found.is_empty() => Err(err.into()),
        _ => Ok(found),
    }
}

#[tauri::command]
pub async fn review_preview(
    app: Shared<'_>,
    pr_id: i64,
    target: ReviewTarget,
    cached_names: Option<bool>,
) -> Result<ReviewPreview, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let names = if cached_names.unwrap_or(false) {
            Names::Cached
        } else {
            Names::Live
        };
        review::preview_named(
            app.inner().as_ref(),
            &review::LiveChats,
            pr_id,
            target,
            names,
        )
    })
    .await
}

/// Plans again (the state may have moved since the preview) and posts.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn send_review(
    app: Shared<'_>,
    pr_id: i64,
    target: ReviewTarget,
    teams: Vec<String>,
    note: Option<String>,
    action: Option<String>,
    mark_ready: Option<bool>,
    allow_pending: Option<bool>,
) -> Result<SlackIndicator, AppError> {
    let state = app.inner().clone();
    blocking::run(move || {
        let options = review::SendOptions {
            note: note.as_deref(),
            previewed: action.as_deref(),
            mark_ready: mark_ready.unwrap_or(false),
            allow_pending: allow_pending.unwrap_or(false),
        };
        review::send_with(
            &state,
            &review::LiveChats,
            &crate::services::bulk::LiveVcs,
            pr_id,
            target,
            &teams,
            options,
        )
    })
    .await
}

/// The routing key of a stored request: its team, else its domain.
pub(crate) fn request_key(request: &pr_nexus_core::domain::ReviewRequest) -> &str {
    request.team_id.as_deref().unwrap_or(&request.workspace)
}

/// Some enabled workspace is signed in (the one the target names first).
pub(crate) fn any_usable(
    state: &AppState,
    workspaces: &[Workspace],
    target: &Target,
) -> Result<bool, AppError> {
    Ok(route::candidates(workspaces, target)
        .iter()
        .any(|ws| token_usable(state, &ws.account, true)))
}

pub(crate) fn load_pr(store: &Store, id: i64) -> Result<PullRequest, AppError> {
    store
        .get_pull_request(PrId(id))?
        .ok_or_else(|| AppError::new("not_found", "pull request not found"))
}

/// Trims, checks the channel ID shape, and names the channel after its ID
/// when the name is empty. Accepts channels (`C…`), private channels
/// (`G…`), and direct messages (`D…`, e.g. a DM with yourself for a test).
pub(crate) fn validate_target(target: ReviewTarget) -> Result<ReviewTarget, AppError> {
    let workspace = target.workspace.trim().to_ascii_lowercase();
    let channel_id = target.channel_id.trim().to_ascii_uppercase();
    let team_id = target
        .team_id
        .as_deref()
        .map(str::trim)
        .filter(|team| !team.is_empty())
        .map(str::to_ascii_uppercase);
    if team_id
        .as_deref()
        .is_some_and(|team| !pr_nexus_core::domain::is_slack_team_id(team))
    {
        return Err(AppError::new("validation", "Not a Slack team ID (T…)"));
    }
    let id_ok = channel_id.len() >= 9
        && channel_id.starts_with(['C', 'G', 'D', 'U', 'W'])
        && channel_id.chars().all(|c| c.is_ascii_alphanumeric());
    if !id_ok {
        return Err(AppError::new(
            "validation",
            "Enter a Slack channel ID such as C0123456789 (channel details → About), a DM ID starting with D, or a member ID starting with U",
        ));
    }
    let name = target
        .channel_name
        .trim()
        .trim_start_matches(['#', '@'])
        .to_owned();
    Ok(ReviewTarget {
        workspace,
        team_id,
        workspace_name: target.workspace_name,
        channel_name: if name.is_empty() {
            channel_id.clone()
        } else {
            name
        },
        channel_id,
    })
}

/// The account `key` (a team ID, else a domain) names, when its grant is
/// usable. Never picks the first of several: two workspaces sharing a
/// domain is an error that asks for the team.
pub(crate) fn signed_in_account(state: &AppState, key: &str) -> Result<Option<Account>, AppError> {
    let mut matches: Vec<Account> = workspace_accounts(&state.store)?
        .into_iter()
        .filter(|account| account.is_slack_workspace(key))
        .collect();
    if matches.len() > 1 {
        return Err(AppError::new(
            "validation",
            format!(
                "More than one Slack workspace uses {key}. Pick the channel again so it names its workspace."
            ),
        ));
    }
    Ok(matches
        .pop()
        .filter(|account| token_usable(state, account, true)))
}

/// Refuse a workspace turned off in Settings → Slack.
pub(crate) fn ensure_enabled(state: &AppState, account: &Account) -> Result<(), AppError> {
    let disabled = settings::slack_disabled_workspaces(&state.store)?;
    match account.slack_team_id() {
        Some(team) if disabled.iter().any(|off| off == team) => Err(AppError::new(
            "workspace_disabled",
            format!(
                "The {} Slack workspace is turned off. Turn it on in Settings → Slack.",
                account.display_name
            ),
        )),
        _ => Ok(()),
    }
}

pub(crate) fn chat_for(
    state: &AppState,
    workspace: &str,
) -> Result<Arc<dyn ChatProvider>, AppError> {
    if state.demo {
        let slack = signed_in_account(state, workspace)?;
        if let Some(account) = &slack {
            ensure_enabled(state, account)?;
        }
        let domain = slack
            .as_ref()
            .and_then(|account| account.slack_workspace.clone())
            .unwrap_or_else(|| workspace.to_owned());
        let account = slack
            .or(crate::state::github_account(&state.store)?)
            .ok_or_else(|| AppError::new("unauthorized", "No demo account"))?;
        return Ok(Arc::new(DemoChat {
            account: account.id,
            workspace: domain,
        }));
    }
    let account = signed_in_account(state, workspace)?.ok_or_else(|| {
        let name = workspace_accounts(&state.store)
            .ok()
            .and_then(|accounts| {
                accounts
                    .into_iter()
                    .find(|account| account.is_slack_workspace(workspace))
            })
            .map_or_else(|| workspace.to_owned(), |account| account.display_name);
        AppError::new(
            "unauthorized",
            format!("Slack sign-in expired. Reconnect the {name} workspace in Settings."),
        )
    })?;
    ensure_enabled(state, &account)?;
    let mut chats = lock(&state.chats);
    if let Some(chat) = chats.get(&account.id.0) {
        return Ok(chat.clone());
    }
    let user_id = account
        .external_id
        .split_once(':')
        .map_or(account.external_id.as_str(), |(_, user)| user)
        .to_owned();
    let chat: Arc<dyn ChatProvider> = Arc::from(pr_nexus_providers::build_chat(
        ChatKind::Slack,
        account.id,
        ChatUser {
            id: user_id,
            name: account.login.clone(),
        },
        session_config(state, &account)?,
        state.vault.clone(),
    )?);
    chats.insert(account.id.0, chat.clone());
    Ok(chat)
}

/// How to reopen the MCP session of a signed-in account.
pub(crate) fn session_config(
    state: &AppState,
    account: &Account,
) -> Result<SessionConfig, AppError> {
    let client_id = settings::slack_client_id(&state.store)?.trim().to_owned();
    let client_secret = if client_id.is_empty() {
        None
    } else {
        state.vault.get(&slack_mcp::client_secret_key(&client_id))?
    };
    Ok(SessionConfig {
        mcp_url: settings::slack_mcp_url(&state.store)?,
        client_id,
        client_secret,
        redirect_uri: settings::slack_redirect_uri(&state.store)?,
        keychain_key: account.keychain_key.clone().unwrap_or_default(),
    })
}

/// Opens the authorize URL in the system browser. On Linux that is
/// `xdg-open`, which uses the desktop's default browser.
fn open_browser(app: &tauri::AppHandle, url: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if let Ok(mut child) = std::process::Command::new("xdg-open")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        // Reap the launcher so it does not linger as a zombie.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        return Ok(());
    }
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|err| err.to_string())
}

fn auth_error(err: SlackAuthError) -> AppError {
    let kind = match err {
        SlackAuthError::Cancelled => "cancelled",
        SlackAuthError::Timeout => "timeout",
        SlackAuthError::MissingClientId | SlackAuthError::InvalidRedirect(_) => "validation",
        SlackAuthError::PortInUse(_) => "port_in_use",
        SlackAuthError::Denied(_) => "denied",
        _ => "slack_auth",
    };
    AppError::new(kind, err.to_string())
}

/// Same as `From<CoreError>`, with Slack wording for rate limits.
pub(crate) fn slack_error(err: CoreError) -> AppError {
    match err {
        CoreError::Provider(ProviderError::RateLimited { reset_at, .. }) => AppError {
            kind: "rate_limited".into(),
            message: "Slack rate limit. Try again in a moment.".into(),
            retry_at: Some(reset_at.to_rfc3339()),
            sso_url: None,
        },
        other => other.into(),
    }
}

/// Before a Slack workspace is stored: the first Slack workspace of an
/// install that never saved MCP settings turns the "Slack sends"
/// category and every Slack send tool on (§10.1.1). Best effort: a failure here never fails the
/// sign-in, and the send tools keep their baseline defaults.
fn note_slack_added(state: &AppState, agents: Option<&crate::mcp::control::McpControl>) {
    if let Err(err) = crate::mcp::config::note_slack_workspace_added(state) {
        tracing::warn!(error = %err, "could not record the first Slack workspace for send tool defaults");
        return;
    }
    if let Some(agents) = agents {
        agents.reload_settings();
    }
}

/// Before a Slack workspace is stored: on the new-default
/// path, tick a workspace connected for the first time under "Workspaces
/// agents may read". Best effort, like [`note_slack_added`].
fn expose_slack_workspace(
    state: &AppState,
    agents: Option<&crate::mcp::control::McpControl>,
    team_id: &str,
) {
    if let Err(err) = crate::mcp::config::expose_new_slack_workspace(state, team_id) {
        tracing::warn!(error = %err, "could not tick the new Slack workspace for agents");
        return;
    }
    if let Some(agents) = agents {
        agents.reload_settings();
    }
}

fn demo_connect(state: &AppState) -> Result<SlackWorkspace, AppError> {
    let account = state.store.upsert_account(Account {
        id: AccountId(0),
        kind: AccountKind::Slack,
        display_name: "Acme (demo)".into(),
        host: "acme.slack.com".into(),
        external_id: "T0DEMO:U0DEMO".into(),
        slack_workspace: Some("acme".into()),
        login: "ada".into(),
        auth_mode: AuthMode::SlackMcpOauth,
        keychain_key: Some("slack:T0DEMO:U0DEMO".into()),
        created_at: Utc::now(),
    })?;
    Ok(workspace_dto(state, &account))
}

/// Demo mode: posts nothing, returns a made-up `acme` permalink.
struct DemoChat {
    account: AccountId,
    workspace: String,
}

impl ChatProvider for DemoChat {
    fn kind(&self) -> ChatKind {
        ChatKind::Slack
    }
    fn whoami(&self) -> Result<ChatUser, ProviderError> {
        Ok(ChatUser {
            id: "U0DEMO".into(),
            name: "ada".into(),
        })
    }
    fn list_channels(&self, _: Option<String>) -> Result<Page<ChatChannel>, ProviderError> {
        Err(ProviderError::Unsupported("demo".into()))
    }
    fn channel_info(&self, _: &str) -> Result<ChatChannel, ProviderError> {
        Err(ProviderError::Unsupported("demo".into()))
    }
    fn post(&self, message: &OutgoingMessage<'_>) -> Result<PostedMessage, ProviderError> {
        let now = Utc::now();
        let ts = format!("{}.{:06}", now.timestamp(), now.timestamp_subsec_micros());
        Ok(PostedMessage {
            channel_id: message.channel_id.to_owned(),
            permalink: Some(format!(
                "https://{}.slack.com/archives/{}/p{}",
                self.workspace,
                message.channel_id,
                ts.replace('.', "")
            )),
            thread_ts: message.thread_ts.map(str::to_owned),
            workspace: Some(self.workspace.clone()),
            ts,
        })
    }
    fn account_id(&self) -> AccountId {
        self.account
    }
    /// A made-up reply under the root, so the panel has something to show.
    fn read_thread(&self, _: &str, root_ts: &str, _: u32) -> Result<ThreadReplies, ProviderError> {
        let reply_ts = root_ts
            .split_once('.')
            .and_then(|(secs, _)| secs.parse::<i64>().ok())
            .map_or_else(
                || root_ts.to_owned(),
                |secs| format!("{}.000100", secs + 300),
            );
        Ok(ThreadReplies {
            messages: vec![
                ThreadMessage {
                    ts: root_ts.to_owned(),
                    user_id: Some("U0DEMO".into()),
                    author: None,
                    text: "Could someone please review this? (demo)".into(),
                    is_bot: false,
                },
                ThreadMessage {
                    ts: reply_ts,
                    user_id: Some("U0ACME0002".into()),
                    author: None,
                    text: "On it (demo reply)".into(),
                    is_bot: false,
                },
            ],
            has_more: false,
        })
    }
    fn user_name(&self, user_id: &str) -> Result<String, ProviderError> {
        Ok(if user_id == "U0DEMO" {
            "Ada Acme"
        } else {
            "Bob Acme"
        }
        .into())
    }
    fn search_messages(&self, _: &str, _: bool, _: u32) -> Result<Vec<SearchHit>, ProviderError> {
        Ok(Vec::new())
    }
    fn search_channels(&self, query: &str, _: u32) -> Result<Vec<ChatChannel>, ProviderError> {
        Ok(demo_matches(DEMO_CHANNELS, query)
            .map(|(id, name)| ChatChannel {
                id: id.into(),
                name: name.into(),
            })
            .collect())
    }
    fn search_users(&self, query: &str, _: u32) -> Result<Vec<ChatUser>, ProviderError> {
        Ok(demo_matches(DEMO_MEMBERS, query)
            .map(|(id, name)| ChatUser {
                id: id.into(),
                name: name.into(),
            })
            .collect())
    }
}

const DEMO_CHANNELS: &[(&str, &str)] = &[
    ("C0ACME0001", "team-reviews"),
    ("C0ACME0002", "frontend"),
    ("C0ACME0003", "platform"),
    ("C0ACME0004", "releases"),
];
const DEMO_MEMBERS: &[(&str, &str)] = &[
    ("U0ACME0002", "Grace Hopper"),
    ("U0ACME0003", "Linus Acme"),
    ("U0ACME0004", "Margaret Hamilton"),
];

fn demo_matches<'a>(
    items: &'a [(&'a str, &'a str)],
    query: &str,
) -> impl Iterator<Item = (&'a str, &'a str)> {
    let query = query.trim().to_lowercase();
    items
        .iter()
        .copied()
        .filter(move |(_, name)| name.to_lowercase().contains(&query))
}

/// How long a name written to `slack_channels_cache` is still a label.
const STORED_NAME_TTL: chrono::Duration = chrono::Duration::hours(24);

/// How long a name read from Slack is trusted before it is read again.
pub(crate) const NAME_TTL: std::time::Duration = std::time::Duration::from_secs(30 * 60);
/// How long a failed lookup is remembered, so an offline or expired
/// workspace isn't retried on every preview.
pub(crate) const MISS_TTL: std::time::Duration = std::time::Duration::from_secs(2 * 60);
/// Name lookups in flight at once (one Slack MCP read each).
pub(crate) const NAME_LOOKUPS: usize = 4;
/// Saved-grant checks in flight at once (startup and Refresh).
const TOKEN_CHECKS: usize = 4;

/// Whether a resolution may ask Slack or only reads caches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Names {
    /// Memory, else `slack_channels_cache` younger than a day. Never the network.
    Cached,
    /// Memory, else a stored name younger than [`NAME_TTL`], else one Slack read.
    Live,
}

fn name_key(workspace: &str, team_id: Option<&str>, channel_id: &str) -> Option<(String, String)> {
    if !(channel_id.starts_with('C') || channel_id.starts_with('G')) {
        return None;
    }
    let scope = team_id
        .filter(|team| !team.is_empty())
        .unwrap_or(workspace)
        .to_ascii_lowercase();
    Some((scope, channel_id.to_owned()))
}

/// The fresh cache entry for a channel: `Some(Some(name))` a known name,
/// `Some(None)` a recent failed lookup, `None` nothing fresh.
fn cached_name(state: &AppState, key: &(String, String)) -> Option<Option<String>> {
    let names = lock(&state.channel_names);
    let entry = names.get(key)?;
    let ttl = if entry.name.is_some() {
        NAME_TTL
    } else {
        MISS_TTL
    };
    (entry.at.elapsed() < ttl).then(|| entry.name.clone())
}

/// A row in `slack_channels_cache` that is still inside a day.
fn stored_channel(state: &AppState, key: &(String, String)) -> Option<SlackChannel> {
    let row = state
        .store
        .get_slack_channel(key.0.clone(), key.1.clone())
        .ok()
        .flatten()?;
    let age = Utc::now().signed_duration_since(row.fetched_at);
    (age >= chrono::Duration::zero() && age < STORED_NAME_TTL).then_some(row)
}

fn stored_is_fresh(row: &SlackChannel) -> bool {
    Utc::now().signed_duration_since(row.fetched_at)
        < chrono::Duration::from_std(NAME_TTL).unwrap_or(chrono::Duration::minutes(30))
}

fn remember_name(state: &AppState, key: (String, String), name: Option<String>) {
    if let Some(name) = name.clone() {
        let _ = state.store.upsert_slack_channel(SlackChannel {
            slack_workspace: key.0.clone(),
            channel_id: key.1.clone(),
            name,
            is_private: false,
            is_archived: false,
            is_member: false,
            fetched_at: Utc::now(),
        });
    }
    lock(&state.channel_names).insert(
        key,
        crate::state::NameEntry {
            name,
            at: std::time::Instant::now(),
        },
    );
}

/// The channel's current name, read from Slack by its id and cached for
/// the session ([`NAME_TTL`], failures [`MISS_TTL`]) and for a day in
/// `slack_channels_cache`. `None` when the lookup fails, the app is
/// offline, or Slack gives no name; callers then keep the stored name.
/// A failed lookup does not replace a good row in the table.
pub(crate) fn channel_name(
    state: &AppState,
    chats: &dyn review::ChatSource,
    workspace: &str,
    team_id: Option<&str>,
    channel_id: &str,
) -> Option<String> {
    let key = name_key(workspace, team_id, channel_id)?;
    if let Some(hit) = cached_name(state, &key) {
        return hit;
    }
    if let Some(row) = stored_channel(state, &key)
        && stored_is_fresh(&row)
    {
        let name = row.name;
        remember_name(state, key, Some(name.clone()));
        return Some(name);
    }
    let route = team_id.filter(|team| !team.is_empty()).unwrap_or(workspace);
    let started = std::time::Instant::now();
    let name = chats
        .chat(state, route)
        .ok()
        .and_then(|chat| chat.channel_info(channel_id).ok())
        .and_then(|info| {
            let name = info.name.trim().trim_start_matches('#').to_owned();
            (!name.is_empty() && name != channel_id && info.id == channel_id).then_some(name)
        });
    tracing::debug!(
        channel = channel_id,
        found = name.is_some(),
        ms = started.elapsed().as_millis() as u64,
        "slack channel name lookup"
    );
    if name.is_some() {
        remember_name(state, key, name.clone());
    } else {
        lock(&state.channel_names).insert(
            key,
            crate::state::NameEntry {
                name: None,
                at: std::time::Instant::now(),
            },
        );
    }
    name
}

/// `target` with its channel name read from the id (see [`channel_name`]).
pub(crate) fn resolve_target(
    state: &AppState,
    chats: &dyn review::ChatSource,
    target: ReviewTarget,
) -> ReviewTarget {
    resolve_targets(state, chats, vec![target], Names::Live)
        .pop()
        .expect("one target in, one out")
}

/// `targets` with their names read from their ids. Each distinct channel
/// not in the cache is read once, at most [`NAME_LOOKUPS`] at a time; with
/// [`Names::Cached`] nothing is read and unknown names stay as stored.
pub(crate) fn resolve_targets(
    state: &AppState,
    chats: &dyn review::ChatSource,
    mut targets: Vec<ReviewTarget>,
    names: Names,
) -> Vec<ReviewTarget> {
    let key = |target: &ReviewTarget| {
        name_key(
            &target.workspace,
            target.team_id.as_deref(),
            &target.channel_id,
        )
    };
    if names == Names::Live {
        let mut seen = std::collections::BTreeSet::new();
        let missing: Vec<&ReviewTarget> = targets
            .iter()
            .filter(|target| {
                key(target).is_some_and(|k| cached_name(state, &k).is_none() && seen.insert(k))
            })
            .collect();
        crate::parallel::bounded_map(&missing, NAME_LOOKUPS, |target| {
            channel_name(
                state,
                chats,
                &target.workspace,
                target.team_id.as_deref(),
                &target.channel_id,
            )
        });
    }
    for target in &mut targets {
        let Some(k) = key(target) else {
            continue;
        };
        if let Some(Some(name)) = cached_name(state, &k) {
            target.channel_name = name;
            continue;
        }
        if cached_name(state, &k).is_some() {
            continue;
        }
        if let Some(row) = stored_channel(state, &k) {
            target.channel_name = row.name.clone();
            if stored_is_fresh(&row) {
                remember_name(state, k, Some(row.name));
            }
        }
    }
    targets
}

/// Some target's name is neither cached nor known to be unknown: a live
/// resolution could still change it.
pub(crate) fn names_pending(state: &AppState, targets: &[ReviewTarget]) -> bool {
    targets.iter().any(|target| {
        name_key(
            &target.workspace,
            target.team_id.as_deref(),
            &target.channel_id,
        )
        .is_some_and(|k| cached_name(state, &k).is_none())
    })
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_nexus_core::domain::{ReviewMessage, ReviewMessageKind, ReviewMessageOrigin};

    fn target(workspace: &str, id: &str, name: &str) -> ReviewTarget {
        ReviewTarget {
            workspace_name: String::new(),
            team_id: None,
            workspace: workspace.into(),
            channel_id: id.into(),
            channel_name: name.into(),
        }
    }

    #[test]
    fn manual_targets_are_normalized_and_checked() {
        let ok = validate_target(target(" Acme ", "c0123456789", "#team-reviews")).unwrap();
        assert_eq!(ok, target("acme", "C0123456789", "team-reviews"));
        let unnamed = validate_target(target("acme", "C0123456789", " ")).unwrap();
        assert_eq!(unnamed.channel_name, "C0123456789");
        assert!(validate_target(target("acme", "team-reviews", "")).is_err());
        let dm = validate_target(target("acme", " d0123456789 ", "")).unwrap();
        assert_eq!(dm, target("acme", "D0123456789", "D0123456789"));
        let member = validate_target(target("acme", "u0123456789", "@Grace Hopper")).unwrap();
        assert_eq!(member, target("acme", "U0123456789", "Grace Hopper"));
        assert!(validate_target(target("acme", "X0123456789", "")).is_err());
        assert!(validate_target(target("acme", "D012", "")).is_err());
        // No workspace: routing picks the first enabled one that sees it.
        assert!(validate_target(target("", "C0123456789", "")).is_ok());
        let mut bad_team = target("acme", "C0123456789", "");
        bad_team.team_id = Some("acme".into());
        assert!(validate_target(bad_team).is_err());
        let mut team = target("acme", "C0123456789", "");
        team.team_id = Some(" t0acme0001 ".into());
        assert_eq!(
            validate_target(team).unwrap().team_id.as_deref(),
            Some("T0ACME0001")
        );
    }

    #[test]
    fn picker_prefix_picks_the_kind() {
        assert_eq!(target_query("#front"), (true, false, "front"));
        assert_eq!(target_query(" @ grace "), (false, true, "grace"));
        assert_eq!(target_query("plat"), (true, true, "plat"));
        assert_eq!(target_query("#"), (true, false, ""));
    }

    /// Channel search works, people search lacks its scope.
    struct HalfChat;

    impl ChatProvider for HalfChat {
        fn kind(&self) -> ChatKind {
            ChatKind::Slack
        }
        fn whoami(&self) -> Result<ChatUser, ProviderError> {
            Err(ProviderError::Unsupported("test".into()))
        }
        fn list_channels(&self, _: Option<String>) -> Result<Page<ChatChannel>, ProviderError> {
            Err(ProviderError::Unsupported("test".into()))
        }
        fn channel_info(&self, _: &str) -> Result<ChatChannel, ProviderError> {
            Err(ProviderError::Unsupported("test".into()))
        }
        fn post(&self, _: &OutgoingMessage<'_>) -> Result<PostedMessage, ProviderError> {
            Err(ProviderError::Unsupported("test".into()))
        }
        fn account_id(&self) -> AccountId {
            AccountId(1)
        }
        fn search_channels(&self, query: &str, _: u32) -> Result<Vec<ChatChannel>, ProviderError> {
            Ok(vec![ChatChannel {
                id: "C0ACME0001".into(),
                name: format!("{query}-reviews"),
            }])
        }
        fn search_users(&self, _: &str, _: u32) -> Result<Vec<ChatUser>, ProviderError> {
            Err(ProviderError::Forbidden("missing_scope".into()))
        }
    }

    #[test]
    fn search_keeps_what_worked_and_reports_a_lone_failure() {
        let both = search_targets(&HalfChat, &target("acme", "", ""), "team", true, true).unwrap();
        assert_eq!(both.len(), 1);
        assert_eq!(both[0].kind, "channel");
        assert_eq!(both[0].target, target("acme", "C0ACME0001", "team-reviews"));
        assert!(search_targets(&HalfChat, &target("acme", "", ""), "grace", false, true).is_err());
    }

    fn ws(id: i64, team: &str, domain: &str, name: &str, enabled: bool) -> Workspace {
        Workspace {
            account: Account {
                id: AccountId(id),
                kind: AccountKind::Slack,
                display_name: name.into(),
                host: format!("{domain}.slack.com"),
                external_id: format!("{team}:U0ALICE"),
                slack_workspace: Some(domain.into()),
                login: "alice".into(),
                auth_mode: AuthMode::SlackMcpOauth,
                keychain_key: None,
                created_at: Utc::now(),
            },
            team_id: team.into(),
            enabled,
        }
    }

    #[test]
    fn search_merges_every_workspace_dedupes_and_labels() {
        let labs = ws(1, "T0LABS0001", "acme", "acme-labs", true);
        let main = ws(2, "T0ACME0001", "acme-xyz", "acme", true);
        let demo: Arc<dyn ChatProvider> = Arc::new(DemoChat {
            account: AccountId(2),
            workspace: "acme-xyz".into(),
        });
        let mut asked = Vec::new();
        let found = search_all(&[labs.clone(), main.clone()], "team", true, false, |ws| {
            asked.push(ws.team_id.clone());
            if ws.team_id == "T0LABS0001" {
                Ok(Arc::new(HalfChat) as Arc<dyn ChatProvider>)
            } else {
                Ok(demo.clone())
            }
        })
        .unwrap();
        assert_eq!(asked, ["T0LABS0001", "T0ACME0001"]);
        let first = &found[0].target;
        assert_eq!(first.channel_id, "C0ACME0001");
        assert_eq!(
            first.workspace_name, "acme-labs",
            "first workspace wins a duplicate"
        );
        assert_eq!(first.team_id.as_deref(), Some("T0LABS0001"));
        let ids: Vec<&str> = found
            .iter()
            .map(|hit| hit.target.channel_id.as_str())
            .collect();
        let mut unique = ids.clone();
        unique.dedup();
        assert_eq!(ids.len(), unique.len());
        assert!(
            found
                .iter()
                .skip(1)
                .all(|hit| hit.target.workspace_name == "acme")
        );
    }

    #[test]
    fn search_fails_only_when_no_workspace_answers() {
        let labs = ws(1, "T0LABS0001", "acme", "acme-labs", true);
        let main = ws(2, "T0ACME0001", "acme-xyz", "acme", true);
        let found = search_all(&[labs.clone(), main.clone()], "team", true, false, |ws| {
            if ws.team_id == "T0LABS0001" {
                Err(AppError::new("unauthorized", "expired"))
            } else {
                Ok(Arc::new(HalfChat) as Arc<dyn ChatProvider>)
            }
        })
        .unwrap();
        assert_eq!(found[0].target.workspace_name, "acme");
        assert!(
            search_all(&[labs], "team", true, false, |_| Err(AppError::new(
                "unauthorized",
                "x"
            )))
            .is_err()
        );
        assert!(search_all(&[], "team", true, false, |_| unreachable!()).is_err());
    }

    #[test]
    fn labels_name_the_team_not_the_link_host() {
        let all = [
            ws(1, "T0LABS0001", "acme", "acme-labs", true),
            ws(2, "T0ACME0001", "acme-xyz", "acme", false),
        ];
        let mut pinned = target("acme", "C1", "a");
        pinned.team_id = Some("T0ACME0001".into());
        assert_eq!(labeled(&all, pinned).workspace_name, "acme");
        assert_eq!(
            labeled(&all, target("acme", "C1", "a")).workspace_name,
            "acme-labs"
        );
        assert_eq!(
            labeled(&all, target("gone", "C1", "a")).workspace_name,
            "gone"
        );
    }

    #[test]
    fn demo_search_matches_by_name() {
        let demo = DemoChat {
            account: AccountId(1),
            workspace: "acme".into(),
        };
        let people = search_targets(&demo, &target("acme", "", ""), "grace", false, true).unwrap();
        assert_eq!(people[0].kind, "member");
        assert_eq!(people[0].target.channel_id, "U0ACME0002");
        assert!(
            search_targets(
                &demo,
                &target("acme", "", ""),
                "nothing-matches",
                true,
                true
            )
            .unwrap()
            .is_empty()
        );
    }

    #[test]
    fn choices_merge_teams_per_channel_and_keep_requests_first() {
        let mut choices = Vec::new();
        push_choice(&mut choices, target("acme", "C1", "a"), None, "request");
        push_choice(
            &mut choices,
            target("acme", "C2", "b"),
            Some(&"acme/web".into()),
            "mapping",
        );
        push_choice(
            &mut choices,
            target("acme", "C1", "a"),
            Some(&"acme/api".into()),
            "mapping",
        );
        push_choice(
            &mut choices,
            target("acme", "C2", "b"),
            Some(&"acme/ui".into()),
            "mapping",
        );
        assert_eq!(choices.len(), 2);
        assert_eq!(choices[0].source, "request");
        assert_eq!(choices[0].teams, vec!["acme/api".to_owned()]);
        assert_eq!(
            choices[1].teams,
            vec!["acme/web".to_owned(), "acme/ui".to_owned()]
        );
    }

    #[test]
    fn demo_chat_returns_a_parseable_permalink() {
        let chat = DemoChat {
            account: AccountId(1),
            workspace: "acme".into(),
        };
        let posted = chat
            .post(&OutgoingMessage {
                channel_id: "C0123456789",
                text: "hi",
                thread_ts: None,
                reply_broadcast: false,
                unfurl_app_links: true,
            })
            .unwrap();
        let link =
            pr_nexus_core::review::permalink::parse(posted.permalink.as_deref().unwrap()).unwrap();
        assert_eq!(link.ts, posted.ts);
        assert_eq!(link.workspace, "acme");
    }

    fn grant(token: &str) -> String {
        serde_json::json!({
            "client_id": "111.222",
            "token_response": {
                "access_token": token,
                "token_type": "user",
                "refresh_token": "xoxe-1-refresh",
            }
        })
        .to_string()
    }

    fn slack_account(name: &str, domain: &str, team: &str, user: &str) -> Account {
        Account {
            id: AccountId(0),
            kind: AccountKind::Slack,
            display_name: name.into(),
            host: format!("{domain}.slack.com"),
            external_id: format!("{team}:{user}"),
            slack_workspace: Some(domain.into()),
            login: "ada".into(),
            auth_mode: AuthMode::SlackMcpOauth,
            keychain_key: Some(slack_mcp::token_key(team, user)),
            created_at: Utc::now(),
        }
    }

    fn bearer(headers: &axum::http::HeaderMap) -> String {
        headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .unwrap_or("")
            .to_owned()
    }

    #[derive(Clone)]
    struct ApiHits(std::sync::Arc<std::sync::atomic::AtomicUsize>);

    async fn fake_auth_test(
        axum::extract::State(hits): axum::extract::State<ApiHits>,
        headers: axum::http::HeaderMap,
    ) -> impl axum::response::IntoResponse {
        hits.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let body = match bearer(&headers).as_str() {
            // This team's id, with the other workspace's host.
            "xoxp-acme" => serde_json::json!({
                "ok": true,
                "url": "https://acme-labs.slack.com/",
                "team": "Acme",
                "user": "ada",
                "team_id": "T0ACME0001",
                "user_id": "U0ADA",
            }),
            "xoxp-labs" => serde_json::json!({
                "ok": true,
                "url": "https://acme.slack.com/",
                "team": "Acme Labs",
                "user": "ada",
                "team_id": "T0LABS0001",
                "user_id": "U0ADA",
            }),
            _ => serde_json::json!({"ok": false, "error": "invalid_auth"}),
        };
        (
            axum::http::StatusCode::OK,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            body.to_string(),
        )
    }

    async fn fake_team_info(headers: axum::http::HeaderMap) -> impl axum::response::IntoResponse {
        let body = match bearer(&headers).as_str() {
            "xoxp-acme" => serde_json::json!({
                "ok": true,
                "team": {"id": "T0ACME0001", "name": "Acme", "domain": "acme"},
            }),
            "xoxp-labs" => serde_json::json!({
                "ok": true,
                "team": {"id": "T0LABS0001", "name": "Acme Labs", "domain": "acme-labs"},
            }),
            _ => serde_json::json!({"ok": false, "error": "invalid_auth"}),
        };
        (
            axum::http::StatusCode::OK,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            body.to_string(),
        )
    }

    async fn slack_api() -> (String, ApiHits) {
        let hits = ApiHits(std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)));
        let router = axum::Router::new()
            .route("/auth.test", axum::routing::post(fake_auth_test))
            .route("/team.info", axum::routing::post(fake_team_info))
            .with_state(hits.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        (format!("http://127.0.0.1:{port}"), hits)
    }

    #[tokio::test]
    async fn refresh_bypasses_a_stale_cache_and_keeps_each_domain_on_its_team() {
        let (base, hits) = slack_api().await;
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("test.db"), false);
        let acme = state
            .store
            .upsert_account(slack_account("Acme", "acme-labs", "T0ACME0001", "U0ADA"))
            .unwrap();
        let labs = state
            .store
            .upsert_account(slack_account("Acme Labs", "acme", "T0LABS0001", "U0ADA"))
            .unwrap();
        let dead = state
            .store
            .upsert_account(slack_account(
                "Acme Archive",
                "archive",
                "T0DEAD0001",
                "U0ADA",
            ))
            .unwrap();
        let missing = state
            .store
            .upsert_account(slack_account(
                "Acme Missing",
                "missing",
                "T0MISS0001",
                "U0ADA",
            ))
            .unwrap();
        state
            .vault
            .set(acme.keychain_key.as_deref().unwrap(), &grant("xoxp-acme"))
            .unwrap();
        state
            .vault
            .set(labs.keychain_key.as_deref().unwrap(), &grant("xoxp-labs"))
            .unwrap();
        state
            .vault
            .set(dead.keychain_key.as_deref().unwrap(), &grant("xoxp-dead"))
            .unwrap();
        let stale = Utc::now() - chrono::Duration::hours(1);
        for id in [acme.id.0, labs.id.0, dead.id.0, missing.id.0] {
            lock(&state.slack_tokens).insert(
                id,
                SlackTokenCheck {
                    state: TokenState::Valid,
                    checked_at: stale,
                    error: String::new(),
                },
            );
        }

        let skipped = refresh_grants(&state, &base, None, false).await.unwrap();
        assert_eq!(hits.0.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(
            skipped.iter().find(|ws| ws.id == acme.id.0).unwrap().domain,
            "acme-labs"
        );

        let one = refresh_grants(&state, &base, Some(acme.id.0), true)
            .await
            .unwrap();
        assert_eq!(hits.0.load(std::sync::atomic::Ordering::SeqCst), 1);
        let fixed = one.iter().find(|ws| ws.id == acme.id.0).unwrap();
        assert_eq!(fixed.team_name, "Acme");
        assert_eq!(fixed.domain, "acme");
        assert_eq!(fixed.user_name, "ada");
        assert_eq!(fixed.check, "connected");
        let untouched = one.iter().find(|ws| ws.id == labs.id.0).unwrap();
        assert_eq!(untouched.team_name, "Acme Labs");
        assert_eq!(untouched.domain, "acme");
        let stored = state.store.list_accounts().unwrap();
        assert!(
            stored.iter().any(|account| {
                account.id == acme.id && account.external_id == "T0ACME0001:U0ADA"
            })
        );
        assert!(stored.iter().any(|account| {
            account.id == labs.id
                && account.external_id == "T0LABS0001:U0ADA"
                && account.display_name == "Acme Labs"
                && account.slack_workspace.as_deref() == Some("acme")
        }));

        let all = refresh_grants(&state, &base, None, true).await.unwrap();
        assert_eq!(hits.0.load(std::sync::atomic::Ordering::SeqCst), 4);
        let labs_row = all.iter().find(|ws| ws.id == labs.id.0).unwrap();
        assert_eq!(labs_row.team_name, "Acme Labs");
        assert_eq!(labs_row.domain, "acme-labs");
        assert_eq!(labs_row.check, "connected");
        let dead_row = all.iter().find(|ws| ws.id == dead.id.0).unwrap();
        assert_eq!(dead_row.team_name, "Acme Archive");
        assert_eq!(dead_row.domain, "archive");
        assert_eq!(dead_row.check, "expired");
        assert!(dead_row.needs_sign_in);
        assert!(!dead_row.signed_in);
        assert_eq!(
            lock(&state.slack_tokens).get(&dead.id.0).unwrap().state,
            TokenState::Rejected
        );
        let missing_row = all.iter().find(|ws| ws.id == missing.id.0).unwrap();
        assert_eq!(missing_row.check, "missing");
        assert!(missing_row.needs_sign_in);
        assert!(
            lock(&state.slack_tokens)
                .get(&acme.id.0)
                .unwrap()
                .checked_at
                > stale
        );
        let err = refresh_grants(&state, &base, Some(999), true)
            .await
            .unwrap_err();
        assert_eq!(err.kind, "not_found");
    }

    #[tokio::test]
    async fn a_removed_workspace_kept_for_history_reads_signed_out() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("test.db"), false);
        let account = state
            .store
            .upsert_account(slack_account("Acme", "acme", "T0ACME0001", "U0ADA"))
            .unwrap();
        state
            .vault
            .set(
                account.keychain_key.as_deref().unwrap(),
                &grant("xoxp-acme"),
            )
            .unwrap();
        record_check(&state, account.id.0, TokenState::Valid, "");
        // A posted message keeps the row (its links stay in history).
        state
            .store
            .insert_review_message(ReviewMessage {
                id: 0,
                slack_account_id: account.id,
                channel_id: "C0123456789".into(),
                channel_name: "team-reviews".into(),
                ts: "1.0".into(),
                thread_root_ts: None,
                kind: ReviewMessageKind::Request,
                origin: ReviewMessageOrigin::Posted,
                permalink: None,
                text: "review".into(),
                batch_id: None,
                posted_at: Utc::now(),
            })
            .unwrap();
        remove_workspace(&state, account.id.0).unwrap();
        let list = refresh_grants(&state, "http://127.0.0.1:1", None, true)
            .await
            .unwrap();
        let row = list.iter().find(|ws| ws.id == account.id.0).unwrap();
        assert!(!row.signed_in);
        assert_ne!(row.check, "connected");
    }

    #[tokio::test]
    async fn refresh_records_a_network_failure_without_the_token() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("test.db"), false);
        let account = state
            .store
            .upsert_account(slack_account("Acme", "acme", "T0ACME0001", "U0ADA"))
            .unwrap();
        state
            .vault
            .set(
                account.keychain_key.as_deref().unwrap(),
                &grant("xoxp-acme"),
            )
            .unwrap();
        let list = refresh_grants(&state, "http://127.0.0.1:1", Some(account.id.0), true)
            .await
            .unwrap();
        let row = list.iter().find(|ws| ws.id == account.id.0).unwrap();
        assert_eq!(row.check, "failed");
        assert_eq!(row.team_name, "Acme");
        assert_eq!(row.domain, "acme");
        assert!(row.signed_in);
        assert!(!row.check_error.is_empty());
        assert!(!row.check_error.to_ascii_lowercase().contains("xox"));
        assert!(!row.check_error.to_ascii_lowercase().contains("bearer"));
        assert_eq!(
            lock(&state.slack_tokens).get(&account.id.0).unwrap().state,
            TokenState::Unknown
        );
    }

    #[tokio::test]
    async fn demo_refresh_does_not_call_slack() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("test.db"), true);
        let account = state
            .store
            .upsert_account(slack_account("Acme", "acme", "T0ACME0001", "U0ADA"))
            .unwrap();
        let list = refresh_grants(&state, "http://127.0.0.1:1", None, true)
            .await
            .unwrap();
        let row = list.iter().find(|ws| ws.id == account.id.0).unwrap();
        assert_eq!(row.check, "connected");
        assert!(row.signed_in);
        assert!(row.checked_at.is_some());
    }

    #[derive(Clone)]
    struct PaceHits {
        inflight: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        peak: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        opened: std::sync::Arc<std::sync::atomic::AtomicBool>,
        timed_out: std::sync::Arc<std::sync::atomic::AtomicBool>,
        release_at: usize,
    }

    async fn paced_auth_test(
        axum::extract::State(hits): axum::extract::State<PaceHits>,
        headers: axum::http::HeaderMap,
    ) -> impl axum::response::IntoResponse {
        let now = hits
            .inflight
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        hits.peak
            .fetch_max(now, std::sync::atomic::Ordering::SeqCst);
        if hits.release_at > 1 && !hits.opened.load(std::sync::atomic::Ordering::SeqCst) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                let current = hits.inflight.load(std::sync::atomic::Ordering::SeqCst);
                if current >= hits.release_at
                    || hits.opened.load(std::sync::atomic::Ordering::SeqCst)
                {
                    hits.opened.store(true, std::sync::atomic::Ordering::SeqCst);
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    hits.opened.store(true, std::sync::atomic::Ordering::SeqCst);
                    hits.timed_out
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        }
        hits.inflight
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        let team = bearer(&headers)
            .rsplit('-')
            .next()
            .unwrap_or("1")
            .to_owned();
        let body = serde_json::json!({
            "ok": true,
            "url": "https://acme.slack.com/",
            "team": "Acme",
            "user": "ada",
            "team_id": format!("T0PACE000{team}"),
            "user_id": "U0ADA",
        });
        (
            axum::http::StatusCode::OK,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            body.to_string(),
        )
    }

    async fn paced_team_info() -> impl axum::response::IntoResponse {
        (
            axum::http::StatusCode::OK,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            serde_json::json!({"ok": false, "error": "missing_scope"}).to_string(),
        )
    }

    /// Startup checks for several accounts overlap. Each `auth.test` waits
    /// until every probe is in flight.
    #[tokio::test]
    async fn refresh_probes_accounts_together() {
        let hits = PaceHits {
            inflight: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            peak: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            opened: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            timed_out: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            release_at: TOKEN_CHECKS,
        };
        let router = axum::Router::new()
            .route("/auth.test", axum::routing::post(paced_auth_test))
            .route("/team.info", axum::routing::post(paced_team_info))
            .with_state(hits.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        let base = format!("http://127.0.0.1:{port}");

        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("test.db"), false);
        for n in 1..=TOKEN_CHECKS {
            let account = state
                .store
                .upsert_account(slack_account(
                    "Acme",
                    "acme",
                    &format!("T0PACE000{n}"),
                    "U0ADA",
                ))
                .unwrap();
            state
                .vault
                .set(
                    account.keychain_key.as_deref().unwrap(),
                    &grant(&format!("xoxp-pace-{n}")),
                )
                .unwrap();
        }

        let list = refresh_grants(&state, &base, None, true).await.unwrap();
        let peak = hits.peak.load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            list.iter().all(|row| row.check == "connected"),
            "every probe was accepted: {list:?}"
        );
        assert!(
            !hits.timed_out.load(std::sync::atomic::Ordering::SeqCst),
            "probes never overlapped"
        );
        assert_eq!(peak, TOKEN_CHECKS, "probes overlapped, peak {peak}");
    }

    struct CountingChat {
        calls: std::sync::Arc<std::sync::atomic::AtomicU32>,
        name: String,
    }

    impl ChatProvider for CountingChat {
        fn kind(&self) -> ChatKind {
            ChatKind::Slack
        }
        fn whoami(&self) -> Result<ChatUser, ProviderError> {
            Err(ProviderError::Unsupported("test".into()))
        }
        fn list_channels(&self, _: Option<String>) -> Result<Page<ChatChannel>, ProviderError> {
            Err(ProviderError::Unsupported("test".into()))
        }
        fn channel_info(&self, id: &str) -> Result<ChatChannel, ProviderError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(ChatChannel {
                id: id.to_owned(),
                name: self.name.clone(),
            })
        }
        fn post(&self, _: &OutgoingMessage<'_>) -> Result<PostedMessage, ProviderError> {
            Err(ProviderError::Unsupported("test".into()))
        }
        fn account_id(&self) -> AccountId {
            AccountId(1)
        }
    }

    struct CountingSource {
        calls: std::sync::Arc<std::sync::atomic::AtomicU32>,
        name: String,
    }

    impl review::ChatSource for CountingSource {
        fn chat(
            &self,
            _: &AppState,
            _: &str,
        ) -> Result<std::sync::Arc<dyn ChatProvider>, AppError> {
            Ok(std::sync::Arc::new(CountingChat {
                calls: self.calls.clone(),
                name: self.name.clone(),
            }))
        }
    }

    fn channel_row(name: &str, fetched_at: chrono::DateTime<Utc>) -> SlackChannel {
        SlackChannel {
            slack_workspace: "t0acme0001".into(),
            channel_id: "C0ACME0001".into(),
            name: name.into(),
            is_private: false,
            is_archived: false,
            is_member: false,
            fetched_at,
        }
    }

    #[test]
    fn cached_names_skip_slack_and_the_table_honors_its_ttl() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("test.db"), false);
        state
            .store
            .upsert_slack_channel(channel_row("reviews", Utc::now()))
            .unwrap();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let chats = CountingSource {
            calls: calls.clone(),
            name: "live-name".into(),
        };
        let mut row = target("acme", "C0ACME0001", "stored");
        row.team_id = Some("T0ACME0001".into());

        let resolved = resolve_targets(&state, &chats, vec![row.clone()], Names::Cached);
        assert_eq!(resolved[0].channel_name, "reviews");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);

        let resolved = resolve_targets(&state, &chats, vec![row.clone()], Names::Live);
        assert_eq!(resolved[0].channel_name, "reviews");
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "a name stored under 30 minutes is not read again"
        );

        state
            .store
            .upsert_slack_channel(channel_row(
                "reviews",
                Utc::now() - chrono::Duration::hours(2),
            ))
            .unwrap();
        lock(&state.channel_names).clear();
        let resolved = resolve_targets(&state, &chats, vec![row.clone()], Names::Cached);
        assert_eq!(resolved[0].channel_name, "reviews");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);

        let resolved = resolve_targets(&state, &chats, vec![row.clone()], Names::Live);
        assert_eq!(resolved[0].channel_name, "live-name");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let saved = state
            .store
            .get_slack_channel("t0acme0001".into(), "C0ACME0001".into())
            .unwrap()
            .unwrap();
        assert_eq!(saved.name, "live-name");

        state
            .store
            .upsert_slack_channel(channel_row(
                "stale",
                Utc::now() - chrono::Duration::hours(25),
            ))
            .unwrap();
        lock(&state.channel_names).clear();
        let resolved = resolve_targets(&state, &chats, vec![row], Names::Cached);
        assert_eq!(resolved[0].channel_name, "stored");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// Two overlapping grant checks share one `auth.test`. The second waits.
    #[tokio::test]
    async fn concurrent_token_checks_probe_slack_once() {
        #[derive(Clone)]
        struct Hold {
            hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
            release: tokio::sync::watch::Receiver<bool>,
        }
        async fn held_auth(
            axum::extract::State(hold): axum::extract::State<Hold>,
        ) -> impl axum::response::IntoResponse {
            hold.hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut release = hold.release.clone();
            while !*release.borrow() {
                if release.changed().await.is_err() {
                    break;
                }
            }
            (
                axum::http::StatusCode::OK,
                [(axum::http::header::CONTENT_TYPE, "application/json")],
                serde_json::json!({
                    "ok": true,
                    "url": "https://acme.slack.com/",
                    "team": "Acme",
                    "user": "ada",
                    "team_id": "T0ACME0001",
                    "user_id": "U0ADA",
                })
                .to_string(),
            )
        }
        async fn team_info() -> impl axum::response::IntoResponse {
            (
                axum::http::StatusCode::OK,
                [(axum::http::header::CONTENT_TYPE, "application/json")],
                serde_json::json!({
                    "ok": true,
                    "team": {"id": "T0ACME0001", "name": "Acme", "domain": "acme"},
                })
                .to_string(),
            )
        }

        let (sender, release) = tokio::sync::watch::channel(false);
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let router = axum::Router::new()
            .route("/auth.test", axum::routing::post(held_auth))
            .route("/team.info", axum::routing::post(team_info))
            .with_state(Hold {
                hits: hits.clone(),
                release,
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        let base = format!("http://127.0.0.1:{port}");

        let dir = tempfile::tempdir().unwrap();
        let state = std::sync::Arc::new(AppState::for_tests(&dir.path().join("test.db"), false));
        let account = state
            .store
            .upsert_account(slack_account("Acme", "acme", "T0ACME0001", "U0ADA"))
            .unwrap();
        state
            .vault
            .set(
                account.keychain_key.as_deref().unwrap(),
                &grant("xoxp-acme"),
            )
            .unwrap();

        let first = std::sync::Arc::clone(&state);
        let base_a = base.clone();
        let started = tokio::spawn(async move {
            let _ = refresh_grants(&first, &base_a, None, false).await;
        });
        let mut spins = 0;
        while hits.load(std::sync::atomic::Ordering::SeqCst) < 1 {
            spins += 1;
            assert!(spins < 100_000, "auth.test did not start");
            tokio::task::yield_now().await;
        }
        assert_eq!(
            state.token_probes.load(std::sync::atomic::Ordering::SeqCst),
            1
        );

        let second = std::sync::Arc::clone(&state);
        let base_b = base.clone();
        let overlapped = tokio::spawn(async move {
            let _ = refresh_grants(&second, &base_b, None, false).await;
        });
        spins = 0;
        while state
            .token_validations
            .load(std::sync::atomic::Ordering::SeqCst)
            < 2
        {
            spins += 1;
            assert!(spins < 100_000, "the second check did not start");
            tokio::task::yield_now().await;
        }
        let mut spins = 0;
        while state.token_probes.load(std::sync::atomic::Ordering::SeqCst) == 1 && spins < 64 {
            tokio::task::yield_now().await;
            spins += 1;
        }
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the waiting check does not call auth.test"
        );
        assert_eq!(
            state.token_probes.load(std::sync::atomic::Ordering::SeqCst),
            1
        );

        sender.send(true).unwrap();
        started.await.unwrap();
        overlapped.await.unwrap();
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            state.token_probes.load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        let row = workspace_list(&state).unwrap();
        assert_eq!(row[0].check, "connected");
        assert!(row[0].signed_in);
    }
}

/// Asks a reviewer whose review was dismissed to look again, in a Slack DM
/// to `target` (a member picked in the dialog). See
/// [`review::send_rereview`].
#[tauri::command]
pub async fn send_rereview_dm(
    app: Shared<'_>,
    pr_id: i64,
    login: String,
    target: ReviewTarget,
    text: String,
) -> Result<review::RereviewSent, AppError> {
    let state = app.inner().clone();
    blocking::run(move || {
        review::send_rereview(&state, &review::LiveChats, pr_id, &login, target, &text)
    })
    .await
}

/// The Slack members saved for a GitHub login, newest first (§7.15).
#[tauri::command]
pub async fn slack_people(
    app: Shared<'_>,
    login: String,
) -> Result<Vec<pr_nexus_core::store::SlackPerson>, AppError> {
    let state = app.inner().clone();
    blocking::run(move || Ok(state.store.slack_people(&login)?)).await
}

/// Forgets the member saved for a GitHub login in one workspace.
#[tauri::command]
pub async fn forget_slack_person(
    app: Shared<'_>,
    login: String,
    team_id: String,
) -> Result<(), AppError> {
    let state = app.inner().clone();
    blocking::run(move || Ok(state.store.forget_slack_person(&login, &team_id)?)).await
}
