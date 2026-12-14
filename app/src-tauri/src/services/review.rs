//! The single-PR Slack review flow: preview, then request or bump (§7.7).
//!
//! [`send`] takes a [`ChatSource`] so tests (and any other caller) can hand
//! in a fake Slack. The app passes [`LiveChats`].

use std::sync::Arc;

use chrono::Utc;
use pr_nexus_core::domain::PullRequest;
use pr_nexus_core::error::{CoreError, ProviderError};
use pr_nexus_core::ownership;
use pr_nexus_core::providers::ChatProvider;
use pr_nexus_core::review::lifecycle::{self, Action, Target};
use pr_nexus_core::review::route::{self, Workspace};
use pr_nexus_core::settings;

use crate::commands::{SlackIndicator, indicator};
use crate::error::AppError;
use crate::services::bulk::{self, fill_open_request};
use crate::slack::{
    ReviewPreview, ReviewTarget, any_usable, chat_for, labeled, load_pr, mark_rejected,
    pr_warnings, request_key, signed_in_account, slack_error, to_core, validate_target,
};
use crate::state::AppState;

/// Where Slack sessions come from. `key` is a team ID, else a domain.
pub trait ChatSource: Sync {
    fn chat(&self, state: &AppState, key: &str) -> Result<Arc<dyn ChatProvider>, AppError>;
}

/// The signed-in Slack MCP sessions (the demo chat in demo mode).
pub struct LiveChats;

impl ChatSource for LiveChats {
    fn chat(&self, state: &AppState, key: &str) -> Result<Arc<dyn ChatProvider>, AppError> {
        chat_for(state, key)
    }
}

/// What [`send`] would post for `pr_id` to `target`: a new request, or a bump
/// of the active one. Posts nothing.
pub fn preview(
    state: &AppState,
    pr_id: i64,
    target: ReviewTarget,
) -> Result<ReviewPreview, AppError> {
    preview_with(state, &LiveChats, pr_id, target)
}

/// [`preview`] reading channel names through `chats`: the channel id is the
/// truth and its name comes from Slack, the stored name only as a fallback.
pub fn preview_with(
    state: &AppState,
    chats: &dyn ChatSource,
    pr_id: i64,
    target: ReviewTarget,
) -> Result<ReviewPreview, AppError> {
    preview_named(state, chats, pr_id, target, crate::slack::Names::Live)
}

/// [`preview_with`] that can label the channel from cache only.
pub(crate) fn preview_named(
    state: &AppState,
    chats: &dyn ChatSource,
    pr_id: i64,
    target: ReviewTarget,
    names: crate::slack::Names,
) -> Result<ReviewPreview, AppError> {
    let pr = load_pr(&state.store, pr_id)?;
    let mut target = validate_target(target)?;
    fill_open_request(state, &pr, &mut target)?;
    let target = crate::slack::resolve_targets(state, chats, vec![target], names)
        .pop()
        .expect("one target in, one out");
    let plan = plan(state, &pr, &target)?;
    let workspaces = route::workspaces(&state.store)?;
    let (action, bump_count, permalink, signed_in) = match &plan.action {
        Action::Request => (
            "request",
            0,
            None,
            state.demo || any_usable(state, &workspaces, &to_core(&target))?,
        ),
        Action::Bump { request } => (
            "bump",
            request.bump_count,
            request.permalink.clone(),
            state.demo
                || signed_in_account(state, request_key(request))
                    .ok()
                    .flatten()
                    .is_some(),
        ),
    };
    Ok(ReviewPreview {
        target: labeled(&workspaces, target),
        action: action.into(),
        text: plan.text,
        warnings: plan.warnings,
        pr_warnings: pr_warnings(&pr),
        signed_in,
        bump_count,
        permalink,
        broadcast: settings::bump_broadcast(&state.store)?,
    })
}

/// Plans again (the state may have moved since the preview) and posts: a new
/// request routed to the first workspace that sees the channel, or a bump in
/// the active request's thread. `previewed` is the action the preview showed
/// (`request` or `bump`); a plan that no longer matches it posts nothing.
pub fn send(
    state: &AppState,
    chats: &dyn ChatSource,
    pr_id: i64,
    target: ReviewTarget,
    teams: &[String],
    note: Option<&str>,
    previewed: Option<&str>,
) -> Result<SlackIndicator, AppError> {
    let options = SendOptions {
        note,
        previewed,
        mark_ready: false,
        allow_pending: false,
    };
    send_with(state, chats, &bulk::LiveVcs, pr_id, target, teams, options)
}

/// What a send adds to the plan: the sender's note, the action the preview
/// showed, and whether a draft is marked ready for review first.
#[derive(Clone, Copy, Default)]
pub struct SendOptions<'a> {
    pub note: Option<&'a str>,
    pub previewed: Option<&'a str>,
    /// A draft PR is marked ready for review right before its message goes
    /// out (§7.7). If GitHub refuses, nothing is sent.
    pub mark_ready: bool,
    /// The user was told which checks are still running and chose to send
    /// anyway. Lets a pending check through; no other blocker.
    pub allow_pending: bool,
}

/// [`send`] with [`SendOptions`], marking through `vcs`.
pub fn send_with(
    state: &AppState,
    chats: &dyn ChatSource,
    vcs: &dyn bulk::VcsSource,
    pr_id: i64,
    target: ReviewTarget,
    teams: &[String],
    options: SendOptions<'_>,
) -> Result<SlackIndicator, AppError> {
    let SendOptions {
        note,
        previewed,
        mark_ready,
        allow_pending,
    } = options;
    let pr = load_pr(&state.store, pr_id)?;
    recheck(state, &pr, allow_pending)?;
    let mut target = validate_target(target)?;
    fill_open_request(state, &pr, &mut target)?;
    let target = crate::slack::resolve_target(state, chats, target);
    let plan = lifecycle::with_note(plan(state, &pr, &target)?, note);
    let action = match plan.action {
        Action::Request => "request",
        Action::Bump { .. } => "bump",
    };
    if previewed.is_some_and(|previewed| previewed != action) {
        return Err(AppError::new(
            "conflict",
            "This review request changed since the preview; nothing was sent. Preview again.",
        ));
    }
    let flipped = mark_ready && pr.is_draft;
    if flipped {
        let marked = vcs
            .vcs(state)
            .and_then(|provider| bulk::mark_ready_for_send(state, provider.as_ref(), &pr));
        match marked {
            Ok(()) => crate::state::note_list_changed(state),
            Err(err) => {
                return Err(AppError::new(
                    &err.kind,
                    format!(
                        "Couldn't mark #{} ready for review: {}. Nothing was sent.",
                        pr.number, err.message
                    ),
                ));
            }
        }
    }
    let sent = post(state, chats, &pr, plan, teams);
    match sent {
        Err(mut err) if flipped => {
            err.message = format!(
                "{} #{} was marked ready for review.",
                err.message, pr.number
            );
            Err(err)
        }
        other => other,
    }
}

/// Posts `plan` for `pr`: the part of [`send_with`] after the checks.
fn post(
    state: &AppState,
    chats: &dyn ChatSource,
    pr: &PullRequest,
    plan: lifecycle::Plan,
    teams: &[String],
) -> Result<SlackIndicator, AppError> {
    let teams_json = serde_json::to_string(teams).unwrap_or_else(|_| "[]".into());
    let mut send = |chat: &dyn ChatProvider, target: &Target| {
        let plan = lifecycle::Plan {
            target: target.clone(),
            ..plan.clone()
        };
        let sent = lifecycle::send(&state.store, chat, pr, &plan, &teams_json, Utc::now());
        if let Err(CoreError::Provider(ProviderError::Unauthorized(_))) = &sent {
            mark_rejected(state, chat.account_id().0);
        }
        sent
    };
    let request = match &plan.action {
        // A bump replies in the request's thread: that workspace or nothing.
        Action::Bump { request } => {
            let chat = chats.chat(state, request_key(request))?;
            send(chat.as_ref(), &plan.target).map_err(slack_error)?
        }
        Action::Request => {
            let workspaces = route::workspaces(&state.store)?;
            let mut chat_for_ws = |ws: &Workspace| {
                chats
                    .chat(state, &ws.team_id)
                    .map_err(|err| CoreError::Validation(err.message))
            };
            let routed = route::send_routed(&workspaces, &plan.target, &mut chat_for_ws, &mut send)
                .map_err(slack_error)?;
            state.store.pin_mapping_team(
                plan.target.channel_id.clone(),
                plan.target.team_id.clone(),
                plan.target.workspace.clone(),
                routed.workspace.team_id.clone(),
                routed.workspace.domain().to_owned(),
            )?;
            routed.value
        }
    };
    Ok(indicator(request, &route::workspaces(&state.store)?))
}

/// §7.8: the PR as stored now (sync may have moved it since the preview)
/// must pass the same checks as a bulk send: open, yours, and not blocked.
///
/// A PR held only by running checks fails with kind `checks_pending`, which
/// the dialog turns into "Send anyway". `allow_pending` is that second click:
/// it lets pending checks through and nothing else.
fn recheck(state: &AppState, pr: &PullRequest, allow_pending: bool) -> Result<(), AppError> {
    let reason = match bulk::eligible(pr) {
        Err(reason) => Some(reason),
        Ok(()) => {
            let flag = settings::blocked_review_required_is_ready(&state.store)?;
            let blocked =
                bulk::blocked_reasons(ownership::cached_readiness(&state.store, pr, flag)?);
            let pending = blocked
                .as_deref()
                .map(bulk::pending_only)
                .unwrap_or_default();
            if !pending.is_empty() {
                if allow_pending {
                    return Ok(());
                }
                let (one, verb) = if pending.len() == 1 {
                    ("Check", "is")
                } else {
                    ("Checks", "are")
                };
                return Err(AppError::new(
                    "checks_pending",
                    format!(
                        "{one} {} {verb} still running. Nothing was sent.",
                        pending.join(", ")
                    ),
                ));
            }
            blocked.map(|reasons| {
                if reasons.is_empty() {
                    "Blocked".to_owned()
                } else {
                    format!("Blocked: {reasons}")
                }
            })
        }
    };
    match reason {
        Some(reason) => Err(AppError::new(
            "conflict",
            format!("{reason}. Nothing was sent."),
        )),
        None => Ok(()),
    }
}

/// The request or bump `target` would get now.
pub fn plan(
    state: &AppState,
    pr: &PullRequest,
    target: &ReviewTarget,
) -> Result<lifecycle::Plan, AppError> {
    let requester = settings::review_requester(&state.store)?;
    Ok(lifecycle::plan(
        &state.store,
        pr,
        to_core(target),
        requester.as_deref(),
        settings::min_bump_interval_hours(&state.store)?,
        Utc::now(),
    )?)
}

/// What [`send_rereview`] posted, and the person it now remembers.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RereviewSent {
    pub slack: SlackIndicator,
    pub person: pr_nexus_core::store::SlackPerson,
}

/// A Slack member (`U…`, `W…`): the only kind of target a re-review DM takes.
pub(crate) fn is_member_id(id: &str) -> bool {
    id.len() >= 9
        && id.starts_with(['U', 'W'])
        && id
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// Asks `login` to re-review `pr_id` in a Slack direct message (§7.15).
///
/// The reviewer must still have a dismissed review on the user's own open
/// pull request. `target` is the member the dialog showed, with its
/// workspace: the message goes to that member through that workspace only,
/// never a fallback, so the recipient sent to is the one shown. `text` is
/// sent as the user edited it. The DM is recorded as a review request (so
/// Follow up sees it), the ask is recorded for the row's indicator, and the
/// member is remembered for `login` in that workspace.
pub fn send_rereview(
    state: &AppState,
    chats: &dyn ChatSource,
    pr_id: i64,
    login: &str,
    target: ReviewTarget,
    text: &str,
) -> Result<RereviewSent, AppError> {
    let pr = load_pr(&state.store, pr_id)?;
    let viewer = crate::state::github_account(&state.store)?
        .map(|account| account.login)
        .unwrap_or_default();
    let clock = state.store.review_clock(pr.id)?;
    let asks = state.store.rereview_asks(pr.id)?;
    let dismissed = crate::commands::dismissed_reviews_of(&pr, clock.as_ref(), &asks, &viewer);
    let Some(review) = dismissed
        .iter()
        .find(|review| review.login.eq_ignore_ascii_case(login.trim()))
    else {
        return Err(AppError::new(
            "conflict",
            format!(
                "{login} has no dismissed review waiting on #{} any more. Nothing was sent.",
                pr.number
            ),
        ));
    };
    let text = text.trim();
    if text.is_empty() {
        return Err(AppError::new("validation", "Write a message first."));
    }
    let target = validate_target(target)?;
    if !is_member_id(&target.channel_id) {
        return Err(AppError::new(
            "validation",
            "Pick a person: a re-review request goes to a direct message.",
        ));
    }
    let Some(team_id) = target.team_id.clone() else {
        return Err(AppError::new(
            "validation",
            "Pick the person from the search so their Slack workspace is known.",
        ));
    };
    let workspaces: Vec<Workspace> = route::workspaces(&state.store)?
        .into_iter()
        .filter(|ws| ws.enabled && ws.team_id == team_id)
        .collect();
    if workspaces.is_empty() {
        return Err(AppError::new(
            "workspace_disabled",
            "That person's Slack workspace is not connected or is turned off. Nothing was sent.",
        ));
    }
    let resolved = crate::slack::resolve_target(state, chats, target.clone());
    // Names may change; the recipient must not.
    let target = ReviewTarget {
        channel_name: resolved.channel_name,
        ..target
    };
    let core = to_core(&target);
    let plan = lifecycle::Plan {
        target: core.clone(),
        action: Action::Request,
        text: text.to_owned(),
        wire_text: lifecycle::wire_text(text),
        warnings: Vec::new(),
    };
    let now = Utc::now();
    let mut chat_for_ws = |ws: &Workspace| {
        chats
            .chat(state, &ws.team_id)
            .map_err(|err| CoreError::Validation(err.message))
    };
    let mut send = |chat: &dyn ChatProvider, routed: &Target| {
        let plan = lifecycle::Plan {
            target: routed.clone(),
            ..plan.clone()
        };
        // One active request per DM: a new ask replaces the last one.
        if let Some(active) = lifecycle::active_for_target(&state.store, &pr, routed)? {
            state.store.close_review_request(
                active.id,
                pr_nexus_core::domain::CloseReason::Superseded,
                now,
            )?;
        }
        let sent = lifecycle::send(&state.store, chat, &pr, &plan, "[]", now);
        if let Err(CoreError::Provider(ProviderError::Unauthorized(_))) = &sent {
            mark_rejected(state, chat.account_id().0);
        }
        sent
    };
    let routed =
        route::send_routed(&workspaces, &core, &mut chat_for_ws, &mut send).map_err(slack_error)?;
    state.store.record_rereview_ask(pr.id, &review.login, now)?;
    let person = pr_nexus_core::store::SlackPerson {
        github_login: review.login.clone(),
        team_id: routed.workspace.team_id.clone(),
        member_id: target.channel_id.clone(),
        display_name: target.channel_name.trim_start_matches('@').to_owned(),
        workspace: routed.workspace.domain().to_owned(),
    };
    state.store.save_slack_person(&person)?;
    crate::state::note_list_changed(state);
    Ok(RereviewSent {
        slack: indicator(routed.value, &route::workspaces(&state.store)?),
        person,
    })
}
