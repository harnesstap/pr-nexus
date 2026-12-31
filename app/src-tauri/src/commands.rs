use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::Utc;
use pr_nexus_core::attention::{AttentionFlags, PrActivity};
use pr_nexus_core::domain::{
    Account, AccountId, AccountKind, AuthMode, LinkSource, PrId, PrState, PullRequest,
    RequestedReviewer, Reviewer, ViewState,
};
use pr_nexus_core::mapping::{self, ImportMode};
use pr_nexus_core::onboarding::{self, OnboardingState};
use pr_nexus_core::overview::{self, MergeMethod, PrOverview};
use pr_nexus_core::ownership::{self, OwnershipReport};
use pr_nexus_core::providers::{SetupStep, VcsProvider};
use pr_nexus_core::review_filter::RemoteReviewFilter;
use pr_nexus_core::search;
use pr_nexus_core::settings::{self, DEFAULT_REDIRECT};
use pr_nexus_core::stack::{self, StackRef, StackState};
use pr_nexus_core::store::ListFacts;
use pr_nexus_core::sync::SyncKind;
use pr_nexus_providers::github::{self, GithubClient};
use pr_nexus_providers::vault::KeyringStatus;
use serde::{Deserialize, Serialize};
use tauri::State;
use tauri_plugin_opener::OpenerExt;

use crate::blocking;
use crate::error::AppError;
use crate::listing;
use crate::services::projects;
use crate::slack_link;
use crate::state::{self, AppState};

#[derive(Serialize)]
pub struct SyncDto {
    pub phase: String,
    pub message: String,
    pub synced_at: Option<String>,
    pub paused: bool,
    pub revision: u64,
    pub live: crate::live::LiveDto,
    pub reviews: ReviewsDto,
}

/// The lazy review-request sync (§6), shown inside the To review tab.
#[derive(Debug, Serialize)]
pub struct ReviewsDto {
    /// `off`, `loading`, `ready` or `error`.
    pub state: String,
    pub message: String,
    /// Open review requests on GitHub, when known.
    pub total: Option<u64>,
    /// Open review requests stored locally.
    pub loaded: usize,
    /// How many of the newest the window reads.
    pub window: usize,
    /// The current GitHub-side filter's own window and total, when one is on.
    pub filtered: Option<FilteredDto>,
}

/// A filtered review query (§6): "loaded of total" for the filter.
#[derive(Debug, Serialize)]
pub struct FilteredDto {
    pub key: String,
    /// `loading`, `ready`, `limited` or `error`.
    pub state: String,
    pub message: String,
    pub total: Option<u64>,
    pub loaded: usize,
    pub window: usize,
    /// While rate limited: when GitHub filtering resumes (RFC 3339).
    pub retry_at: Option<String>,
}

/// The keychain banner (§9): state, text, and whether Retry is offered.
#[derive(Debug, Serialize)]
pub struct KeyringDto {
    /// `ready`, `waiting`, `timed_out`, `denied`, `no_backend`, `error`, or `disabled`.
    pub state: String,
    pub message: Option<String>,
    pub can_retry: bool,
    /// Some tokens are only in memory, not in the keychain yet.
    pub unsaved: bool,
}

impl From<KeyringStatus> for KeyringDto {
    fn from(status: KeyringStatus) -> Self {
        Self {
            state: status.state.as_str().to_owned(),
            message: status.message,
            can_retry: status.can_retry,
            unsaved: status.unsaved,
        }
    }
}

/// The keychain state, polled by the UI while a prompt is pending.
#[tauri::command]
pub async fn keyring_status(
    app: State<'_, std::sync::Arc<AppState>>,
) -> Result<KeyringDto, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || Ok(KeyringDto::from(app.vault.status()))).await
}

/// Ask the keychain again and save what is only in memory. Returns at once;
/// poll [`keyring_status`] for the answer.
#[tauri::command]
pub async fn keyring_retry(
    app: State<'_, std::sync::Arc<AppState>>,
) -> Result<KeyringDto, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || Ok(KeyringDto::from(app.vault.retry()))).await
}

/// The GitHub-side part of the To review filters (§6): searches review
/// requests with it, in a window of its own (`more` widens it), and stores
/// what it finds. An empty filter clears it. Resolves when it is done.
#[tauri::command]
pub async fn filter_reviews(
    app: State<'_, std::sync::Arc<AppState>>,
    filter: RemoteReviewFilter,
    more: bool,
) -> Result<SyncDto, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        state::filter_reviews(state, &filter, more)?;
        Ok(sync_dto(state))
    })
    .await
}

#[derive(Serialize)]
pub struct Bootstrap {
    /// Every profile; the active one has `active: true` (§8.4).
    pub profiles: Vec<crate::profiles::commands::ProfileDto>,
    pub onboarding: OnboardingState,
    pub resume_step: String,
    pub steps: Vec<String>,
    pub keyring: KeyringDto,
    pub github_login: Option<String>,
    pub github_connected: bool,
    pub tracked_orgs: Vec<String>,
    pub include_personal: bool,
    pub org_choices: Vec<String>,
    pub orgs_needing_sso: Vec<String>,
    pub slack_client_id: String,
    pub slack_redirect_uri: String,
    pub slack_secret_saved: bool,
    pub slack_workspaces: Vec<crate::slack::SlackWorkspace>,
    /// `off`, `public`, or `all` (§7.10).
    pub slack_mentions: String,
    /// `review.bump_broadcast`: bumps are also sent to the channel.
    pub bump_broadcast: bool,
    pub mapping_count: i64,
    pub sync: SyncDto,
    pub env_token: bool,
    pub oauth_client_configured: bool,
    pub gh_ready: bool,
    pub gh_detail: String,
    /// False when `gh_ready`/`gh_detail` were not checked; see `probe_gh`.
    pub gh_probed: bool,
}

#[derive(Serialize)]
pub struct GithubSession {
    pub login: String,
    pub organizations: Vec<String>,
    pub organizations_needing_sso: Vec<String>,
}

#[derive(Serialize)]
pub struct DevicePrompt {
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Serialize)]
pub struct DeviceResult {
    pub status: String,
    pub login: Option<String>,
}

#[derive(Serialize)]
pub struct ImportSummary {
    pub rows: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct SlackIndicator {
    pub requested_at: String,
    pub last_bumped_at: Option<String>,
    pub bump_count: u32,
    pub workspace: String,
    /// Slack team (`T…`) the request lives in, when known.
    pub team_id: Option<String>,
    /// Team name of that workspace, else the domain.
    pub workspace_name: String,
    /// That workspace is turned off: no bumps or status reads (§7.11).
    pub workspace_disabled: bool,
    pub channel_id: String,
    pub channel_name: String,
    pub permalink: Option<String>,
    pub root_ts: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ListRow {
    pub id: i64,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub owner: String,
    pub repo: String,
    pub author_login: String,
    pub head_ref: String,
    pub base_ref: String,
    /// Set when this pull request is in a stack of two or more.
    pub stack: Option<pr_nexus_core::stack::StackPlace>,
    pub is_draft: bool,
    pub state: String,
    pub checks: String,
    /// Failing checks from the last status read. Absent until that read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failing_checks: Option<Vec<pr_nexus_core::checks::FailingCheck>>,
    pub review_decision: Option<String>,
    pub unresolved_threads: u32,
    pub total_threads: u32,
    pub involvement: u8,
    pub updated_at: String,
    pub created_at: String,
    pub hidden: bool,
    /// Starred by the user; starred rows sort first within any ordering.
    pub starred: bool,
    /// New commits, comments, reviews, or CI since this detail was last opened.
    pub unread: bool,
    /// The unread dot is hidden and the row is left out of the unread count.
    pub muted: bool,
    /// Left out of the default list until the snooze ends.
    pub snoozed: bool,
    pub project_ids: Vec<i64>,
    pub readiness: String,
    pub readiness_notes: Vec<String>,
    /// GitHub reports merge conflicts (dirty merge state or conflicting).
    pub conflicts: bool,
    /// GitHub's merge state, lower case. Used to explain a bulk queue skip.
    pub merge_state: String,
    /// Merge queue facts from the last status read. Absent until that read.
    pub merge_queue: Option<pr_nexus_core::merge_queue::MergeQueueSnapshot>,
    /// At least one reviewer or team is requested on GitHub.
    pub reviewers_requested: bool,
    /// Who still has to review, in display order (see [`pending_reviewers`]).
    pub pending_reviewers: Vec<PendingReviewerDto>,
    /// CODEOWNERS teams that own at least one changed file, as org/slug,
    /// drafts included. Empty until ownership is cached for this head and base.
    #[serde(default)]
    pub owner_teams: Vec<String>,
    /// Users assigned on GitHub. Empty until a sync that asked for them.
    #[serde(default)]
    pub assignees: Vec<AssigneeDto>,
    pub slack: Option<SlackIndicator>,
    /// Bot comments and reviews seen the last time this pull request's
    /// detail was loaded. `0` until then: the list sync does not fetch them.
    #[serde(default)]
    pub bot_comments: u32,
    /// When review was requested from the signed-in user, or a fallback time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_wait: Option<ReviewWaitDto>,
    /// Reviews dismissed and not given again, on the viewer's own open pull
    /// requests (§7.15 "Ask to re-review"). Omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dismissed_reviews: Vec<DismissedReviewDto>,
}

/// A dismissed review the author can ask about again in Slack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DismissedReviewDto {
    pub login: String,
    pub name: Option<String>,
    pub avatar_url: Option<String>,
    pub dismissed_at: String,
    /// `approved`, `changes_requested`, `commented`, or null when unknown.
    pub previous_state: Option<String>,
    /// When the user asked this reviewer to re-review in Slack, after the dismissal.
    pub asked_at: Option<String>,
}

impl From<pr_nexus_core::rereview::DismissedReview> for DismissedReviewDto {
    fn from(review: pr_nexus_core::rereview::DismissedReview) -> Self {
        Self {
            login: review.login,
            name: review.name,
            avatar_url: review.avatar_url,
            dismissed_at: review.dismissed_at.to_rfc3339(),
            previous_state: review.previous_state,
            asked_at: review.asked_at.map(|at| at.to_rfc3339()),
        }
    }
}

/// Dismissed reviews to offer a Slack re-review for (§7.15).
pub(crate) fn dismissed_reviews_of(
    pr: &PullRequest,
    clock: Option<&pr_nexus_core::review_clock::ReviewClock>,
    asks: &[pr_nexus_core::rereview::RereviewAsk],
    viewer_login: &str,
) -> Vec<DismissedReviewDto> {
    pr_nexus_core::rereview::dismissed_reviews(&pr_nexus_core::rereview::DismissedQuery {
        clock,
        author_login: &pr.author_login,
        viewer_login,
        open: pr.state == pr_nexus_core::domain::PrState::Open,
        asks,
    })
    .into_iter()
    .map(DismissedReviewDto::from)
    .collect()
}

/// The request age painted on a list row.
#[derive(Debug, Clone, Serialize)]
pub struct ReviewWaitDto {
    pub at: String,
    /// False when `at` is not a review-request event.
    pub exact: bool,
    /// `request`, `ready`, or `opened`.
    pub basis: String,
}

/// A user assigned to the pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AssigneeDto {
    pub login: String,
    /// Display name, or empty when GitHub did not return one.
    pub name: String,
}

/// One pending review request as the list row shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PendingReviewerDto {
    /// `user` or `team`.
    pub kind: &'static str,
    /// User login, or `org/slug` for a team.
    pub login: String,
    /// Display name or team name, when GitHub returned one.
    pub name: Option<String>,
    /// Avatar URL sized by the sync query; the UI falls back to initials without it.
    pub avatar_url: Option<String>,
}

/// Pending reviewers in a fixed order whatever order GitHub returned them in:
/// users first, then teams, each by login case-insensitively.
pub fn pending_reviewers(requests: &[RequestedReviewer]) -> Vec<PendingReviewerDto> {
    let mut out: Vec<PendingReviewerDto> = requests
        .iter()
        .map(|request| {
            let (kind, login) = match &request.reviewer {
                Reviewer::User { login } => ("user", login.clone()),
                Reviewer::Team(team) => ("team", team.to_string()),
            };
            PendingReviewerDto {
                kind,
                login,
                name: request.name.clone(),
                avatar_url: request.avatar_url.clone(),
            }
        })
        .collect();
    out.sort_by(|a, b| {
        (a.kind != "user", a.login.to_lowercase(), &a.login).cmp(&(
            b.kind != "user",
            b.login.to_lowercase(),
            &b.login,
        ))
    });
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectDto {
    pub id: i64,
    pub name: String,
    pub color: String,
    pub archived: bool,
    pub description: String,
    pub sort_order: i32,
    /// JIRA references in display order.
    pub jira_links: Vec<crate::services::project_info::JiraLinkDto>,
}

#[derive(Deserialize)]
pub struct OnboardingPatch {
    pub step: String,
    pub completed: Vec<String>,
    pub mapping_skipped: bool,
    pub slack_skipped: bool,
    pub finished_at: Option<String>,
}

pub(crate) fn sync_dto(state: &AppState) -> SyncDto {
    let loaded = loaded_reviews(state);
    let status = state.sync.lock().expect("sync status");
    let reviews = ReviewsDto {
        state: status.reviews.state.clone(),
        message: status.reviews.message.clone(),
        total: status.reviews.total,
        loaded,
        window: status.reviews.window,
        filtered: status.reviews.filters.current.as_ref().and_then(|key| {
            let entry = status.reviews.filters.entries.get(key)?;
            Some(FilteredDto {
                key: key.clone(),
                state: entry.state.clone(),
                message: entry.message.clone(),
                total: entry.total,
                loaded: entry.loaded,
                window: entry.window,
                retry_at: status
                    .reviews
                    .filters
                    .hold_until
                    .filter(|_| entry.state == "limited")
                    .map(|at| at.to_rfc3339()),
            })
        }),
    };
    SyncDto {
        phase: status.phase.clone(),
        message: status.message.clone(),
        synced_at: status.synced_at.map(|value| value.to_rfc3339()),
        paused: status.paused,
        revision: status.revision,
        live: crate::live::live_dto(state),
        reviews,
    }
}

/// Open, visible review requests in the store. Read from the list rows
/// cached per store revision, since the sync status is polled.
fn loaded_reviews(state: &AppState) -> usize {
    list_items(state)
        .map(|items| {
            items
                .iter()
                .filter(|item| {
                    item.row.state == "open"
                        && !item.row.hidden
                        && pr_nexus_core::domain::Involvement::from_bits_truncate(
                            item.row.involvement,
                        )
                        .contains(pr_nexus_core::domain::Involvement::REVIEW_REQUESTED)
                })
                .count()
        })
        .unwrap_or(0)
}

/// Starts the review-request sync of this session in the background, the
/// first time the To review tab opens (§6). Returns at once.
pub(crate) fn start_reviews(app: &std::sync::Arc<AppState>) {
    if !state::activate_reviews(app) {
        return;
    }
    let background = app.clone();
    let _ = std::thread::Builder::new()
        .name("pr-nexus-reviews".into())
        .spawn(move || {
            let _ = state::run_reviews(&background);
        });
}

#[tauri::command]
pub async fn activate_reviews(
    app: State<'_, std::sync::Arc<AppState>>,
) -> Result<SyncDto, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        start_reviews(app.inner());
        Ok(sync_dto(&app))
    })
    .await
}

/// "Load more": the next [`pr_nexus_core::sync::REVIEW_WINDOW`] review
/// requests and their status, in the background.
#[tauri::command]
pub async fn load_more_reviews(
    app: State<'_, std::sync::Arc<AppState>>,
) -> Result<SyncDto, AppError> {
    let background = app.inner().clone();
    // Grown here, not in the thread: the answer must already say
    // "loading" or the list stops polling until the next idle poll.
    if !background.demo && state::grow_reviews(&background) {
        let _ = std::thread::Builder::new()
            .name("pr-nexus-reviews".into())
            .spawn(move || {
                let _ = state::run_reviews(&background);
            });
    }
    Ok(sync_dto(app.inner()))
}

/// The To review search box: a GitHub search of review requests matching
/// `terms`, stored with their status. Resolves when it is done.
#[tauri::command]
pub async fn search_reviews(
    app: State<'_, std::sync::Arc<AppState>>,
    terms: String,
) -> Result<SyncDto, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        state::search_reviews(state, &terms)?;
        Ok(sync_dto(state))
    })
    .await
}

/// A GitHub pull-request query typed on a view. Always resolves; a bad query
/// comes back as `ok: false` with a plain sentence.
#[tauri::command]
pub async fn search_github_query(
    app: State<'_, std::sync::Arc<AppState>>,
    query: String,
    repos: Option<Vec<String>>,
    offset_minutes: i32,
    limit: Option<usize>,
) -> Result<crate::github_query::GithubQueryDto, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        Ok(crate::github_query::run(
            app.inner().as_ref(),
            crate::github_query::GithubQueryInput {
                query,
                repos: repos.unwrap_or_default(),
                offset_minutes,
                limit: limit.unwrap_or(100),
            },
        ))
    })
    .await
}

#[derive(Serialize)]
pub struct GhStatus {
    pub gh_ready: bool,
    pub gh_detail: String,
}

fn gh_probe() -> GhStatus {
    let (gh_ready, gh_detail) = if github::github_token_from_env().is_some() {
        (true, "Using PR_NEXUS_GITHUB_TOKEN".to_owned())
    } else {
        match github::read_gh_token_now(None) {
            github::GhProbe::Ready { .. } => (true, "gh is logged in".to_owned()),
            github::GhProbe::Unavailable { reason } => (false, reason),
        }
    };
    GhStatus {
        gh_ready,
        gh_detail,
    }
}

/// Whether the gh CLI has a token, for the wizard's GitHub step.
#[tauri::command]
pub async fn probe_gh() -> Result<GhStatus, AppError> {
    blocking::run(|| Ok(gh_probe())).await
}

#[tauri::command]
pub async fn bootstrap(app: State<'_, std::sync::Arc<AppState>>) -> Result<Bootstrap, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        let saved = onboarding::load(&state.store)?;
        let validity = state::validity(state, &saved)?;
        let resume = onboarding::resume_step(&state::registry_steps(), Some(&saved), validity);
        let account = state::github_account(&state.store)?;
        let mut orgs = settings::viewer_orgs(&state.store)?;
        for org in settings::seen_orgs(&state.store)? {
            if !orgs
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&org))
            {
                orgs.push(org);
            }
        }
        // Running `gh` costs a subprocess or two on every launch. The list
        // screen never needs it, so a finished setup leaves it to the wizard
        // (`probe_gh`) when the user re-runs setup.
        let gh_probed = saved.finished_at.is_none();
        let probe = if gh_probed {
            gh_probe()
        } else {
            GhStatus {
                gh_ready: false,
                gh_detail: String::new(),
            }
        };
        let oauth = github::oauth_client_id_from_env()
            .or(settings::oauth_client_id(&state.store)?.into())
            .filter(|value| !value.is_empty());
        Ok(Bootstrap {
            profiles: crate::profiles::commands::list(state)?,
            resume_step: resume.as_str().to_owned(),
            steps: state::registry_steps()
                .into_iter()
                .map(|step| step.as_str().to_owned())
                .collect(),
            keyring: KeyringDto::from(state.vault.status()),
            github_login: account.as_ref().map(|account| account.login.clone()),
            github_connected: account.is_some(),
            tracked_orgs: settings::tracked_orgs(&state.store)?,
            include_personal: settings::include_personal_repos(&state.store)?,
            org_choices: orgs,
            orgs_needing_sso: settings::sso_orgs(&state.store)?,
            slack_client_id: settings::slack_client_id(&state.store)?,
            slack_redirect_uri: settings::slack_redirect_uri(&state.store)?,
            slack_secret_saved: {
                let id = settings::slack_client_id(&state.store)?;
                !id.trim().is_empty()
                    && state
                        .vault
                        .peek(&format!("slack-client:{}", id.trim()))
                        .ok()
                        .flatten()
                        .is_some()
            },
            slack_workspaces: {
                let accounts = crate::slack::workspace_accounts(&state.store)?;
                let workspaces =
                    pr_nexus_core::review::route::workspaces(&state.store).unwrap_or_default();
                accounts
                    .iter()
                    .map(|account| crate::slack::workspace_from(state, account, &workspaces))
                    .collect()
            },
            slack_mentions: settings::slack_mentions(&state.store)?.as_str().to_owned(),
            bump_broadcast: settings::bump_broadcast(&state.store)?,
            mapping_count: state.store.mapping_count()?,
            sync: sync_dto(state),
            env_token: github::github_token_from_env().is_some(),
            oauth_client_configured: oauth.is_some(),
            gh_ready: probe.gh_ready,
            gh_detail: probe.gh_detail,
            gh_probed,
            onboarding: saved,
        })
    })
    .await
}

#[tauri::command]
pub async fn save_providers(
    app: State<'_, std::sync::Arc<AppState>>,
    vcs: String,
    chat: String,
) -> Result<(), AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        if vcs != "github" || chat != "slack" {
            return Err(AppError::new(
                "validation",
                "Only GitHub and Slack can be selected",
            ));
        }
        settings::set_provider_kind(&state.store, &vcs, &chat)?;
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn save_onboarding(
    app: State<'_, std::sync::Arc<AppState>>,
    patch: OnboardingPatch,
) -> Result<(), AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        onboarding::save(
            &state.store,
            &OnboardingState {
                step: patch.step,
                completed: patch.completed,
                mapping_skipped: patch.mapping_skipped,
                slack_skipped: patch.slack_skipped,
                finished_at: patch.finished_at,
            },
        )?;
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn connect_github(
    app: State<'_, std::sync::Arc<AppState>>,
    mode: String,
    pat: Option<String>,
    login: Option<String>,
) -> Result<GithubSession, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        // Only the default profile follows gh's active account. Another
        // profile keeps its own copy of the token (§8.4), so switching gh
        // accounts elsewhere never changes which account it uses.
        let own_token = state.profile() != pr_nexus_core::profiles::DEFAULT_ID;
        let auth_mode = match mode.as_str() {
            "gh_cli" if own_token => AuthMode::Pat,
            "gh_cli" => AuthMode::GhCli,
            "pat" | "gh_user" => AuthMode::Pat,
            other => {
                return Err(AppError::new(
                    "validation",
                    format!("unknown GitHub auth mode {other}"),
                ));
            }
        };
        let token = if let Some(token) = github::github_token_from_env() {
            token
        } else if mode == "gh_user" {
            let login = login
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| AppError::new("validation", "Pick a gh account"))?;
            match github::read_gh_token_for(Some(login.trim())) {
                github::GhProbe::Ready { token } => token,
                github::GhProbe::Unavailable { reason } => {
                    return Err(AppError::new("unauthorized", reason));
                }
            }
        } else if mode == "gh_cli" {
            match github::read_gh_token_now(None) {
                github::GhProbe::Ready { token } => token,
                github::GhProbe::Unavailable { reason } => {
                    return Err(AppError::new("unauthorized", reason));
                }
            }
        } else {
            pat.filter(|value| !value.trim().is_empty())
                .ok_or_else(|| AppError::new("validation", "Paste a personal access token"))?
        };
        store_github(
            state,
            auth_mode,
            token,
            github::github_token_from_env().is_some(),
        )
    })
    .await
}

#[tauri::command]
pub async fn start_device_flow(
    app: State<'_, std::sync::Arc<AppState>>,
) -> Result<DevicePrompt, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        let client_id = github::oauth_client_id_from_env()
            .or(settings::oauth_client_id(&state.store)?.into())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                AppError::new(
                    "unsupported",
                    "Device flow needs github.oauth_client_id or PR_NEXUS_GITHUB_OAUTH_CLIENT_ID",
                )
            })?;
        let http = reqwest_client()?;
        let started = github::start_device_flow(&http, "https://github.com", &client_id)?;
        *state.device.lock().expect("device") = Some(state::DeviceSession {
            device_code: started.device_code,
            client_id,
        });
        Ok(DevicePrompt {
            user_code: started.user_code,
            verification_uri: started.verification_uri,
            expires_in: started.expires_in,
            interval: started.interval,
        })
    })
    .await
}

#[tauri::command]
pub async fn poll_device_flow(
    app: State<'_, std::sync::Arc<AppState>>,
) -> Result<DeviceResult, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        let session = state
            .device
            .lock()
            .expect("device")
            .as_ref()
            .map(|session| (session.client_id.clone(), session.device_code.clone()))
            .ok_or_else(|| AppError::new("validation", "Device flow has not started"))?;
        let http = reqwest_client()?;
        match github::poll_device_flow(&http, "https://github.com", &session.0, &session.1)? {
            github::DevicePoll::Pending { .. } => Ok(DeviceResult {
                status: "pending".into(),
                login: None,
            }),
            github::DevicePoll::Denied => Err(AppError::new(
                "unauthorized",
                "GitHub denied the device flow",
            )),
            github::DevicePoll::Expired => {
                Err(AppError::new("unauthorized", "The device code expired"))
            }
            github::DevicePoll::Token(token) => {
                let session = store_github(state, AuthMode::OauthDevice, token, false)?;
                *state.device.lock().expect("device") = None;
                Ok(DeviceResult {
                    status: "connected".into(),
                    login: Some(session.login),
                })
            }
        }
    })
    .await
}

fn store_github(
    state: &AppState,
    mode: AuthMode,
    token: String,
    from_env: bool,
) -> Result<GithubSession, AppError> {
    let client = GithubClient::new(AccountId(0), token.clone())?;
    let viewer = client.viewer()?;
    let key = format!("github:{}", viewer.id);
    let stored_mode = if from_env { AuthMode::GhCli } else { mode };
    let keychain_key = if stored_mode == AuthMode::GhCli {
        None
    } else {
        state.vault.set(&key, &token)?;
        Some(key)
    };
    keep_only_github_account(
        state,
        Account {
            id: AccountId(0),
            kind: AccountKind::GitHub,
            display_name: viewer.login.clone(),
            host: "github.com".into(),
            external_id: viewer.id.clone(),
            slack_workspace: None,
            login: viewer.login.clone(),
            auth_mode: stored_mode,
            keychain_key,
            created_at: Utc::now(),
        },
    )?;
    settings::set_viewer_orgs(&state.store, &viewer.organizations)?;
    settings::set_sso_orgs(&state.store, &viewer.organizations_needing_sso)?;
    Ok(GithubSession {
        login: viewer.login,
        organizations: viewer.organizations,
        organizations_needing_sso: viewer.organizations_needing_sso,
    })
}

/// Signs the active profile out of GitHub: every GitHub account row goes,
/// with its stored token and, by cascade, its cached pull requests. A `gh`
/// token is never stored, so `gh` itself is untouched.
#[tauri::command]
pub async fn disconnect_github(app: State<'_, std::sync::Arc<AppState>>) -> Result<(), AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || disconnect_github_now(app.inner().as_ref())).await
}

fn disconnect_github_now(state: &AppState) -> Result<(), AppError> {
    drop_github_accounts(state, &state::github_accounts(&state.store)?)?;
    settings::set_sso_orgs(&state.store, &[])?;
    Ok(())
}

/// A profile has one GitHub account (§8.4). Connecting a different one
/// replaces the others, so it is the account every sync and query uses;
/// reconnecting the same account keeps its row and its data.
fn keep_only_github_account(state: &AppState, account: Account) -> Result<Account, AppError> {
    let others: Vec<Account> = state::github_accounts(&state.store)?
        .into_iter()
        .filter(|other| other.external_id != account.external_id)
        .collect();
    // The same account connected another way (a PAT, then gh) stops pointing
    // at its stored token; that token is removed too.
    let stale_keys: Vec<String> = state::github_accounts(&state.store)?
        .iter()
        .filter(|same| same.external_id == account.external_id)
        .filter_map(|same| same.keychain_key.clone())
        .filter(|key| account.keychain_key.as_ref() != Some(key))
        .collect();
    let kept = state.store.upsert_account(account)?;
    for key in &stale_keys {
        state.vault.remove(key)?;
    }
    if !others.is_empty() {
        drop_github_accounts(state, &others)?;
        crate::live::request_sync(state);
    }
    Ok(kept)
}

/// Deletes `accounts`, their stored tokens and, by cascade, their cached
/// pull requests, notes and Slack request history.
fn drop_github_accounts(state: &AppState, accounts: &[Account]) -> Result<(), AppError> {
    // A running sync unwinds at its next progress report; the gate keeps a
    // new one from writing rows for an account that is about to go.
    state.profiles.bump();
    let _gate = state
        .sync_gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for account in accounts {
        // Remove the token first: if the keychain refuses, the account row
        // stays, so a retry can find the token again.
        if let Some(key) = &account.keychain_key {
            state.vault.remove(key)?;
        }
        state.store.delete_account(account.id)?;
    }
    forget_github_caches(state);
    Ok(())
}

/// Drops what the app cached in memory for GitHub accounts that are gone.
/// Pull request ids are reused by SQLite once their rows are deleted, so a
/// kept entry could be shown for another account's pull request.
fn forget_github_caches(state: &AppState) {
    state
        .github_clients
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
    state
        .owners
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
    state
        .owner_refresh
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
    state.branch_cache.clear();
    state.list_cache.clear();
}

#[tauri::command]
pub async fn save_orgs(
    app: State<'_, std::sync::Arc<AppState>>,
    orgs: Vec<String>,
    include_personal: bool,
) -> Result<(), AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        settings::set_tracked_orgs(&state.store, &orgs)?;
        settings::set_include_personal_repos(&state.store, include_personal)?;
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn save_slack_settings(
    app: State<'_, std::sync::Arc<AppState>>,
    client_id: String,
    client_secret: Option<String>,
    redirect_uri: String,
) -> Result<(), AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        settings::set_slack_client_id(&state.store, client_id.trim())?;
        let redirect = if redirect_uri.trim().is_empty() {
            DEFAULT_REDIRECT
        } else {
            redirect_uri.trim()
        };
        settings::set_slack_redirect_uri(&state.store, redirect)?;
        if let Some(secret) = client_secret.filter(|value| !value.is_empty()) {
            let id = client_id.trim();
            if !id.is_empty() {
                state.vault.set(&format!("slack-client:{id}"), &secret)?;
            }
        }
        // Open sessions carry the old client settings.
        state
            .chats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn slack_manifest_url(redirect_uri: String) -> Result<String, AppError> {
    let redirect = if redirect_uri.trim().is_empty() {
        DEFAULT_REDIRECT
    } else {
        redirect_uri.trim()
    };
    slack_link::create_slack_app_url(redirect).map_err(|err| AppError::new("validation", err))
}

#[tauri::command]
pub async fn import_mapping(
    app: State<'_, std::sync::Arc<AppState>>,
    csv: String,
    workspace: String,
) -> Result<ImportSummary, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        let rows = mapping::parse_csv(&csv, Some(workspace.trim()))?;
        mapping::apply_import(&state.store, &rows, ImportMode::Merge, Utc::now())?;
        Ok(ImportSummary { rows: rows.len() })
    })
    .await
}

#[tauri::command]
pub async fn finish_onboarding(
    app: State<'_, std::sync::Arc<AppState>>,
) -> Result<SyncDto, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        let mut saved = onboarding::load(&state.store)?;
        saved.step = SetupStep::Done.as_str().into();
        if !saved.completed.iter().any(|step| step == "done") {
            saved.completed.push("done".into());
        }
        saved.finished_at = Some(Utc::now().to_rfc3339());
        onboarding::save(&state.store, &saved)?;
        // The list opens on what is already stored; the first sync runs
        // behind it and the sidebar shows its progress (§8.2).
        if !state.demo {
            let mut status = state.sync.lock().expect("sync status");
            status.phase = "syncing".into();
            status.message = "Syncing…".into();
        }
        let background = app.inner().clone();
        std::thread::Builder::new()
            .name("pr-nexus-first-sync".into())
            .spawn(move || {
                let _ = state::run_sync(&background, SyncKind::Manual);
            })
            .map_err(|err| AppError::new("internal", format!("could not start sync: {err}")))?;
        Ok(sync_dto(state))
    })
    .await
}

#[tauri::command]
pub async fn sync_now(
    app: State<'_, std::sync::Arc<AppState>>,
    hint: Option<state::SyncHintInput>,
) -> Result<SyncDto, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        if let Some(hint) = hint.as_ref() {
            state::note_sync_hint(state, hint);
        }
        let _ = state::run_sync(state, SyncKind::Manual);
        Ok(sync_dto(state))
    })
    .await
}

/// "Full resync": a full reconcile now, whatever the mark says (§6). When an
/// incremental sync is already running this waits for it, then runs the
/// full one.
#[tauri::command]
pub async fn full_resync(
    app: State<'_, std::sync::Arc<AppState>>,
    hint: Option<state::SyncHintInput>,
) -> Result<SyncDto, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        if let Some(hint) = hint.as_ref() {
            state::note_sync_hint(state, hint);
        }
        if let Ok(None) = state::run_sync(state, SyncKind::Full) {
            let _ = state::run_sync(state, SyncKind::Full);
        }
        Ok(sync_dto(state))
    })
    .await
}

/// Remembers the view on screen so a scheduled sync starts with those pull requests.
#[tauri::command]
pub async fn set_sync_hint(
    app: State<'_, std::sync::Arc<AppState>>,
    hint: state::SyncHintInput,
) -> Result<(), AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        state::note_sync_hint(app.inner().as_ref(), &hint);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn sync_status(app: State<'_, std::sync::Arc<AppState>>) -> Result<SyncDto, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        Ok(sync_dto(state))
    })
    .await
}

#[tauri::command]
pub async fn set_focus(
    app: State<'_, std::sync::Arc<AppState>>,
    focused: bool,
) -> Result<(), AppError> {
    state::set_focused(app.inner(), focused);
    Ok(())
}

/// Applies the extra bot logins before an overview reaches the panel.
/// The cache keeps GitHub's totals and the raw notes.
fn present_overview(state: &AppState, overview: PrOverview) -> Result<PrOverview, AppError> {
    let extra = settings::bot_logins(&state.store)?;
    Ok(overview::for_viewer(overview, &extra))
}

/// Every synced row of the GitHub account, built with one query per table.
///
/// Unchanged polls reuse the previous build. The cache key is the store
/// revision plus the next time-based snooze expiry, so a snooze that ends
/// without a write still rebuilds.
pub(crate) fn list_items(state: &AppState) -> Result<Arc<Vec<listing::Item>>, AppError> {
    let store_key = std::ptr::from_ref(state.store.get()) as usize;
    for _ in 0..3 {
        let revision = state.store.revision();
        let fresh_until = state.store.next_snooze_expiry(Utc::now())?;
        if let Some(hit) = state.list_cache.get(store_key, revision, fresh_until) {
            return Ok(hit);
        }
        let items = Arc::new(assemble_items(state)?);
        let revision_after = state.store.revision();
        let fresh_after = state.store.next_snooze_expiry(Utc::now())?;
        if revision_after == revision && fresh_after == fresh_until {
            state
                .list_cache
                .put(store_key, revision, fresh_until, Arc::clone(&items));
            return Ok(items);
        }
    }
    Ok(Arc::new(assemble_items(state)?))
}

fn assemble_items(state: &AppState) -> Result<Vec<listing::Item>, AppError> {
    let Some(account) = state::github_account(&state.store)? else {
        return Ok(Vec::new());
    };
    let flag = settings::blocked_review_required_is_ready(&state.store)?;
    let prs = state
        .store
        .list_pull_requests_for_account_slim(account.id)?;
    let mut facts = state.store.list_facts(account.id)?;
    let workspaces = pr_nexus_core::review::route::workspaces(&state.store)?;
    let flags = attention_flags(state, prs.iter())?;
    let teams = state.store.viewer_teams(account.id)?;
    let mut items: Vec<listing::Item> = prs
        .iter()
        .map(|pr| {
            to_item(
                &mut facts,
                &workspaces,
                pr,
                flag,
                flags.get(&pr.id).copied(),
                &account.login,
                &teams,
            )
        })
        .collect();
    listing::stamp_stacks(&mut items);
    attach_bot_comments(state, &mut items)?;
    Ok(items)
}

/// Ids matching `query` in SQLite: title, description, repo, number, author,
/// branch, and linked project names. `None` for a blank query.
pub(crate) fn search_ids(
    state: &AppState,
    projects: &[ProjectDto],
    query: &str,
) -> Result<Option<HashSet<i64>>, AppError> {
    let terms = search::terms(query);
    if terms.is_empty() {
        return Ok(None);
    }
    let accounts = state::github_accounts(&state.store)?;
    if accounts.is_empty() {
        return Ok(Some(HashSet::new()));
    }
    let folded: Vec<(i64, String)> = projects
        .iter()
        .map(|project| (project.id, search::fold(&project.name)))
        .collect();
    let hits: Vec<Vec<i64>> = terms
        .iter()
        .map(|term| {
            folded
                .iter()
                .filter(|(_, name)| name.contains(term.as_str()))
                .map(|(id, _)| *id)
                .collect()
        })
        .collect();
    let mut ids = HashSet::new();
    for account in accounts {
        ids.extend(
            state
                .store
                .search_pull_request_ids(account.id, terms.clone(), hits.clone())?
                .into_iter()
                .map(|id| id.0),
        );
    }
    Ok(Some(ids))
}

/// Rows from GitHub accounts other than the first, for ids a query returned
/// that the usual list does not already hold.
pub(crate) fn items_for_ids(
    state: &AppState,
    wanted: &HashSet<i64>,
) -> Result<Vec<listing::Item>, AppError> {
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let primary = state::github_account(&state.store)?.map(|account| account.id);
    let flag = settings::blocked_review_required_is_ready(&state.store)?;
    let workspaces = pr_nexus_core::review::route::workspaces(&state.store)?;
    let mut out = Vec::new();
    for account in state::github_accounts(&state.store)? {
        if Some(account.id) == primary {
            continue;
        }
        let prs = state
            .store
            .list_pull_requests_for_account_slim(account.id)?;
        if !prs.iter().any(|pr| wanted.contains(&pr.id.0)) {
            continue;
        }
        let wanted_prs: Vec<&PullRequest> =
            prs.iter().filter(|pr| wanted.contains(&pr.id.0)).collect();
        let flags = attention_flags(state, wanted_prs.iter().copied())?;
        let mut facts = state.store.list_facts(account.id)?;
        let teams = state.store.viewer_teams(account.id)?;
        for pr in wanted_prs {
            out.push(to_item(
                &mut facts,
                &workspaces,
                pr,
                flag,
                flags.get(&pr.id).copied(),
                &account.login,
                &teams,
            ));
        }
    }
    attach_bot_comments(state, &mut out)?;
    Ok(out)
}

/// Bot-comment counts stored with the overview. A missing count is filled
/// once from the cached JSON.
fn attach_bot_comments(state: &AppState, items: &mut [listing::Item]) -> Result<(), AppError> {
    if items.is_empty() {
        return Ok(());
    }
    let counts = state.store.bot_comment_counts()?;
    if counts.is_empty() {
        return Ok(());
    }
    for item in items.iter_mut() {
        if let Some(count) = counts.get(&PrId(item.row.id)) {
            item.row.bot_comments = *count;
        }
    }
    Ok(())
}

pub use crate::services::projects::{LinkDto, LinkOutcomeDto, ReplacedLinkDto, RuleDto};

/// One slice of the list plus counts over every match (§8.2).
#[tauri::command]
pub async fn list_page(
    app: State<'_, std::sync::Arc<AppState>>,
    request: listing::PageRequest,
) -> Result<listing::PageDto, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || projects::page_for(app.inner().as_ref(), &request)).await
}

/// Rows by id, in the order asked, for dialogs that outlive the loaded pages.
#[tauri::command]
pub async fn rows_by_id(
    app: State<'_, std::sync::Arc<AppState>>,
    ids: Vec<i64>,
) -> Result<Vec<ListRow>, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || projects::rows_by_id(app.inner().as_ref(), ids)).await
}

#[tauri::command]
pub async fn link_candidates(
    app: State<'_, std::sync::Arc<AppState>>,
    project_id: i64,
    query: String,
    limit: usize,
) -> Result<Vec<ListRow>, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || projects::link_candidates(app.inner().as_ref(), project_id, query, limit))
        .await
}

#[tauri::command]
pub async fn list_projects(
    app: State<'_, std::sync::Arc<AppState>>,
) -> Result<Vec<ProjectDto>, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || projects::list_projects(app.inner().as_ref())).await
}

#[tauri::command]
pub async fn create_project(
    app: State<'_, std::sync::Arc<AppState>>,
    name: String,
) -> Result<ProjectDto, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || projects::create_project(app.inner().as_ref(), name)).await
}

#[tauri::command]
pub async fn create_project_with_prs(
    app: State<'_, std::sync::Arc<AppState>>,
    name: String,
    pr_ids: Vec<i64>,
) -> Result<ProjectDto, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || projects::create_project_with_prs(app.inner().as_ref(), name, pr_ids))
        .await
}

#[tauri::command]
pub async fn rename_project(
    app: State<'_, std::sync::Arc<AppState>>,
    id: i64,
    name: String,
) -> Result<(), AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || projects::rename_project(app.inner().as_ref(), id, name)).await
}

#[tauri::command]
pub async fn archive_project(
    app: State<'_, std::sync::Arc<AppState>>,
    id: i64,
    archived: bool,
) -> Result<(), AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || projects::archive_project(app.inner().as_ref(), id, archived)).await
}

#[tauri::command]
pub async fn delete_project(
    app: State<'_, std::sync::Arc<AppState>>,
    id: i64,
) -> Result<(), AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || projects::delete_project(app.inner().as_ref(), id)).await
}

#[tauri::command]
pub async fn set_project_color(
    app: State<'_, std::sync::Arc<AppState>>,
    id: i64,
    color: String,
) -> Result<ProjectDto, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || projects::set_project_color(app.inner().as_ref(), id, color)).await
}

#[tauri::command]
pub async fn list_project_rules(
    app: State<'_, std::sync::Arc<AppState>>,
    project_id: i64,
) -> Result<Vec<RuleDto>, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || projects::list_project_rules(app.inner().as_ref(), project_id)).await
}

#[tauri::command]
pub async fn save_project_rule(
    app: State<'_, std::sync::Arc<AppState>>,
    rule: RuleDto,
) -> Result<RuleDto, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || projects::save_project_rule(app.inner().as_ref(), rule)).await
}

#[tauri::command]
pub async fn delete_project_rule(
    app: State<'_, std::sync::Arc<AppState>>,
    id: i64,
) -> Result<(), AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || projects::delete_project_rule(app.inner().as_ref(), id)).await
}

#[tauri::command]
pub async fn preview_rule(
    app: State<'_, std::sync::Arc<AppState>>,
    kind: String,
    pattern: String,
) -> Result<usize, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || projects::preview_rule(app.inner().as_ref(), kind, pattern)).await
}

#[tauri::command]
pub async fn list_project_links(
    app: State<'_, std::sync::Arc<AppState>>,
    project_id: i64,
) -> Result<Vec<LinkDto>, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || projects::list_project_links(app.inner().as_ref(), project_id)).await
}

#[tauri::command]
pub async fn link_prs(
    app: State<'_, std::sync::Arc<AppState>>,
    project_id: i64,
    pr_ids: Vec<i64>,
) -> Result<LinkOutcomeDto, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || projects::link_prs(app.inner().as_ref(), project_id, pr_ids)).await
}

#[tauri::command]
pub async fn undo_link_prs(
    app: State<'_, std::sync::Arc<AppState>>,
    project_id: i64,
    undo: Vec<ReplacedLinkDto>,
) -> Result<usize, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || projects::undo_link_prs(app.inner().as_ref(), project_id, undo)).await
}

#[tauri::command]
pub async fn unlink_pr(
    app: State<'_, std::sync::Arc<AppState>>,
    project_id: i64,
    pr_id: i64,
) -> Result<(), AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || projects::unlink_pr(app.inner().as_ref(), project_id, pr_id)).await
}

#[tauri::command]
pub async fn restore_pr(
    app: State<'_, std::sync::Arc<AppState>>,
    project_id: i64,
    pr_id: i64,
) -> Result<(), AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || projects::restore_pr(app.inner().as_ref(), project_id, pr_id)).await
}

#[derive(Debug, Clone, Serialize)]
pub struct TeamGap {
    pub team: String,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileOwners {
    pub path: String,
    pub teams: Vec<String>,
}

/// One CODEOWNERS owner set on the changed files.
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct OwnerGroupDto {
    pub id: String,
    pub pattern: String,
    /// `org/slug`, in line order.
    pub teams: Vec<String>,
    pub users: Vec<String>,
    /// An approval from any owner already covers this set.
    pub satisfied: bool,
}

/// The detail view: readiness, owners, and why (§6, §7.2).
#[derive(Debug, Clone, Serialize)]
pub struct PrDetail {
    pub id: i64,
    pub readiness: String,
    pub readiness_notes: Vec<String>,
    pub head_sha: String,
    pub base_ref: String,
    pub codeowners_path: Option<String>,
    pub codeowners_error: Option<String>,
    /// `true`, `false`, or `unknown`.
    pub codeowners_required: String,
    pub code_owner_review_pending: Option<bool>,
    pub mandatory_teams: Vec<String>,
    pub optional_teams: Vec<String>,
    pub approved_teams: Vec<String>,
    pub candidate_teams: Vec<String>,
    pub attribution_unknown: Vec<TeamGap>,
    pub requested_teams: Vec<String>,
    pub users_ignored: Vec<String>,
    /// Plain-language sentences for the "Details" expander, blockers first.
    pub explanations: Vec<crate::explain::Explanation>,
    pub files: Vec<FileOwners>,
    /// Distinct CODEOWNERS lines on the changed files. Empty when the file
    /// did not load. Satisfied lines stay here so the request planner can
    /// tell "everyone approved" from "there is no CODEOWNERS file".
    pub owner_groups: Vec<OwnerGroupDto>,
    pub files_truncated: bool,
    pub rules_error: Option<String>,
    pub protection: String,
    pub from_cache: bool,
}

/// One member of a stack, in merge order, from pull requests already stored.
#[derive(Serialize)]
pub struct StackMemberDto {
    pub id: i64,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub repo: String,
    pub base_ref: String,
    pub head_ref: String,
    pub state: String,
    pub is_draft: bool,
    pub checks: String,
    pub review_decision: Option<String>,
    pub mergeable: String,
    pub position: u32,
    pub depth: u32,
    pub blocking: bool,
}

/// The stack containing one pull request, bottom to top. `None` when it is not stacked.
#[derive(Serialize)]
pub struct PrStackDto {
    pub root_id: i64,
    pub root_number: u64,
    pub blocking_id: i64,
    pub members: Vec<StackMemberDto>,
}

/// The chain for `id`, using stored head and base refs. No network call.
#[tauri::command]
pub async fn pr_stack(
    app: State<'_, std::sync::Arc<AppState>>,
    id: i64,
) -> Result<Option<PrStackDto>, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || stack_for(app.inner().as_ref(), id)).await
}

fn stack_for(state: &AppState, id: i64) -> Result<Option<PrStackDto>, AppError> {
    // The same account the list is built from, so a chain member is a row the list can open.
    let Some(account) = state::github_account(&state.store)? else {
        return Ok(None);
    };
    let prs = state
        .store
        .list_pull_requests_for_account_slim(account.id)?;
    let refs: Vec<StackRef> = prs
        .iter()
        .map(|pr| StackRef {
            id: pr.id.0,
            repo: format!("{}/{}", pr.repo.owner, pr.repo.name),
            number: pr.number,
            state: match pr.state {
                PrState::Open => StackState::Open,
                PrState::Closed => StackState::Closed,
                PrState::Merged => StackState::Merged,
            },
            head_ref: pr.head_ref.clone(),
            base_ref: pr.base_ref.clone(),
        })
        .collect();
    let built = stack::index(&refs);
    let Some(chain) = built.chain_of(id) else {
        return Ok(None);
    };
    let by_id: HashMap<i64, &PullRequest> = prs.iter().map(|pr| (pr.id.0, pr)).collect();
    let mut members = Vec::with_capacity(chain.member_ids.len());
    for member in &chain.member_ids {
        let Some(pr) = by_id.get(member) else {
            continue;
        };
        let Some(place) = built.place(*member) else {
            continue;
        };
        members.push(StackMemberDto {
            id: pr.id.0,
            number: pr.number,
            title: pr.title.clone(),
            url: pr.url.clone(),
            repo: format!("{}/{}", pr.repo.owner, pr.repo.name),
            base_ref: pr.base_ref.clone(),
            head_ref: pr.head_ref.clone(),
            state: pr.state.as_str().to_owned(),
            is_draft: pr.is_draft,
            checks: pr.checks.as_str().to_owned(),
            review_decision: pr.review_decision.map(|value| value.as_str().to_owned()),
            mergeable: pr.mergeable.as_str().to_owned(),
            position: place.position,
            depth: place.depth,
            blocking: place.blocking,
        });
    }
    Ok(Some(PrStackDto {
        root_id: chain.root_id,
        root_number: built
            .place(chain.root_id)
            .map(|place| place.root_number)
            .unwrap_or(0),
        blocking_id: chain.blocking_id,
        members,
    }))
}

/// Resolves ownership off the UI thread. Demo mode uses the fixture provider.
#[tauri::command]
pub async fn pr_detail(
    app: State<'_, std::sync::Arc<AppState>>,
    id: i64,
) -> Result<PrDetail, AppError> {
    let state = app.inner().clone();
    tauri::async_runtime::spawn_blocking(move || crate::services::prs::pr_detail_live(&state, id))
        .await
        .map_err(|err| AppError::new("internal", err.to_string()))?
}

/// Teams for the review dialog's first paint. Never calls GitHub.
#[tauri::command]
pub async fn review_teams(
    app: State<'_, std::sync::Arc<AppState>>,
    id: i64,
) -> Result<crate::services::prs::StoredReviewTeams, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || crate::services::prs::stored_review_teams(app.inner().as_ref(), id)).await
}

/// Live owner resolution for the review dialog, after the first paint.
#[tauri::command]
pub async fn review_owners(
    app: State<'_, std::sync::Arc<AppState>>,
    id: i64,
) -> Result<PrDetail, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || crate::services::prs::pr_detail_resolve(app.inner().as_ref(), id)).await
}

pub(crate) fn stored_pr(
    state: &AppState,
    id: PrId,
) -> Result<pr_nexus_core::domain::PullRequest, AppError> {
    state
        .store
        .get_pull_request(id)?
        .ok_or_else(|| AppError::new("not_found", "pull request not found"))
}

/// Runs `work` against GitHub, or the fixture provider in demo mode.
pub(crate) fn with_vcs<T>(
    state: &AppState,
    work: impl FnOnce(&dyn VcsProvider) -> Result<T, pr_nexus_core::error::CoreError>,
) -> Result<T, AppError> {
    if state.demo {
        return Ok(work(&crate::demo::DemoProvider)?);
    }
    let client = vcs_client(state)?;
    Ok(work(client.as_ref())?)
}

/// One GitHub client (one token read, one connection pool) to share across
/// several calls, or the fixture provider in demo mode.
pub(crate) fn vcs_client(state: &AppState) -> Result<Box<dyn VcsProvider>, AppError> {
    if state.demo {
        return Ok(Box::new(crate::demo::DemoProvider));
    }
    let account = state::github_account(&state.store)?
        .ok_or_else(|| AppError::new("unauthorized", "Connect GitHub first"))?;
    let token = state::resolve_github_token(state, Some(&account))?;
    Ok(Box::new(state::shared_github_client(
        state, account.id, token,
    )?))
}

/// The detail panel's cards (§7.2). With `refresh: false` this only reads
/// the cache (no network), so the panel can draw at once and then ask again
/// with `refresh: true`.
#[tauri::command]
pub async fn pr_overview(
    app: State<'_, std::sync::Arc<AppState>>,
    id: i64,
    refresh: bool,
) -> Result<Option<PrOverview>, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        if !refresh {
            return overview::cached(&state.store, PrId(id))?
                .map(|overview| present_overview(state, overview))
                .transpose();
        }
        refresh_or_stored(state, PrId(id), || refresh_overview(state, PrId(id)))
    })
    .await
}

/// The live overview, or the stored one when GitHub is rate limited or
/// unreachable and a stored copy exists. Other errors stand.
fn refresh_or_stored(
    state: &AppState,
    id: PrId,
    live: impl FnOnce() -> Result<PrOverview, AppError>,
) -> Result<Option<PrOverview>, AppError> {
    match live() {
        Ok(overview) => Ok(Some(present_overview(state, overview)?)),
        Err(err) if matches!(err.kind.as_str(), "rate_limited" | "network") => {
            match overview::cached(&state.store, id)? {
                Some(cached) => {
                    tracing::info!(id = id.0, error = %err, "detail refresh failed; showing the stored overview");
                    Ok(Some(present_overview(state, cached)?))
                }
                None => Err(err),
            }
        }
        Err(err) => Err(err),
    }
}

/// Reads the live overview and bumps the list revision only when the row it
/// feeds changed. The open detail re-reads on every revision, so an
/// unconditional bump would refetch it from GitHub on every idle poll.
fn refresh_overview(state: &AppState, id: PrId) -> Result<PrOverview, AppError> {
    let pr = stored_pr(state, id)?;
    let before = row_inputs(state, id)?;
    let overview = with_vcs(state, |provider| {
        overview::refresh(&state.store, provider, &pr)
    })?;
    if row_inputs(state, id)? != before {
        state::note_list_changed(state);
    }
    Ok(overview)
}

/// What a live overview writes that the list row shows: the row, its merge
/// queue and its bot-comment count.
type RowInputs = (
    Option<PullRequest>,
    Option<pr_nexus_core::merge_queue::MergeQueueSnapshot>,
    Option<u32>,
);

fn row_inputs(state: &AppState, id: PrId) -> Result<RowInputs, AppError> {
    Ok((
        state.store.get_pull_request(id)?,
        state.store.merge_queue(id)?,
        state.store.bot_comment_counts()?.get(&id).copied(),
    ))
}

/// A pull request named by a URL in the search field.
///
/// A stored row is returned as it is. Anything else is read from GitHub for
/// the detail panel and is not written into the list.
#[tauri::command]
pub async fn lookup_pull_request(
    app: State<'_, std::sync::Arc<AppState>>,
    owner: String,
    name: String,
    number: u64,
) -> Result<crate::services::pr_link::PrLinkHit, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        let client = vcs_client(state)?;
        crate::services::pr_link::lookup(state, client.as_ref(), &owner, &name, number)
    })
    .await
}

/// Turns auto-merge on with `method` (`squash`, `merge`, `rebase`), or off
/// when `method` is null, and returns the refreshed overview.
#[tauri::command]
pub async fn set_auto_merge(
    app: State<'_, std::sync::Arc<AppState>>,
    id: i64,
    method: Option<String>,
) -> Result<PrOverview, AppError> {
    let method =
        match method.as_deref() {
            None => None,
            Some(name) => Some(MergeMethod::parse(name).ok_or_else(|| {
                AppError::new("validation", format!("unknown merge method {name}"))
            })?),
        };
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        let pr = stored_pr(state, PrId(id))?;
        let overview = with_vcs(state, |provider| {
            overview::set_auto_merge(&state.store, provider, &pr, method)
        })?;
        state::note_list_changed(state);
        present_overview(state, overview)
    })
    .await
}

/// Closes the pull requests in `ids`. A non-empty `comment` is posted on
/// each open one first. The branch is left in place. One failure does not
/// stop the others; each report says what happened.
#[tauri::command]
pub async fn close_pull_requests(
    app: State<'_, std::sync::Arc<AppState>>,
    ids: Vec<i64>,
    comment: Option<String>,
) -> Result<Vec<pr_nexus_core::close::CloseReport>, AppError> {
    let ids: Vec<PrId> = ids.into_iter().map(PrId).collect();
    let comment = comment.unwrap_or_default();
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        let reports = with_vcs(state, |provider| {
            pr_nexus_core::close::close_pull_requests(&state.store, provider, &ids, &comment)
        })?;
        state::note_list_changed(state);
        Ok(reports)
    })
    .await
}

/// Which of `ids` would be approved, read fresh from GitHub (§8.2 Approve pull requests).
/// Sends nothing.
#[tauri::command]
pub async fn preview_approvals(
    app: State<'_, std::sync::Arc<AppState>>,
    ids: Vec<i64>,
) -> Result<Vec<pr_nexus_core::approve::ApprovalPreview>, AppError> {
    let ids: Vec<PrId> = ids.into_iter().map(PrId).collect();
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        with_vcs(state, |provider| {
            pr_nexus_core::approve::preview(&state.store, provider, &ids)
        })
    })
    .await
}

/// Approves each target's previewed head commit, with `comment` as the
/// review body when it is not blank. The UI confirms first. One failure
/// does not stop the others; each report says what happened.
#[tauri::command]
pub async fn approve_pull_requests(
    app: State<'_, std::sync::Arc<AppState>>,
    targets: Vec<pr_nexus_core::approve::ApproveTarget>,
    comment: Option<String>,
) -> Result<Vec<pr_nexus_core::approve::ApproveReport>, AppError> {
    let comment = comment.unwrap_or_default();
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        let reports = with_vcs(state, |provider| {
            pr_nexus_core::approve::approve(&state.store, provider, &targets, &comment)
        })?;
        state::note_list_changed(state);
        Ok(reports)
    })
    .await
}

/// Adds the pull request to its base branch's merge queue and returns the
/// refreshed overview. The UI confirms first. Never called by sync.
#[tauri::command]
pub async fn enqueue_pull_request(
    app: State<'_, std::sync::Arc<AppState>>,
    id: i64,
) -> Result<PrOverview, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        let pr = stored_pr(state, PrId(id))?;
        let overview = with_vcs(state, |provider| {
            pr_nexus_core::merge_queue::enqueue(&state.store, provider, &pr)
        })?;
        state::note_list_changed(state);
        present_overview(state, overview)
    })
    .await
}

/// Removes the pull request from the merge queue and returns the refreshed
/// overview. The UI confirms first.
#[tauri::command]
pub async fn dequeue_pull_request(
    app: State<'_, std::sync::Arc<AppState>>,
    id: i64,
) -> Result<PrOverview, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        let pr = stored_pr(state, PrId(id))?;
        let overview = with_vcs(state, |provider| {
            pr_nexus_core::merge_queue::dequeue(&state.store, provider, &pr)
        })?;
        state::note_list_changed(state);
        present_overview(state, overview)
    })
    .await
}

/// Adds each selected pull request whose base branch requires a merge queue.
/// Ineligible ones are skipped with a short reason. One failure does not
/// stop the others. The UI confirms first.
#[tauri::command]
pub async fn enqueue_pull_requests(
    app: State<'_, std::sync::Arc<AppState>>,
    ids: Vec<i64>,
) -> Result<Vec<pr_nexus_core::merge_queue::QueueReport>, AppError> {
    let ids: Vec<PrId> = ids.into_iter().map(PrId).collect();
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        let reports = with_vcs(state, |provider| {
            pr_nexus_core::merge_queue::enqueue_pull_requests(&state.store, provider, &ids)
        })?;
        state::note_list_changed(state);
        Ok(reports)
    })
    .await
}

/// Merges the pull request now with `method` (`squash`, `merge`, `rebase`)
/// and returns the refreshed overview. The UI confirms first.
#[tauri::command]
pub async fn merge_pr(
    app: State<'_, std::sync::Arc<AppState>>,
    id: i64,
    method: String,
) -> Result<PrOverview, AppError> {
    let method = MergeMethod::parse(&method)
        .ok_or_else(|| AppError::new("validation", format!("unknown merge method {method}")))?;
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        let pr = stored_pr(state, PrId(id))?;
        let overview = with_vcs(state, |provider| {
            overview::merge(&state.store, provider, &pr, method)
        })?;
        state::note_list_changed(state);
        present_overview(state, overview)
    })
    .await
}

/// The detail panel's Branch card. `refresh: false` reuses the cached
/// overview; the behind count is compared only here, never during sync.
#[tauri::command]
pub async fn pr_branch_status(
    app: State<'_, std::sync::Arc<AppState>>,
    id: i64,
    refresh: bool,
) -> Result<pr_nexus_core::branch::BranchStatus, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        if refresh {
            crate::services::branch::branch_status(state, id)
        } else {
            crate::services::branch::branch_status_cached(state, id)
        }
    })
    .await
}

/// Updates the pull request's branch from its base with `method` (`merge`
/// or `rebase`) and returns the refreshed overview and Branch card. The UI
/// confirms a rebase first.
#[tauri::command]
pub async fn update_pr_branch(
    app: State<'_, std::sync::Arc<AppState>>,
    id: i64,
    method: String,
) -> Result<pr_nexus_core::branch::BranchUpdate, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || crate::services::branch::update_branch(app.inner().as_ref(), id, &method))
        .await
}

/// Converts the pull request to a draft (`draft: true`) or marks it ready
/// for review, and returns the refreshed overview.
#[tauri::command]
pub async fn set_pr_draft(
    app: State<'_, std::sync::Arc<AppState>>,
    id: i64,
    draft: bool,
) -> Result<PrOverview, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        let pr = stored_pr(state, PrId(id))?;
        let overview = with_vcs(state, |provider| {
            overview::set_draft(&state.store, provider, &pr, draft)
        })?;
        // The next Slack preview must recompute readiness from the updated row.
        crate::slack::lock(&state.owners).remove(&id);
        state::note_list_changed(state);
        present_overview(state, overview)
    })
    .await
}

pub(crate) fn detail_dto(id: PrId, report: OwnershipReport) -> PrDetail {
    use pr_nexus_core::domain::{Readiness, TeamRef};
    use pr_nexus_core::providers::ClassicProtection;
    let names = |teams: &[TeamRef]| teams.iter().map(ToString::to_string).collect::<Vec<_>>();
    let (readiness, readiness_notes) = match &report.readiness {
        Readiness::Ready { notes } => ("ready", notes.clone()),
        Readiness::Blocked { reasons } => ("blocked", reasons.clone()),
        Readiness::Unknown { reasons } => ("unknown", reasons.clone()),
    };
    let explanations =
        crate::explain::explanations(&report, readiness == "blocked", &readiness_notes);
    let decision = report.decision;
    PrDetail {
        id: id.0,
        readiness: readiness.into(),
        readiness_notes,
        head_sha: report.head_sha,
        base_ref: report.base_ref,
        codeowners_path: report.codeowners_path,
        codeowners_error: report.codeowners_error,
        codeowners_required: match decision.codeowners_required {
            pr_nexus_core::domain::Tri::True => "true",
            pr_nexus_core::domain::Tri::False => "false",
            pr_nexus_core::domain::Tri::Unknown => "unknown",
        }
        .into(),
        code_owner_review_pending: report.code_owner_review_pending,
        mandatory_teams: names(&decision.mandatory_teams),
        optional_teams: names(&decision.optional_teams),
        approved_teams: names(&decision.approved_teams),
        candidate_teams: names(&decision.candidate_teams),
        attribution_unknown: decision
            .review_attribution_unknown
            .into_iter()
            .map(|gap| TeamGap {
                team: gap.team.to_string(),
                reasons: gap.reasons,
            })
            .collect(),
        requested_teams: decision.requested_teams_informational,
        users_ignored: decision.users_ignored_for_slack,
        explanations,
        files: report
            .files
            .into_iter()
            .map(|file| FileOwners {
                path: file.path,
                teams: names(&file.teams),
            })
            .collect(),
        owner_groups: report
            .owner_groups
            .iter()
            .map(|marked| OwnerGroupDto {
                id: marked.group.id.clone(),
                pattern: marked.group.pattern.clone(),
                teams: names(&marked.group.teams),
                users: marked.group.users.clone(),
                satisfied: marked.satisfied,
            })
            .collect(),
        files_truncated: report.files_truncated,
        rules_error: report.rules_error,
        protection: match report.protection {
            ClassicProtection::Present {
                require_code_owner_reviews: true,
            } => "Branch protection requires code-owner reviews".into(),
            ClassicProtection::Present {
                require_code_owner_reviews: false,
            } => "Branch protection does not require code-owner reviews".into(),
            ClassicProtection::Absent => "No classic branch protection".into(),
            ClassicProtection::Unknown { reason } => format!("Unknown: {reason}"),
        },
        from_cache: report.from_cache,
    }
}

#[tauri::command]
pub async fn load_view_state(
    app: State<'_, std::sync::Arc<AppState>>,
    view_key: String,
) -> Result<Option<String>, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        Ok(state
            .store
            .get_view_state(view_key)?
            .map(|entry| entry.state_json))
    })
    .await
}

#[tauri::command]
pub async fn save_view_state(
    app: State<'_, std::sync::Arc<AppState>>,
    view_key: String,
    state_json: String,
) -> Result<(), AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        state.store.put_view_state(ViewState {
            view_key,
            state_json,
            updated_at: Utc::now(),
        })?;
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn list_sidebar_views(
    app: State<'_, std::sync::Arc<AppState>>,
) -> Result<Vec<pr_nexus_core::view_rule::SidebarView>, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        Ok(pr_nexus_core::view_rule::load_views(&state.store)?)
    })
    .await
}

#[tauri::command]
pub async fn save_sidebar_views(
    app: State<'_, std::sync::Arc<AppState>>,
    views: Vec<pr_nexus_core::view_rule::SidebarView>,
) -> Result<Vec<pr_nexus_core::view_rule::SidebarView>, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        Ok(pr_nexus_core::view_rule::save_views(&state.store, views)?)
    })
    .await
}

#[tauri::command]
pub async fn sidebar_collapse(
    app: State<'_, std::sync::Arc<AppState>>,
) -> Result<pr_nexus_core::view_rule::SidebarCollapse, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        Ok(pr_nexus_core::view_rule::load_collapse(&state.store)?)
    })
    .await
}

#[tauri::command]
pub async fn save_sidebar_collapse(
    app: State<'_, std::sync::Arc<AppState>>,
    collapse: pr_nexus_core::view_rule::SidebarCollapse,
) -> Result<pr_nexus_core::view_rule::SidebarCollapse, AppError> {
    let app = blocking::Handle::new(&app);
    blocking::run(move || {
        let state = app.inner().as_ref();
        Ok(pr_nexus_core::view_rule::save_collapse(
            &state.store,
            collapse,
        )?)
    })
    .await
}

pub(crate) fn indicator(
    request: pr_nexus_core::domain::ReviewRequest,
    workspaces: &[pr_nexus_core::review::route::Workspace],
) -> SlackIndicator {
    let ws = pr_nexus_core::review::route::find(
        workspaces,
        request.team_id.as_deref(),
        &request.workspace,
    );
    let workspace_name = ws.map_or_else(|| request.workspace.clone(), |ws| ws.label().to_owned());
    let workspace_disabled = ws.is_some_and(|ws| !ws.enabled);
    SlackIndicator {
        team_id: request.team_id.clone(),
        workspace_name,
        workspace_disabled,
        requested_at: request.requested_at.to_rfc3339(),
        last_bumped_at: request.last_bumped_at.map(|value| value.to_rfc3339()),
        bump_count: request.bump_count,
        workspace: request.workspace,
        channel_id: request.channel_id,
        channel_name: request.channel_name,
        permalink: request.permalink,
        root_ts: request.root_ts,
        source: request.source.as_str().to_owned(),
    }
}

fn review_wait_of(
    pr: &PullRequest,
    clock: Option<&pr_nexus_core::review_clock::ReviewClock>,
    viewer_login: &str,
    teams: &pr_nexus_core::store::ViewerTeams,
) -> Option<ReviewWaitDto> {
    let stamp =
        pr_nexus_core::review_clock::review_stamp(&pr_nexus_core::review_clock::StampQuery {
            clock,
            pending: &pr.requested_reviewers,
            involvement: pr.involvement,
            viewer: viewer_login,
            teams: &teams.teams,
            teams_known: teams.known,
            created_at: pr.created_at,
        })?;
    Some(ReviewWaitDto {
        at: stamp.at.to_rfc3339(),
        exact: stamp.exact,
        basis: stamp.basis.as_str().to_owned(),
    })
}

fn attention_flags<'a>(
    state: &AppState,
    prs: impl IntoIterator<Item = &'a PullRequest>,
) -> Result<HashMap<PrId, AttentionFlags>, AppError> {
    let current: Vec<PrActivity> = prs.into_iter().map(PrActivity::from_pull_request).collect();
    state
        .store
        .sync_attention(&current, Utc::now())
        .map_err(Into::into)
}

/// A list row for a pull request that was read for the panel and not stored.
pub(crate) fn row_for_untracked(pr: &PullRequest) -> ListRow {
    ListRow {
        id: 0,
        number: pr.number,
        title: pr.title.clone(),
        url: pr.url.clone(),
        owner: pr.repo.owner.clone(),
        repo: format!("{}/{}", pr.repo.owner, pr.repo.name),
        author_login: pr.author_login.clone(),
        head_ref: pr.head_ref.clone(),
        base_ref: pr.base_ref.clone(),
        stack: None,
        is_draft: pr.is_draft,
        state: pr.state.as_str().to_owned(),
        checks: pr.checks.as_str().to_owned(),
        failing_checks: None,
        review_decision: pr.review_decision.map(|value| value.as_str().to_owned()),
        unresolved_threads: pr.unresolved_threads,
        total_threads: pr.total_threads,
        involvement: pr.involvement.bits(),
        updated_at: pr.updated_at.to_rfc3339(),
        created_at: pr.created_at.to_rfc3339(),
        hidden: false,
        starred: false,
        unread: false,
        muted: false,
        snoozed: false,
        project_ids: Vec::new(),
        readiness: "unknown".into(),
        readiness_notes: Vec::new(),
        conflicts: pr.mergeable == pr_nexus_core::domain::Mergeable::Conflicting
            || pr.merge_state == pr_nexus_core::domain::MergeStateStatus::Dirty,
        merge_state: pr.merge_state.as_str().to_owned(),
        merge_queue: None,
        reviewers_requested: !pr.requested_reviewers.is_empty(),
        pending_reviewers: pending_reviewers(&pr.requested_reviewers),
        owner_teams: Vec::new(),
        assignees: pr
            .assignees
            .iter()
            .map(|person| AssigneeDto {
                login: person.login.clone(),
                name: person.name.clone().unwrap_or_default(),
            })
            .collect(),
        slack: None,
        bot_comments: 0,
        review_wait: None,
        dismissed_reviews: Vec::new(),
    }
}

fn to_item(
    facts: &mut ListFacts,
    workspaces: &[pr_nexus_core::review::route::Workspace],
    pr: &PullRequest,
    flag: bool,
    attention: Option<AttentionFlags>,
    viewer_login: &str,
    teams: &pr_nexus_core::store::ViewerTeams,
) -> listing::Item {
    let attention = attention.unwrap_or_default();
    let links = facts.links.remove(&pr.id).unwrap_or_default();
    let request = facts.active_requests.remove(&pr.id);
    let slack_requested_ms = request
        .as_ref()
        .map_or(0, |request| request.requested_at.timestamp_millis());
    let slack_stamp_ms = request.as_ref().map(|request| {
        request
            .last_bumped_at
            .unwrap_or(request.requested_at)
            .timestamp_millis()
    });
    let readiness = ownership::cached_readiness_with(facts.ownership.get(&pr.id), pr, flag);
    let (label, notes) = match readiness {
        pr_nexus_core::domain::Readiness::Ready { notes } => ("ready", notes),
        pr_nexus_core::domain::Readiness::Blocked { reasons } => ("blocked", reasons),
        pr_nexus_core::domain::Readiness::Unknown { reasons } => ("unknown", reasons),
    };
    listing::Item {
        row: ListRow {
            id: pr.id.0,
            number: pr.number,
            title: pr.title.clone(),
            url: pr.url.clone(),
            owner: pr.repo.owner.clone(),
            repo: format!("{}/{}", pr.repo.owner, pr.repo.name),
            author_login: pr.author_login.clone(),
            head_ref: pr.head_ref.clone(),
            base_ref: pr.base_ref.clone(),
            stack: None,
            is_draft: pr.is_draft,
            state: pr.state.as_str().to_owned(),
            checks: pr.checks.as_str().to_owned(),
            failing_checks: facts.failing_checks.get(&pr.id).cloned(),
            review_decision: pr.review_decision.map(|value| value.as_str().to_owned()),
            unresolved_threads: pr.unresolved_threads,
            total_threads: pr.total_threads,
            involvement: pr.involvement.bits(),
            updated_at: pr.updated_at.to_rfc3339(),
            created_at: pr.created_at.to_rfc3339(),
            hidden: pr.hidden,
            starred: facts.starred.contains(&pr.id),
            unread: attention.unread,
            muted: attention.muted,
            snoozed: attention.snoozed,
            project_ids: links
                .into_iter()
                .filter(|link| !matches!(link.source, LinkSource::Excluded))
                .map(|link| link.project.0)
                .collect(),
            readiness: label.into(),
            readiness_notes: notes,
            conflicts: pr.mergeable == pr_nexus_core::domain::Mergeable::Conflicting
                || pr.merge_state == pr_nexus_core::domain::MergeStateStatus::Dirty,
            merge_state: pr.merge_state.as_str().to_owned(),
            merge_queue: facts.merge_queues.get(&pr.id).cloned(),
            reviewers_requested: !pr.requested_reviewers.is_empty(),
            pending_reviewers: pending_reviewers(&pr.requested_reviewers),
            owner_teams: ownership::cached_owner_teams(facts.ownership.get(&pr.id), pr)
                .unwrap_or_default(),
            assignees: pr
                .assignees
                .iter()
                .map(|person| AssigneeDto {
                    login: person.login.clone(),
                    name: person.name.clone().unwrap_or_default(),
                })
                .collect(),
            slack: request.map(|request| indicator(request, workspaces)),
            bot_comments: 0,
            review_wait: review_wait_of(pr, facts.clocks.get(&pr.id), viewer_login, teams),
            dismissed_reviews: dismissed_reviews_of(
                pr,
                facts.clocks.get(&pr.id),
                facts
                    .rereview_asks
                    .get(&pr.id)
                    .map_or(&[][..], Vec::as_slice),
                viewer_login,
            ),
        },
        updated_ms: pr.updated_at.timestamp_millis(),
        created_ms: pr.created_at.timestamp_millis(),
        slack_requested_ms,
        slack_stamp_ms,
    }
}

fn reqwest_client() -> Result<reqwest::blocking::Client, AppError> {
    reqwest::blocking::Client::builder()
        .user_agent("pr-nexus")
        .timeout(github::REQUEST_TIMEOUT)
        .build()
        .map_err(|err| AppError::new("network", err.to_string()))
}

#[tauri::command]
pub async fn open_external(
    app: tauri::AppHandle,
    state: State<'_, std::sync::Arc<AppState>>,
    url: String,
) -> Result<(), AppError> {
    let state = blocking::Handle::new(&state);
    blocking::run(move || {
        if !external_url_allowed(&url) && !stored_jira_link(state.inner().as_ref(), &url)? {
            return Err(AppError::new("validation", "That link cannot be opened"));
        }
        app.opener()
            .open_url(url, None::<&str>)
            .map_err(|err| AppError::new("network", err.to_string()))
    })
    .await
}

/// `url` is exactly the link a project's JIRA chip opens (§8), so a JIRA
/// host the user saved opens, and no other host does.
fn stored_jira_link(state: &AppState, url: &str) -> Result<bool, AppError> {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return Ok(false);
    }
    let base = settings::jira_base_url(&state.store)?;
    Ok(state
        .store
        .all_jira_links()?
        .values()
        .flatten()
        .any(|link| pr_nexus_core::jira::href(&link.key, &link.url, &base).as_deref() == Some(url)))
}

/// GitHub, Slack web (`*.slack.com`, by parsed host) and the Slack app scheme.
fn external_url_allowed(url: &str) -> bool {
    if url.starts_with("https://github.com/") || url.starts_with("slack://") {
        return true;
    }
    let Ok(parsed) = tauri::Url::parse(url) else {
        return false;
    };
    parsed.scheme() == "https"
        && parsed
            .host_str()
            .is_some_and(|host| host == "slack.com" || host.ends_with(".slack.com"))
}

#[cfg(test)]
mod tests {
    use chrono::Duration;
    use pr_nexus_core::domain::{Involvement, PrState, RepoRef, Repository};

    use super::*;

    /// Demo data plus `acme/service-ssp`: #123 authored, #124 to review, #125 merged.
    fn state_with_hyphenated_repo() -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::open(dir.path().join("pr-nexus.db")).unwrap();
        crate::demo::seed_if_empty(&state.store).unwrap();
        let account = state::github_account(&state.store).unwrap().unwrap();
        let template = state
            .store
            .list_pull_requests_for_account(account.id)
            .unwrap()
            .remove(0);
        let repo = state
            .store
            .upsert_repository(Repository {
                id: 0,
                account_id: account.id,
                owner: "acme".into(),
                name: "service-ssp".into(),
                node_id: Some("R_ssp".into()),
                default_branch: Some("main".into()),
                archived: false,
            })
            .unwrap();
        let specs = [
            (
                123,
                "fix(bids): v2.1 time-outs on /auction #9",
                Involvement::AUTHOR,
                PrState::Open,
            ),
            (
                124,
                "Tune the floor",
                Involvement::REVIEW_REQUESTED,
                PrState::Open,
            ),
            (
                125,
                "Drop the old floor",
                Involvement::AUTHOR,
                PrState::Merged,
            ),
        ];
        for (number, title, involvement, pr_state) in specs {
            let mut pr = template.clone();
            pr.id = PrId(0);
            pr.remote.id = format!("PR_ssp_{number}");
            pr.repo = RepoRef {
                host: "github.com".into(),
                owner: "acme".into(),
                name: "service-ssp".into(),
            };
            pr.number = number;
            pr.title = title.into();
            pr.url = format!("https://github.com/acme/service-ssp/pull/{number}");
            pr.head_ref = format!("feat/ssp-{number}");
            pr.author_login = "grace-h".into();
            pr.involvement = involvement;
            pr.state = pr_state;
            pr.updated_at = Utc::now() - Duration::hours(1);
            state.store.upsert_pull_request(repo.id, pr).unwrap();
        }
        (dir, state)
    }

    #[test]
    fn disconnect_github_drops_the_account_its_token_and_its_pull_requests() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("pr-nexus.db"), false);
        crate::demo::seed_if_empty(&state.store).unwrap();
        let account = state::github_account(&state.store).unwrap().unwrap();
        state.vault.set("github:old", "token").unwrap();
        state
            .store
            .upsert_account(Account {
                keychain_key: Some("github:old".into()),
                ..account.clone()
            })
            .unwrap();
        settings::set_sso_orgs(&state.store, &["acme".into()]).unwrap();
        assert!(
            !state
                .store
                .list_pull_requests_for_account(account.id)
                .unwrap()
                .is_empty()
        );

        disconnect_github_now(&state).unwrap();

        assert!(state::github_accounts(&state.store).unwrap().is_empty());
        assert_eq!(state.vault.get("github:old").unwrap(), None);
        assert!(
            state
                .store
                .list_pull_requests_for_account(account.id)
                .unwrap()
                .is_empty()
        );
        assert!(settings::sso_orgs(&state.store).unwrap().is_empty());
    }

    #[test]
    fn connecting_another_github_account_replaces_the_current_one() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("pr-nexus.db"), false);
        crate::demo::seed_if_empty(&state.store).unwrap();
        let old = state::github_account(&state.store).unwrap().unwrap();
        state.vault.set("github:old", "token").unwrap();
        let old = state
            .store
            .upsert_account(Account {
                keychain_key: Some("github:old".into()),
                ..old
            })
            .unwrap();

        // The same account again keeps its row and its pull requests.
        let same = keep_only_github_account(&state, old.clone()).unwrap();
        assert_eq!(same.id, old.id);
        assert!(
            !state
                .store
                .list_pull_requests_for_account(old.id)
                .unwrap()
                .is_empty()
        );

        let new = keep_only_github_account(
            &state,
            Account {
                id: AccountId(0),
                external_id: "U_grace".into(),
                login: "grace".into(),
                display_name: "grace".into(),
                keychain_key: Some("github:U_grace".into()),
                ..old.clone()
            },
        )
        .unwrap();

        let accounts = state::github_accounts(&state.store).unwrap();
        assert_eq!(
            accounts.iter().map(|a| a.id).collect::<Vec<_>>(),
            vec![new.id]
        );
        assert_eq!(state.vault.get("github:old").unwrap(), None);
        assert!(
            state
                .store
                .list_pull_requests_for_account(old.id)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn disconnect_github_keeps_slack_and_drops_notes_and_slack_request_history() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("pr-nexus.db"), false);
        crate::demo::seed_if_empty(&state.store).unwrap();
        let account = state::github_account(&state.store).unwrap().unwrap();
        let slack = state
            .store
            .insert_account(Account {
                id: AccountId(0),
                kind: AccountKind::Slack,
                display_name: "Acme".into(),
                host: "acme.slack.com".into(),
                external_id: "T_ACME".into(),
                slack_workspace: Some("acme".into()),
                login: "ada".into(),
                auth_mode: AuthMode::SlackMcpOauth,
                keychain_key: Some("slack:T_ACME".into()),
                created_at: Utc::now(),
            })
            .unwrap();
        state.vault.set("slack:T_ACME", "slack-token").unwrap();
        let prs = state
            .store
            .list_pull_requests_for_account(account.id)
            .unwrap();
        let with_history = prs
            .iter()
            .find(|pr| !state.store.list_review_requests(pr.id).unwrap().is_empty())
            .expect("demo seeds a Slack review request")
            .id;
        state
            .store
            .set_pr_note(with_history, "note".into(), Utc::now())
            .unwrap();

        disconnect_github_now(&state).unwrap();

        assert!(state.store.pr_note(with_history).unwrap().is_none());
        assert!(
            state
                .store
                .list_review_requests(with_history)
                .unwrap()
                .is_empty()
        );
        let accounts = state.store.list_accounts().unwrap();
        assert_eq!(
            accounts.iter().map(|a| a.id).collect::<Vec<_>>(),
            vec![slack.id]
        );
        assert!(state.vault.get("slack:T_ACME").unwrap().is_some());
    }

    #[test]
    fn reconnecting_the_same_github_account_with_gh_forgets_its_stored_token() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("pr-nexus.db"), false);
        crate::demo::seed_if_empty(&state.store).unwrap();
        let old = state::github_account(&state.store).unwrap().unwrap();
        state.vault.set("github:old", "token").unwrap();
        let old = state
            .store
            .upsert_account(Account {
                keychain_key: Some("github:old".into()),
                ..old
            })
            .unwrap();

        // Switched to gh: the row no longer points at the stored token.
        let gh = keep_only_github_account(
            &state,
            Account {
                auth_mode: AuthMode::GhCli,
                keychain_key: None,
                ..old.clone()
            },
        )
        .unwrap();
        assert_eq!(gh.id, old.id);
        assert_eq!(state.vault.get("github:old").unwrap(), None);
        assert!(
            !state
                .store
                .list_pull_requests_for_account(old.id)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn disconnecting_github_twice_is_harmless() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("pr-nexus.db"), false);
        crate::demo::seed_if_empty(&state.store).unwrap();
        disconnect_github_now(&state).unwrap();
        // Nothing left to drop: a second disconnect is a no-op.
        disconnect_github_now(&state).unwrap();
        assert!(state::github_accounts(&state.store).unwrap().is_empty());
    }

    fn request(view_key: &str, query: &str) -> listing::PageRequest {
        let now = Utc::now();
        listing::PageRequest {
            view_key: view_key.into(),
            grouping: "repository".into(),
            ordering: "updated".into(),
            direction: "desc".into(),
            filters: listing::FiltersDto::default(),
            query: query.into(),
            collapsed: Vec::new(),
            cursor: None,
            limit: 50,
            now,
            day_start: now - Duration::hours(12),
            week_start: now - Duration::days(7),
            github_ids: None,
            github_any_state: false,
            review_sla_hours: 48,
            review_sla_working_days: false,
            tz_offset_minutes: 0,
            view_rule: String::new(),
            due_ids: Vec::new(),
            viewer_login: String::new(),
            view_parent: None,
            pr_link: None,
        }
    }

    fn numbers(page: &listing::PageDto) -> Vec<u64> {
        let mut numbers: Vec<u64> = page
            .entries
            .iter()
            .filter_map(|entry| entry.row.as_ref().map(|row| row.number))
            .collect();
        numbers.sort_unstable();
        numbers
    }

    #[test]
    fn a_bump_rule_still_lists_due_bumps() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("pr-nexus.db"), true);
        crate::demo::seed_if_empty(&state.store).unwrap();
        settings::put_json(&state.store, settings::BUMP_DUE_HOURS, &1).unwrap();
        settings::put_json(&state.store, settings::BUMP_DUE_WORKING_DAYS, &false).unwrap();
        let mut due = request("bumps_due", "");
        due.view_rule = pr_nexus_core::view_rule::BUMP_QUERY.into();
        assert_eq!(numbers(&projects::page_for(&state, &due).unwrap()), [1]);
        due.view_rule = "is:open author:@me".into();
        assert!(numbers(&projects::page_for(&state, &due).unwrap()).contains(&1));
    }

    #[test]
    fn search_finds_repos_by_name_owner_partial_and_punctuation() {
        let (_dir, state) = state_with_hyphenated_repo();
        for query in [
            "service-ssp",
            "Service-SSP",
            "acme/service-ssp",
            "ssp",
            "service-s",
            "service\u{2011}ssp",
            "fix(bids):",
            "v2.1",
            "/auction",
            "#9",
            "#123",
            "123",
            "feat/ssp-123",
            "grace-h",
        ] {
            let page = projects::page_for(&state, &request("mine", query)).unwrap();
            assert_eq!(numbers(&page), vec![123], "{query}");
            let ids: Vec<i64> = listing_ids(&page);
            assert_eq!(ids.len(), 1, "{query}: select-all ids follow the search");
        }
        let widgets = projects::page_for(&state, &request("mine", "acme/widgets")).unwrap();
        assert_eq!(numbers(&widgets), vec![1, 2, 3]);
    }

    #[test]
    fn an_empty_search_says_where_the_matches_are() {
        let (_dir, state) = state_with_hyphenated_repo();
        let mine = projects::page_for(&state, &request("mine", "floor")).unwrap();
        assert!(mine.entries.iter().all(|entry| entry.row.is_none()));
        let elsewhere = mine.elsewhere.unwrap();
        assert_eq!(
            elsewhere.views,
            vec![listing::ViewCount {
                view_key: "to_review".into(),
                count: 1
            }]
        );
        assert_eq!(elsewhere.finished, 1);
        assert_eq!(elsewhere.filtered, 0);

        let mut with_closed = request("mine", "floor");
        with_closed.filters.archived = true;
        let page = projects::page_for(&state, &with_closed).unwrap();
        assert_eq!(numbers(&page), vec![125]);
        assert_eq!(page.summary.finished, 1);

        let to_review = projects::page_for(&state, &request("to_review", "service-ssp")).unwrap();
        assert_eq!(numbers(&to_review), vec![124]);
        assert_eq!(to_review.elsewhere.unwrap().views[0].count, 1);
        assert!(
            projects::page_for(&state, &request("mine", ""))
                .unwrap()
                .elsewhere
                .is_none()
        );
    }

    fn listing_ids(page: &listing::PageDto) -> Vec<i64> {
        let mut ids: Vec<i64> = page
            .sections
            .iter()
            .flat_map(|section| section.ids.iter().copied())
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    #[test]
    fn demo_draft_toggle_updates_the_row_and_the_overview() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::open(dir.path().join("pr-nexus.db")).unwrap();
        crate::demo::seed_if_empty(&state.store).unwrap();
        let account = state::github_account(&state.store).unwrap().unwrap();
        let pr = state
            .store
            .list_pull_requests_for_account(account.id)
            .unwrap()
            .into_iter()
            .find(|pr| pr.state == PrState::Open)
            .unwrap();
        for draft in [!pr.is_draft, pr.is_draft] {
            let fresh =
                overview::set_draft(&state.store, &crate::demo::DemoProvider, &pr, draft).unwrap();
            assert_eq!(fresh.is_draft, draft);
            let row = state.store.get_pull_request(pr.id).unwrap().unwrap();
            assert_eq!(row.is_draft, draft);
        }
    }

    #[test]
    fn an_unchanged_live_overview_leaves_the_list_revision() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("pr-nexus.db"), true);
        crate::demo::seed_if_empty(&state.store).unwrap();
        let account = state::github_account(&state.store).unwrap().unwrap();
        let pr = state
            .store
            .list_pull_requests_for_account(account.id)
            .unwrap()
            .remove(0);
        let revision = || state.sync.lock().unwrap().revision;

        let start = revision();
        refresh_overview(&state, pr.id).unwrap();
        assert_eq!(
            revision(),
            start + 1,
            "the first read adds the bot-comment count the row shows"
        );
        refresh_overview(&state, pr.id).unwrap();
        assert_eq!(
            revision(),
            start + 1,
            "a second read with the same answer must not reload the list"
        );
    }

    #[test]
    fn a_detail_refresh_that_hits_a_rate_limit_shows_the_stored_overview() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("pr-nexus.db"), true);
        crate::demo::seed_if_empty(&state.store).unwrap();
        let account = state::github_account(&state.store).unwrap().unwrap();
        let prs = state
            .store
            .list_pull_requests_for_account(account.id)
            .unwrap();
        let limited = || AppError::new("rate_limited", "GitHub secondary rate limit");
        // Nothing stored yet: the rate limit is reported.
        let bare = prs
            .iter()
            .find(|pr| overview::cached(&state.store, pr.id).unwrap().is_none())
            .expect("a demo PR without a stored overview");
        assert!(refresh_or_stored(&state, bare.id, || Err(limited())).is_err());
        // Once read, the stored overview is shown instead.
        refresh_overview(&state, bare.id).unwrap();
        let stored = overview::cached(&state.store, bare.id).unwrap().unwrap();
        let shown = refresh_or_stored(&state, bare.id, || Err(limited()))
            .unwrap()
            .unwrap();
        assert_eq!(shown.head_sha, stored.head_sha);
        // Other errors are not hidden.
        assert!(
            refresh_or_stored(&state, bare.id, || Err(AppError::new("not_found", "gone"))).is_err()
        );
        // A live answer is returned as is.
        let live =
            refresh_or_stored(&state, bare.id, || refresh_overview(&state, bare.id)).unwrap();
        assert!(live.is_some());
    }

    #[test]
    fn list_items_cache_reuses_a_revision_and_drops_it_after_a_write() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("pr-nexus.db"), true);
        crate::demo::seed_if_empty(&state.store).unwrap();
        let first = list_items(&state).unwrap();
        let second = list_items(&state).unwrap();
        assert!(
            Arc::ptr_eq(&first, &second),
            "an unchanged store reuses the built rows"
        );
        let account = state::github_account(&state.store).unwrap().unwrap();
        let repos = state.store.list_repositories(account.id).unwrap();
        let mut pr = state
            .store
            .list_pull_requests_for_account(account.id)
            .unwrap()
            .remove(0);
        let repo = repos
            .iter()
            .find(|repo| repo.owner == pr.repo.owner && repo.name == pr.repo.name)
            .unwrap();
        pr.title = "Renamed latch".into();
        state.store.upsert_pull_request(repo.id, pr).unwrap();
        let third = list_items(&state).unwrap();
        assert!(
            !Arc::ptr_eq(&first, &third),
            "a write moves the store revision and rebuilds"
        );
        assert!(third.iter().any(|item| item.row.title == "Renamed latch"));
    }

    #[test]
    #[allow(clippy::print_stderr)]
    fn list_page_over_five_hundred_reuses_the_build() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("pr-nexus.db"), true);
        crate::demo::seed_if_empty(&state.store).unwrap();
        let account = state::github_account(&state.store).unwrap().unwrap();
        let template = state
            .store
            .list_pull_requests_for_account(account.id)
            .unwrap()
            .remove(0);
        let repo = state
            .store
            .list_repositories(account.id)
            .unwrap()
            .into_iter()
            .find(|repo| repo.owner == template.repo.owner && repo.name == template.repo.name)
            .unwrap();
        let overview = |number: u64| {
            format!(
                r#"{{"feedback":[{{"login":"dependabot[bot]","actor_bot":true,"kind":"issue","snippet":"bump {number}","url":"https://github.com/acme/widgets/pull/{number}","unresolved":false,"at":"2026-10-01T00:00:00Z"}},{{"login":"ada","actor_bot":false,"kind":"issue","snippet":"lgtm","url":"https://github.com/acme/widgets/pull/{number}#ada","unresolved":false,"at":"2026-10-02T00:00:00Z"}}]}}"#
            )
        };
        for index in 1..=500 {
            let number = 10_000 + index;
            let mut pr = template.clone();
            pr.id = PrId(0);
            pr.remote.id = format!("PR_bench_{index}");
            pr.number = number;
            pr.title = format!("Bench latch {index}");
            pr.url = format!("https://github.com/acme/widgets/pull/{number}");
            pr.head_ref = format!("bench-{index}");
            pr.updated_at = Utc::now();
            let saved = state.store.upsert_pull_request(repo.id, pr).unwrap();
            state
                .store
                .upsert_pr_overview(saved.id, overview(number), Utc::now())
                .unwrap();
        }

        let cold_started = std::time::Instant::now();
        let cold = projects::page_for(&state, &request("mine", "")).unwrap();
        let cold_ms = cold_started.elapsed().as_secs_f64() * 1_000.0;
        let warm_started = std::time::Instant::now();
        let warm = projects::page_for(&state, &request("mine", "")).unwrap();
        let warm_ms = warm_started.elapsed().as_secs_f64() * 1_000.0;

        let extra = pr_nexus_core::settings::bot_logins(&state.store).unwrap();
        let parse_started = std::time::Instant::now();
        let parsed: u64 = state
            .store
            .list_pr_overviews()
            .unwrap()
            .iter()
            .map(|(_, json)| u64::from(pr_nexus_core::bots::count_in_json(json, &extra)))
            .sum();
        let parse_ms = parse_started.elapsed().as_secs_f64() * 1_000.0;
        let stored_started = std::time::Instant::now();
        let stored: u64 = state
            .store
            .bot_comment_counts()
            .unwrap()
            .values()
            .map(|count| u64::from(*count))
            .sum();
        let stored_ms = stored_started.elapsed().as_secs_f64() * 1_000.0;
        assert_eq!(parsed, stored);
        assert_eq!(parsed, 500);

        let built = list_items(&state).unwrap();
        let again = list_items(&state).unwrap();
        assert!(Arc::ptr_eq(&built, &again));
        assert_eq!(
            built
                .iter()
                .filter(|item| item.row.title.starts_with("Bench latch"))
                .filter(|item| item.row.bot_comments == 1)
                .count(),
            500
        );
        assert!(!cold.entries.is_empty());
        assert_eq!(cold.summary.open, warm.summary.open);
        eprintln!(
            "list_page 500 cold {cold_ms:.2} ms, cached {warm_ms:.2} ms; bot counts parse {parse_ms:.2} ms, stored {stored_ms:.2} ms"
        );
    }

    #[test]
    fn a_stored_jira_link_opens_and_other_hosts_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("pr-nexus.db"), true);
        let project = projects::create_project(&state, "Rollout".into()).unwrap();
        settings::put_json(
            &state.store,
            settings::JIRA_BASE_URL,
            "https://acme-labs.atlassian.net",
        )
        .unwrap();
        for text in ["ACME-123", "https://tracker.example/browse/OPS-7"] {
            let input = crate::services::project_info::JiraLinkInput {
                text: Some(text.into()),
                key: String::new(),
                url: String::new(),
            };
            crate::services::project_info::add_jira_link(&state, project.id, input).unwrap();
        }
        let opens = |url: &str| stored_jira_link(&state, url).unwrap();
        assert!(opens("https://acme-labs.atlassian.net/browse/ACME-123"));
        assert!(opens("https://tracker.example/browse/OPS-7"));
        assert!(!opens("https://acme-labs.atlassian.net/browse/ACME-999"));
        assert!(!opens("https://evil.example/browse/ACME-123"));
        assert!(!opens("javascript:alert(1)"));
    }

    #[test]
    fn external_url_allowed_checks_the_slack_host() {
        assert!(external_url_allowed("https://github.com/o/r/pull/1"));
        assert!(external_url_allowed(
            "https://github.com/acme/widgets/pull/42#discussion_r1"
        ));
        assert!(external_url_allowed(
            "https://github.com/acme/pr-nexus/releases"
        ));
        assert!(external_url_allowed("https://api.slack.com/apps"));
        assert!(external_url_allowed(
            "https://team.slack.com/archives/C1/p1"
        ));
        // Review dialog, detail panel, and Slack context open these permalinks.
        assert!(external_url_allowed(
            "https://acme.slack.com/archives/C0123456789/p1700000500000200?thread_ts=1700000000.000100&cid=C0123456789"
        ));
        assert!(external_url_allowed(
            "https://acme-labs.enterprise.slack.com/archives/C0123456789/p1700000000000100"
        ));
        assert!(external_url_allowed("slack://channel?team=T1&id=C1"));
        assert!(!external_url_allowed("https://evil.example/a.slack.com/x"));
        assert!(!external_url_allowed(
            "https://evil.example/a.slack.com/archives/C0123456789/p1?thread_ts=1"
        ));
        assert!(!external_url_allowed("https://evilslack.com/x"));
        assert!(!external_url_allowed(
            "https://team.slack.com.evil.example/x"
        ));
        assert!(!external_url_allowed("http://team.slack.com/x"));
        assert!(!external_url_allowed("javascript:alert(1)"));
    }

    #[test]
    fn loaded_reviews_counts_open_visible_requests_and_follows_writes() {
        let (_dir, state) = state_with_hyphenated_repo();
        let account = state::github_account(&state.store).unwrap().unwrap();
        let prs = state
            .store
            .list_pull_requests_for_account(account.id)
            .unwrap();
        let open_requests = |prs: &[PullRequest]| {
            prs.iter()
                .filter(|pr| {
                    pr.state == PrState::Open
                        && !pr.hidden
                        && pr.involvement.contains(Involvement::REVIEW_REQUESTED)
                })
                .count()
        };
        let expected = open_requests(&prs);
        assert!(expected > 0);
        assert_eq!(sync_dto(&state).reviews.loaded, expected);
        let target = prs
            .iter()
            .find(|pr| pr.remote.id == "PR_ssp_124")
            .unwrap()
            .id;
        state.store.set_pull_request_hidden(target, true).unwrap();
        assert_eq!(sync_dto(&state).reviews.loaded, expected - 1);
    }
}
