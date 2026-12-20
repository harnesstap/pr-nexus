//! Confirming held Slack writes in the agent on protocol `2026-07-28`
//! (SPEC §10.1.4).
//!
//! That revision has no server-to-client requests, so PR Nexus cannot send
//! `elicitation/create` as it does for `2025-*` sessions. Instead the held
//! `tools/call` answers `input_required` (SEP-2322) with the same form
//! confirmation, and the client retries the call with the user's answer and
//! the `requestState` it was given. `requestState` is a random handle to the
//! held proposals kept in memory, bound to the caller and the tool, and used
//! once. When the client does not declare form elicitation, or the user
//! turned "Ask in the agent" off, the proposal waits in PR Nexus as before.

use std::collections::HashMap;

use rmcp::model::{
    ElicitRequest, ElicitRequestParams, ElicitationAction, ElicitationSchema, InputRequest,
    InputRequests, InputRequiredResult, InputResponses,
};
use serde_json::Value;

use super::elicit::{self, Outcome};
use super::sends::{self, Proposal, Status};
use super::session::Caller;
use crate::error::AppError;
use crate::slack::lock;
use crate::state::AppState;

/// The key of the confirmation inside `inputRequests` / `inputResponses`.
const CONFIRM: &str = "confirm";

/// Confirmations remembered at most; past it, the oldest is forgotten and
/// its proposals keep waiting in PR Nexus.
const KEPT: usize = 200;

/// One held `tools/call` waiting for the user's answer in the agent.
#[derive(Debug, Clone)]
pub struct Pending {
    tool: String,
    caller: Caller,
    /// The held proposals still to confirm, in order; the first is asked now.
    queue: Vec<String>,
    /// `request_reviews`: its full result, updated as each answer comes in.
    batch: Option<Value>,
}

#[derive(Debug, Default)]
pub struct PendingConfirmations {
    pub(super) items: HashMap<String, Pending>,
    pub(super) order: Vec<String>,
}

impl PendingConfirmations {
    fn insert(&mut self, pending: Pending) -> String {
        let handle = sends::new_token();
        if self.items.len() >= KEPT
            && let Some(oldest) = self.order.first().cloned()
        {
            self.order.remove(0);
            self.items.remove(&oldest);
        }
        self.order.push(handle.clone());
        self.items.insert(handle.clone(), pending);
        handle
    }

    fn take(&mut self, handle: &str) -> Option<Pending> {
        let found = self.items.remove(handle);
        if found.is_some() {
            self.order.retain(|item| item != handle);
        }
        found
    }
}

/// The held proposals of a finished tool result, as agent tokens.
fn held_tokens(tool: &str, result: &Value) -> Vec<String> {
    let held = |view: &Value| {
        (view["status"] == "pending" && !view["held"].is_null())
            .then(|| view["proposal_id"].as_str().map(str::to_owned))
            .flatten()
    };
    if tool == "request_reviews" {
        result["results"]
            .as_array()
            .map(|entries| entries.iter().filter_map(held).collect())
            .unwrap_or_default()
    } else {
        held(result).into_iter().collect()
    }
}

fn proposal_by_token(state: &AppState, token: &str) -> Option<Proposal> {
    lock(&state.slack_proxy.proposals)
        .items
        .iter()
        .find(|proposal| proposal.token == token)
        .cloned()
}

/// The confirmation text shown for `proposal`, as legacy elicitation shows it.
fn confirm_text(state: &AppState, proposal: &Proposal) -> String {
    let mut text = elicit::message(
        &proposal.tool,
        &proposal.workspace,
        proposal.channel_id.as_deref(),
        &Value::Object(proposal.arguments.clone()),
    );
    if let Some(profile) = crate::mcp::profiles::label(state) {
        text = text.replacen(
            "\n\nWorkspace:",
            &format!("\n\nProfile: {profile}\nWorkspace:"),
            1,
        );
    }
    text
}

/// `input_required` asking the user about the first proposal of `pending`.
fn ask(state: &AppState, pending: Pending) -> Option<InputRequiredResult> {
    let token = pending.queue.first()?;
    let proposal = proposal_by_token(state, token)?;
    let mut requests = InputRequests::new();
    requests.insert(
        CONFIRM.to_owned(),
        InputRequest::Elicitation(ElicitRequest::new(
            ElicitRequestParams::FormElicitationParams {
                meta: None,
                message: confirm_text(state, &proposal),
                requested_schema: ElicitationSchema::new(Default::default()),
            },
        )),
    );
    let handle = lock(&state.slack_proxy.confirmations).insert(pending);
    Some(InputRequiredResult::new(Some(requests), Some(handle)))
}

/// After a `2026-07-28` tool call that left held proposals, and the client
/// can show a confirmation: the `input_required` result to return instead.
pub fn offer(
    state: &AppState,
    tool: &str,
    caller: &Caller,
    result: &Value,
) -> Option<InputRequiredResult> {
    if !crate::mcp::config::load(&state.store).is_ok_and(|settings| settings.slack_elicit) {
        return None;
    }
    let queue = held_tokens(tool, result);
    if queue.is_empty() {
        return None;
    }
    ask(
        state,
        Pending {
            tool: tool.to_owned(),
            caller: caller.clone(),
            queue,
            batch: (tool == "request_reviews").then(|| result.clone()),
        },
    )
}

fn answer(responses: Option<&InputResponses>) -> super::session::Answer {
    let Some(value) = responses.and_then(|responses| responses.get(CONFIRM)) else {
        return super::session::Answer::Unanswered("the agent sent no answer".to_owned());
    };
    match serde_json::from_value::<rmcp::model::ElicitResult>(value.clone()) {
        Ok(result) => match result.action {
            ElicitationAction::Accept => super::session::Answer::Accept,
            ElicitationAction::Decline => super::session::Answer::Decline,
            ElicitationAction::Cancel => super::session::Answer::Cancel,
            other => super::session::Answer::Unanswered(format!("unknown answer {other:?}")),
        },
        Err(err) => super::session::Answer::Unanswered(err.to_string()),
    }
}

/// Apply the user's answer to held proposal `token`, as `ask_in_agent` does.
fn apply(
    state: &AppState,
    token: &str,
    caller: &Caller,
    answer: super::session::Answer,
) -> Result<Value, AppError> {
    let agent = caller
        .client
        .clone()
        .unwrap_or_else(|| "the agent".to_owned());
    let outcome = elicit::outcome(answer);
    let id = {
        let mut proposals = lock(&state.slack_proxy.proposals);
        let Some(proposal) = proposals.get_by_token_mut(token) else {
            return Err(AppError::new("not_found", "No such Slack proposal"));
        };
        if !proposal.visible_to(caller) {
            return Err(AppError::new("not_found", "No such Slack proposal"));
        }
        // Decided in PR Nexus meanwhile: that answer stands.
        if proposal.status != Status::Pending {
            return Ok(sends::agent_view(proposal));
        }
        match &outcome {
            Outcome::Send => proposal.decided_in = Some(agent.clone()),
            Outcome::Drop => {
                proposal.status = Status::Rejected;
                proposal.decided_in = Some(agent.clone());
                proposal.decided_at = Some(chrono::Utc::now().to_rfc3339());
            }
            Outcome::Wait(why) => proposal.unanswered = Some(why.clone()),
        }
        if outcome != Outcome::Send {
            return Ok(sends::agent_view(proposal));
        }
        proposal.id
    };
    let qualifier = {
        let proposals = lock(&state.slack_proxy.proposals);
        proposals
            .items
            .iter()
            .find(|proposal| proposal.id == id)
            .and_then(|proposal| proposal.workspace["qualifier"].as_str().map(str::to_owned))
            .unwrap_or_default()
    };
    let (all, _) = super::tools::exposed(state)?;
    let Some(ws) = all.into_iter().find(|ws| ws.qualifier() == qualifier) else {
        return Err(AppError::new(
            "forbidden",
            "This workspace is no longer exposed to agents in Settings → MCP server.",
        ));
    };
    match sends::execute(state, &ws, id) {
        Ok(proposal) => Ok(sends::agent_view(&proposal)),
        Err(err) if err.kind == "conflict" => {
            let proposals = lock(&state.slack_proxy.proposals);
            proposals
                .items
                .iter()
                .find(|proposal| proposal.id == id)
                .map(sends::agent_view)
                .ok_or(err)
        }
        Err(err) => Err(err),
    }
}

/// What a retry of a held call returns.
pub enum Retry {
    /// Ask about the next held proposal.
    Ask(InputRequiredResult),
    /// The tool result, once every held proposal has an answer.
    Done(Value),
}

/// The retry of a held `2026-07-28` call, with the user's answer.
pub fn resume(
    state: &AppState,
    tool: &str,
    caller: &Caller,
    handle: &str,
    responses: Option<&InputResponses>,
) -> Result<Retry, AppError> {
    let unknown = || {
        AppError::new(
            "validation",
            "Unknown or already used confirmation. Check the proposal with slack_get_proposal.",
        )
    };
    let mut pending = lock(&state.slack_proxy.confirmations)
        .take(handle)
        .ok_or_else(unknown)?;
    let same_caller = match (&pending.caller.session, &caller.session) {
        (Some(a), Some(b)) => a == b,
        (None, None) => true,
        _ => false,
    };
    if pending.tool != tool || !same_caller {
        return Err(unknown());
    }
    if pending.queue.is_empty() {
        return Err(unknown());
    }
    let token = pending.queue.remove(0);
    let view = apply(state, &token, caller, answer(responses))?;
    if let Some(batch) = pending.batch.as_mut()
        && let Some(entries) = batch["results"].as_array_mut()
    {
        for entry in entries.iter_mut() {
            if entry["proposal_id"] == token.as_str() {
                for key in [
                    "status",
                    "auto_sent",
                    "held",
                    "decided_in",
                    "link",
                    "result",
                    "error",
                    "message",
                ] {
                    if key == "status" && view["status"] == "rejected" {
                        entry["status"] = Value::from("declined");
                    } else if let Some(value) = view.get(key) {
                        entry[key] = value.clone();
                    }
                }
            }
        }
    }
    // Skip proposals decided in PR Nexus while the agent was asking.
    pending.queue.retain(|next| {
        proposal_by_token(state, next).is_some_and(|proposal| proposal.status == Status::Pending)
    });
    if !pending.queue.is_empty()
        && let Some(ask) = ask(state, pending.clone())
    {
        return Ok(Retry::Ask(ask));
    }
    Ok(Retry::Done(match pending.batch {
        Some(mut batch) => {
            refresh_batch_status(&mut batch);
            batch
        }
        None => view,
    }))
}

/// Recompute `request_reviews`' top-level `status` after confirmations.
fn refresh_batch_status(batch: &mut Value) {
    let Some(entries) = batch["results"].as_array().cloned() else {
        return;
    };
    let sent = entries
        .iter()
        .filter(|entry| entry["status"] == "sent")
        .count();
    batch["status"] = Value::from(if sent == entries.len() && sent > 0 {
        "sent"
    } else if sent > 0 {
        "partial"
    } else {
        "not_sent"
    });
    batch["link"] = entries
        .iter()
        .find_map(|entry| entry["link"].as_str().map(str::to_owned))
        .map_or(Value::Null, Value::from);
}
