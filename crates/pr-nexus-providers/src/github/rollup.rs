//! Latest check per workflow and name on a status rollup.
//!
//! GitHub's `statusCheckRollup` lists every check run on the head SHA, including
//! cancelled or failed attempts that a later run of the same name replaced. The
//! rollup `state` stays `FAILURE` in that case, even when the pull request page
//! shows the later success. We keep one context per check-run source (the check
//! suite app and workflow, when GitHub sent them) and name, or per commit-status
//! context name, taking the most recently started or completed, and derive the
//! list state from those.

use chrono::{DateTime, Utc};
use pr_nexus_core::checks::{FailingCheck, FailingConclusion};
use pr_nexus_core::domain::ChecksState;
use serde_json::Value;

use std::collections::HashMap;

/// Combined state from the latest run of each check.
///
/// A rollup that GitHub already reports as success, pending, or expected is
/// kept: the pull request page is then green or still running. A failing or
/// error rollup is recomputed from the latest run of each source and name, so
/// a cancelled or failed attempt superseded by a later success of the same
/// check does not stay red. Two workflows (or apps) that share a job name stay
/// distinct. When the `contexts` connection is missing, this is the rollup
/// `state` as GitHub sent it. When the page of contexts is short of
/// `totalCount` and the latest runs we can see all passed, a failing rollup is
/// kept so a truncated page cannot turn red into green.
pub(super) fn checks_state_from_rollup(rollup: &Value) -> ChecksState {
    let reported = rollup
        .get("state")
        .and_then(Value::as_str)
        .map(checks_state)
        .unwrap_or(ChecksState::None);
    if !matches!(reported, ChecksState::Failure | ChecksState::Error) {
        return reported;
    }
    let Some(contexts) = rollup.get("contexts") else {
        return reported;
    };
    let Some(nodes) = contexts.get("nodes").and_then(Value::as_array) else {
        return reported;
    };
    let latest = latest_context_nodes(nodes);
    if latest.is_empty() {
        return reported;
    }
    let mut failed = false;
    let mut pending = false;
    for node in &latest {
        if context_is_pending(node) {
            pending = true;
        } else if context_is_failing(node) {
            failed = true;
        }
    }
    let computed = if failed {
        ChecksState::Failure
    } else if pending {
        ChecksState::Pending
    } else {
        ChecksState::Success
    };
    let fetched = nodes.len() as u64;
    let total = contexts
        .get("totalCount")
        .and_then(Value::as_u64)
        .unwrap_or(fetched);
    if total > fetched
        && computed == ChecksState::Success
        && matches!(
            reported,
            ChecksState::Failure
                | ChecksState::Error
                | ChecksState::Pending
                | ChecksState::Expected
        )
    {
        reported
    } else {
        computed
    }
}

/// Failing checks among the latest run of each source and name. `None` when
/// `contexts` is missing, so a caller leaves the cache alone. An empty list
/// means the rollup is not failing, or it failed without a named check.
pub(super) fn failing_checks_from_rollup(rollup: &Value) -> Option<Vec<FailingCheck>> {
    let contexts = rollup.get("contexts")?;
    if !matches!(
        checks_state_from_rollup(rollup),
        ChecksState::Failure | ChecksState::Error
    ) {
        return Some(Vec::new());
    }
    let Some(nodes) = contexts.get("nodes").and_then(Value::as_array) else {
        return Some(Vec::new());
    };
    let mut out = Vec::new();
    for node in latest_context_nodes(nodes) {
        if let Some(check) = one_failing_check(node) {
            out.push(check);
            if out.len() == 100 {
                break;
            }
        }
    }
    Some(out)
}

/// One node per check-run source and name, or per commit-status context: the
/// latest, when every run in that group has a timestamp. Groups with no times
/// at all are left as they arrived, so a payload without `startedAt` /
/// `completedAt` does not drop a failure.
pub(super) fn latest_context_nodes(nodes: &[Value]) -> Vec<&Value> {
    let mut recency_by_key: HashMap<ContextKey, DateTime<Utc>> = HashMap::new();
    let mut dated: HashMap<ContextKey, bool> = HashMap::new();
    for node in nodes {
        let Some(key) = context_key(node) else {
            continue;
        };
        let dated_key = dated.entry(key.clone()).or_insert(false);
        if let Some(recency) = context_recency(node) {
            *dated_key = true;
            recency_by_key
                .entry(key)
                .and_modify(|kept| {
                    if recency > *kept {
                        *kept = recency;
                    }
                })
                .or_insert(recency);
        }
    }

    let mut chosen: HashMap<ContextKey, usize> = HashMap::new();
    let mut keep_all: HashMap<ContextKey, Vec<usize>> = HashMap::new();
    for (index, node) in nodes.iter().enumerate() {
        let Some(key) = context_key(node) else {
            continue;
        };
        if !dated.get(&key).copied().unwrap_or(false) {
            keep_all.entry(key).or_default().push(index);
            continue;
        }
        let Some(recency) = context_recency(node) else {
            continue;
        };
        if recency_by_key.get(&key) == Some(&recency) {
            chosen.insert(key, index);
        }
    }

    let mut indices: Vec<usize> = chosen.into_values().collect();
    for group in keep_all.into_values() {
        indices.extend(group);
    }
    indices.sort_unstable();
    indices.into_iter().map(|index| &nodes[index]).collect()
}

/// A check run is keyed by its suite app and workflow, when present, plus the
/// job name. A commit status is keyed only by its context name. Missing suite
/// fields fall back to the job name so older payloads still group re-runs.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct ContextKey {
    kind: ContextKind,
    name: String,
    source: Option<CheckSource>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum ContextKind {
    CheckRun,
    Status,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct CheckSource {
    app: Option<String>,
    workflow: Option<String>,
}

fn context_key(node: &Value) -> Option<ContextKey> {
    match node.get("__typename").and_then(Value::as_str) {
        Some("CheckRun") => {
            let name = trim_field(node.get("name"))?;
            let app = trim_field(node.pointer("/checkSuite/app/slug"));
            let workflow = trim_field(node.pointer("/checkSuite/workflowRun/workflow/name"));
            let source = match (app, workflow) {
                (None, None) => None,
                (app, workflow) => Some(CheckSource { app, workflow }),
            };
            Some(ContextKey {
                kind: ContextKind::CheckRun,
                name,
                source,
            })
        }
        Some("StatusContext") => Some(ContextKey {
            kind: ContextKind::Status,
            name: trim_field(node.get("context"))?,
            source: None,
        }),
        _ => None,
    }
}

fn trim_field(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

pub(super) fn checks_state(value: &str) -> ChecksState {
    match value {
        "SUCCESS" => ChecksState::Success,
        "FAILURE" => ChecksState::Failure,
        "PENDING" => ChecksState::Pending,
        "ERROR" => ChecksState::Error,
        "EXPECTED" => ChecksState::Expected,
        _ => ChecksState::None,
    }
}

fn context_recency(node: &Value) -> Option<DateTime<Utc>> {
    ["completedAt", "startedAt", "createdAt"]
        .into_iter()
        .filter_map(|key| node.get(key).and_then(Value::as_str).and_then(parse_time))
        .max()
}

fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|value| value.with_timezone(&Utc))
}

fn context_is_pending(node: &Value) -> bool {
    match node.get("__typename").and_then(Value::as_str) {
        Some("CheckRun") => node.get("status").and_then(Value::as_str) != Some("COMPLETED"),
        Some("StatusContext") => matches!(
            node.get("state").and_then(Value::as_str),
            Some("PENDING" | "EXPECTED")
        ),
        _ => false,
    }
}

fn context_is_failing(node: &Value) -> bool {
    one_failing_check(node).is_some()
}

fn one_failing_check(node: &Value) -> Option<FailingCheck> {
    let (name, conclusion, url) = match node.get("__typename").and_then(Value::as_str)? {
        "CheckRun" => {
            if node.get("status").and_then(Value::as_str) != Some("COMPLETED") {
                return None;
            }
            let conclusion = match node.get("conclusion").and_then(Value::as_str)? {
                "FAILURE" | "STARTUP_FAILURE" => FailingConclusion::Failure,
                "TIMED_OUT" => FailingConclusion::TimedOut,
                "CANCELLED" => FailingConclusion::Cancelled,
                "ACTION_REQUIRED" => FailingConclusion::ActionRequired,
                _ => return None,
            };
            (node.get("name"), conclusion, node.get("detailsUrl"))
        }
        "StatusContext" => {
            let conclusion = match node.get("state").and_then(Value::as_str)? {
                "FAILURE" | "ERROR" => FailingConclusion::Failure,
                _ => return None,
            };
            (node.get("context"), conclusion, node.get("targetUrl"))
        }
        _ => return None,
    };
    let name = name
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())?;
    let url = url
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(str::to_owned);
    Some(FailingCheck {
        name: name.chars().take(200).collect(),
        conclusion,
        url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(name: &str, conclusion: &str, started: &str, completed: &str, url: &str) -> Value {
        run_in(None, None, name, conclusion, started, completed, url)
    }

    fn run_in(
        app: Option<&str>,
        workflow: Option<&str>,
        name: &str,
        conclusion: &str,
        started: &str,
        completed: &str,
        url: &str,
    ) -> Value {
        let mut node = json!({
            "__typename": "CheckRun",
            "name": name,
            "status": "COMPLETED",
            "conclusion": conclusion,
            "startedAt": started,
            "completedAt": completed,
            "detailsUrl": url,
        });
        if app.is_none() && workflow.is_none() {
            return node;
        }
        let mut suite = json!({});
        if let Some(app) = app {
            suite["app"] = json!({ "slug": app });
        }
        if let Some(workflow) = workflow {
            suite["workflowRun"] = json!({ "workflow": { "name": workflow } });
        }
        node["checkSuite"] = suite;
        node
    }

    fn rollup(state: &str, nodes: Vec<Value>, total: Option<u64>) -> Value {
        let mut contexts = json!({ "nodes": nodes });
        if let Some(total) = total {
            contexts["totalCount"] = json!(total);
        }
        json!({ "state": state, "contexts": contexts })
    }

    #[test]
    fn a_later_success_supersedes_cancelled_and_failed_runs_of_the_same_name() {
        let body = rollup(
            "FAILURE",
            vec![
                run(
                    "Check For Successful Deploy",
                    "FAILURE",
                    "2026-12-07T12:10:45Z",
                    "2026-12-07T12:11:10Z",
                    "https://github.com/acme/widgets/actions/runs/1",
                ),
                run(
                    "Check For Successful Deploy",
                    "CANCELLED",
                    "2026-12-07T12:40:55Z",
                    "2026-12-07T12:40:56Z",
                    "https://github.com/acme/widgets/actions/runs/2",
                ),
                run(
                    "Check For Successful Deploy",
                    "SUCCESS",
                    "2026-12-07T12:41:05Z",
                    "2026-12-07T12:41:31Z",
                    "https://github.com/acme/widgets/actions/runs/3",
                ),
                run(
                    "lint",
                    "SUCCESS",
                    "2026-12-07T12:10:00Z",
                    "2026-12-07T12:10:20Z",
                    "https://github.com/acme/widgets/actions/runs/4",
                ),
            ],
            Some(4),
        );
        assert_eq!(checks_state_from_rollup(&body), ChecksState::Success);
        assert_eq!(failing_checks_from_rollup(&body).as_deref(), Some(&[][..]));
    }

    #[test]
    fn a_later_failure_after_an_earlier_success_still_fails() {
        let body = rollup(
            "FAILURE",
            vec![
                run(
                    "lint",
                    "SUCCESS",
                    "2026-12-07T12:00:00Z",
                    "2026-12-07T12:00:10Z",
                    "https://github.com/acme/widgets/actions/runs/1",
                ),
                run(
                    "lint",
                    "FAILURE",
                    "2026-12-07T12:10:00Z",
                    "2026-12-07T12:10:20Z",
                    "https://github.com/acme/widgets/actions/runs/2",
                ),
            ],
            Some(2),
        );
        assert_eq!(checks_state_from_rollup(&body), ChecksState::Failure);
        let checks = failing_checks_from_rollup(&body).unwrap();
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].name, "lint");
        assert_eq!(checks[0].conclusion, FailingConclusion::Failure);
        assert_eq!(
            checks[0].url.as_deref(),
            Some("https://github.com/acme/widgets/actions/runs/2")
        );
    }

    #[test]
    fn a_cancelled_run_with_no_later_attempt_still_fails() {
        let body = rollup(
            "FAILURE",
            vec![run(
                "nightly",
                "CANCELLED",
                "2026-12-07T12:00:00Z",
                "2026-12-07T12:00:01Z",
                "https://github.com/acme/widgets/actions/runs/1",
            )],
            Some(1),
        );
        assert_eq!(checks_state_from_rollup(&body), ChecksState::Failure);
        let checks = failing_checks_from_rollup(&body).unwrap();
        assert_eq!(checks[0].name, "nightly");
        assert_eq!(checks[0].conclusion, FailingConclusion::Cancelled);
    }

    #[test]
    fn a_later_pending_run_hides_an_earlier_cancellation() {
        let body = rollup(
            "PENDING",
            vec![
                run(
                    "lint",
                    "CANCELLED",
                    "2026-12-07T12:00:00Z",
                    "2026-12-07T12:00:01Z",
                    "https://github.com/acme/widgets/actions/runs/1",
                ),
                json!({
                    "__typename": "CheckRun",
                    "name": "lint",
                    "status": "IN_PROGRESS",
                    "conclusion": null,
                    "startedAt": "2026-12-07T12:10:00Z",
                    "completedAt": null,
                    "detailsUrl": "https://github.com/acme/widgets/actions/runs/2",
                }),
            ],
            Some(2),
        );
        assert_eq!(checks_state_from_rollup(&body), ChecksState::Pending);
        assert_eq!(failing_checks_from_rollup(&body).as_deref(), Some(&[][..]));
    }

    #[test]
    fn a_successful_rollup_is_kept_even_when_a_context_looks_failed() {
        let body = rollup(
            "SUCCESS",
            vec![run(
                "lint",
                "FAILURE",
                "2026-12-07T12:00:00Z",
                "2026-12-07T12:00:10Z",
                "https://github.com/acme/widgets/actions/runs/1",
            )],
            Some(1),
        );
        assert_eq!(checks_state_from_rollup(&body), ChecksState::Success);
        assert_eq!(failing_checks_from_rollup(&body).as_deref(), Some(&[][..]));
    }

    #[test]
    fn a_truncated_page_does_not_turn_a_failing_rollup_green() {
        let body = rollup(
            "FAILURE",
            vec![run(
                "lint",
                "SUCCESS",
                "2026-12-07T12:00:00Z",
                "2026-12-07T12:00:10Z",
                "https://github.com/acme/widgets/actions/runs/1",
            )],
            Some(101),
        );
        assert_eq!(checks_state_from_rollup(&body), ChecksState::Failure);
        assert_eq!(failing_checks_from_rollup(&body).as_deref(), Some(&[][..]));
    }

    #[test]
    fn a_later_success_in_another_workflow_does_not_hide_a_failure() {
        let body = rollup(
            "FAILURE",
            vec![
                run_in(
                    Some("github-actions"),
                    Some("ci"),
                    "build",
                    "FAILURE",
                    "2026-12-07T12:00:00Z",
                    "2026-12-07T12:00:20Z",
                    "https://github.com/acme/widgets/actions/runs/1",
                ),
                run_in(
                    Some("github-actions"),
                    Some("release"),
                    "build",
                    "SUCCESS",
                    "2026-12-07T12:10:00Z",
                    "2026-12-07T12:10:20Z",
                    "https://github.com/acme/widgets/actions/runs/2",
                ),
            ],
            Some(2),
        );
        assert_eq!(checks_state_from_rollup(&body), ChecksState::Failure);
        let checks = failing_checks_from_rollup(&body).unwrap();
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].name, "build");
        assert_eq!(checks[0].conclusion, FailingConclusion::Failure);
        assert_eq!(
            checks[0].url.as_deref(),
            Some("https://github.com/acme/widgets/actions/runs/1")
        );
    }

    #[test]
    fn a_later_success_in_the_same_workflow_still_supersedes() {
        let body = rollup(
            "FAILURE",
            vec![
                run_in(
                    Some("github-actions"),
                    Some("Guidelines"),
                    "Check For Successful Deploy",
                    "CANCELLED",
                    "2026-12-07T12:40:55Z",
                    "2026-12-07T12:40:56Z",
                    "https://github.com/acme/widgets/actions/runs/1",
                ),
                run_in(
                    Some("github-actions"),
                    Some("Guidelines"),
                    "Check For Successful Deploy",
                    "SUCCESS",
                    "2026-12-07T13:14:29Z",
                    "2026-12-07T13:14:55Z",
                    "https://github.com/acme/widgets/actions/runs/2",
                ),
            ],
            Some(2),
        );
        assert_eq!(checks_state_from_rollup(&body), ChecksState::Success);
        assert_eq!(failing_checks_from_rollup(&body).as_deref(), Some(&[][..]));
    }

    #[test]
    fn duplicate_names_without_timestamps_keep_every_failing_run() {
        let body = rollup(
            "FAILURE",
            vec![
                json!({
                    "__typename": "CheckRun",
                    "name": "lint",
                    "status": "COMPLETED",
                    "conclusion": "FAILURE",
                    "detailsUrl": "https://github.com/acme/widgets/actions/runs/1",
                }),
                json!({
                    "__typename": "CheckRun",
                    "name": "lint",
                    "status": "COMPLETED",
                    "conclusion": "SUCCESS",
                    "detailsUrl": "https://github.com/acme/widgets/actions/runs/2",
                }),
            ],
            Some(2),
        );
        assert_eq!(checks_state_from_rollup(&body), ChecksState::Failure);
        let checks = failing_checks_from_rollup(&body).unwrap();
        assert_eq!(checks.len(), 1);
        assert_eq!(
            checks[0].url.as_deref(),
            Some("https://github.com/acme/widgets/actions/runs/1")
        );
    }
}
