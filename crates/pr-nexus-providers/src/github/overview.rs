//! The detail panel's overview query and the auto-merge mutations (§7.2).

use pr_nexus_core::bots::{self, CommentNote, NoteKind};
use pr_nexus_core::domain::PullRequest;
use pr_nexus_core::error::ProviderError;
use pr_nexus_core::overview::{
    AutoMergeState, CheckItem, CheckState, MergeMethod, MergeSettings, Person, PersonKind,
    PrOverview, ReviewState, Reviewer, ViewerAccess,
};
use serde_json::{Value, json};

use super::GithubClient;
use super::ownership::{fatal, segment};
use super::parse::{data, team_ref};
use super::rollup::latest_context_nodes;

const OVERVIEW: &str = include_str!("graphql/pr_overview.graphql");
const ENABLE: &str = include_str!("graphql/enable_auto_merge.graphql");
const DISABLE: &str = include_str!("graphql/disable_auto_merge.graphql");
const TO_DRAFT: &str = include_str!("graphql/convert_to_draft.graphql");
const MARK_READY: &str = include_str!("graphql/mark_ready.graphql");
const MERGE: &str = include_str!("graphql/merge_pull_request.graphql");
const CLOSE: &str = include_str!("graphql/close_pull_request.graphql");
const COMMENT: &str = include_str!("graphql/add_comment.graphql");

pub(crate) fn fetch(client: &GithubClient, pr: &PullRequest) -> Result<PrOverview, ProviderError> {
    let body = client.graphql(
        OVERVIEW,
        json!({ "owner": pr.repo.owner, "name": pr.repo.name, "number": pr.number }),
    )?;
    let mut overview = parse(&body, chrono::Utc::now().to_rfc3339())?;
    let from_rules = rules_approvals(client, pr, &overview.base_ref)?;
    let from_protection = if overview.viewer.permission.as_deref() == Some("admin") {
        protection_approvals(client, pr, &overview.base_ref)?
    } else {
        base_ref_approvals(&body)
    };
    overview.required_approvals = required_approvals(from_rules, from_protection);
    Ok(overview)
}

pub(crate) fn set_auto_merge(
    client: &GithubClient,
    pr: &PullRequest,
    method: Option<MergeMethod>,
) -> Result<(), ProviderError> {
    let body = match method {
        Some(method) => client.graphql(
            ENABLE,
            json!({ "id": pr.remote.id, "method": method.graphql() }),
        )?,
        None => client.graphql(DISABLE, json!({ "id": pr.remote.id }))?,
    };
    data(&body)?;
    Ok(())
}

/// Posts `body` as a pull request comment. Does not close it.
pub(crate) fn add_comment(
    client: &GithubClient,
    pr: &PullRequest,
    body: &str,
) -> Result<(), ProviderError> {
    match client.graphql(COMMENT, json!({ "id": pr.remote.id, "body": body })) {
        Ok(response) => data(&response).map(|_| ()),
        Err(err) => Err(permission_error(err, "comment on")),
    }
}

/// Closes the pull request. The mutation does not delete the branch.
pub(crate) fn close(client: &GithubClient, pr: &PullRequest) -> Result<(), ProviderError> {
    let body = match client.graphql(CLOSE, json!({ "id": pr.remote.id })) {
        Ok(body) => body,
        Err(err) => return Err(permission_error(err, "close")),
    };
    let node = data(&body)?.pointer("/closePullRequest/pullRequest");
    let state = node
        .and_then(|node| node.get("state"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if state.eq_ignore_ascii_case("merged") {
        return Err(ProviderError::Api {
            code: "graphql".into(),
            message: "Pull request is already merged".into(),
        });
    }
    Ok(())
}

pub(super) fn permission_error(err: ProviderError, action: &str) -> ProviderError {
    let text = err.to_string().to_ascii_lowercase();
    if text.contains("forbidden")
        || text.contains("permission")
        || text.contains("not accessible")
        || text.contains("not allowed")
    {
        ProviderError::Forbidden(format!(
            "You don't have permission to {action} this pull request."
        ))
    } else {
        err
    }
}

/// Merges the pull request now with `method` (GraphQL `mergePullRequest`).
pub(crate) fn merge(
    client: &GithubClient,
    pr: &PullRequest,
    method: MergeMethod,
) -> Result<(), ProviderError> {
    let body = client.graphql(
        MERGE,
        json!({ "id": pr.remote.id, "method": method.graphql() }),
    )?;
    data(&body)?;
    Ok(())
}

/// Converts to a draft or marks ready for review. Free private repositories
/// cannot hold drafts; GitHub's error for that becomes a plain `Unsupported`.
pub(crate) fn set_draft(
    client: &GithubClient,
    pr: &PullRequest,
    draft: bool,
) -> Result<(), ProviderError> {
    let query = if draft { TO_DRAFT } else { MARK_READY };
    match client.graphql(query, json!({ "id": pr.remote.id })) {
        Ok(body) => data(&body).map(|_| ()),
        Err(err) if drafts_unsupported(&err) => Err(ProviderError::Unsupported(
            "draft pull requests aren't available on this repository's plan".into(),
        )),
        Err(err) => Err(err),
    }
}

fn drafts_unsupported(err: &ProviderError) -> bool {
    let text = err.to_string().to_ascii_lowercase();
    text.contains("draft") && (text.contains("not supported") || text.contains("not available"))
}

/// The base ref's update rule shows a classic protection that GitHub hides from
/// non-admins. It can under-report, so a zero is no evidence.
fn base_ref_approvals(body: &Value) -> Option<u32> {
    body.pointer("/data/repository/pullRequest/baseRef/refUpdateRule/requiredApprovingReviewCount")
        .and_then(Value::as_u64)
        .and_then(|count| u32::try_from(count).ok())
        .filter(|count| *count > 0)
}

/// Rulesets and classic protection can both ask for approvals; the stricter
/// wins. Classic protection is hidden from non-admins, so a ruleset count
/// alone is a lower bound and a zero there means "unknown", not "none".
pub(crate) fn required_approvals(rules: Option<u32>, protection: Option<u32>) -> Option<u32> {
    match (rules, protection) {
        (Some(rules), Some(protection)) => Some(rules.max(protection)),
        (Some(rules), None) if rules > 0 => Some(rules),
        (None, Some(protection)) => Some(protection),
        _ => None,
    }
}

pub(crate) fn parse(body: &Value, fetched_at: String) -> Result<PrOverview, ProviderError> {
    let root = data(body)?;
    let repo = root
        .get("repository")
        .filter(|value| !value.is_null())
        .ok_or_else(|| ProviderError::NotFound("repository".into()))?;
    let node = repo
        .get("pullRequest")
        .filter(|value| !value.is_null())
        .ok_or_else(|| ProviderError::NotFound("pull request".into()))?;

    let checks_rollup = node.pointer("/commits/nodes/0/commit/statusCheckRollup/contexts");
    let check_nodes = nodes(checks_rollup);
    let checks: Vec<CheckItem> = latest_context_nodes(check_nodes)
        .iter()
        .copied()
        .filter_map(check)
        .collect();
    let fetched = check_nodes.len() as u64;
    let reported_total = checks_rollup
        .and_then(|value| value.get("totalCount"))
        .and_then(Value::as_u64)
        .unwrap_or(fetched);
    // When every context is on this page, count unique names so a superseded
    // cancelled run is not left in the "3/4 checks" total.
    let checks_total = if reported_total > fetched {
        reported_total as u32
    } else {
        checks.len() as u32
    };

    let review_comments = nodes(node.get("reviewThreads"))
        .iter()
        .filter_map(|thread| {
            thread
                .pointer("/comments/totalCount")
                .and_then(Value::as_u64)
        })
        .sum::<u64>() as u32;

    let (unresolved_threads, total_threads) = thread_counts(node);
    let reviewers = reviewers(node);
    let approvals = reviewers
        .iter()
        .filter(|reviewer| reviewer.state == ReviewState::Approved)
        .count() as u32;

    let author = node.get("author").and_then(actor_person);
    let assignees = dedupe(nodes(node.get("assignees")).iter().filter_map(user_person));
    let commenters = commenters(node);

    let auto_merge = node
        .get("autoMergeRequest")
        .filter(|value| !value.is_null())
        .and_then(|request| {
            Some(AutoMergeState {
                method: MergeMethod::parse(request.get("mergeMethod")?.as_str()?)?,
                enabled_by: opt_str(request.pointer("/enabledBy/login")),
                enabled_at: opt_str(request.get("enabledAt")),
            })
        });

    Ok(PrOverview {
        state: lower(node.get("state")).unwrap_or_else(|| "open".into()),
        is_draft: flag(node.get("isDraft")),
        base_ref: opt_str(node.get("baseRefName")).unwrap_or_default(),
        head_ref: opt_str(node.get("headRefName")).unwrap_or_default(),
        head_sha: opt_str(node.get("headRefOid")).unwrap_or_default(),
        base_sha: opt_str(node.get("baseRefOid")).unwrap_or_default(),
        head_owner: opt_str(node.pointer("/headRepositoryOwner/login")).unwrap_or_default(),
        mergeable: match node.get("mergeable").and_then(Value::as_str) {
            Some("MERGEABLE") => "mergeable".into(),
            Some("CONFLICTING") => "conflicting".into(),
            _ => "unknown".into(),
        },
        merge_state: lower(node.get("mergeStateStatus")).unwrap_or_else(|| "unknown".into()),
        review_decision: lower(node.get("reviewDecision")),
        issue_comments: node
            .pointer("/comments/totalCount")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        review_comments,
        checks,
        checks_total,
        approvals,
        required_approvals: None,
        reviewers,
        author,
        assignees,
        commenters,
        feedback: feedback(node),
        bot_reviews: bots::BotReviews::default(),
        viewer: ViewerAccess {
            login: opt_str(root.pointer("/viewer/login")).unwrap_or_default(),
            permission: lower(repo.get("viewerPermission")),
            can_merge_as_admin: flag(node.get("viewerCanMergeAsAdmin")),
            can_enable_auto_merge: flag(node.get("viewerCanEnableAutoMerge")),
            can_disable_auto_merge: flag(node.get("viewerCanDisableAutoMerge")),
            can_close: node.get("viewerCanClose").and_then(Value::as_bool),
        },
        merge_settings: MergeSettings {
            auto_merge_allowed: flag(repo.get("autoMergeAllowed")),
            squash: flag(repo.get("squashMergeAllowed")),
            merge: flag(repo.get("mergeCommitAllowed")),
            rebase: flag(repo.get("rebaseMergeAllowed")),
        },
        auto_merge,
        merge_queue: super::merge_queue::snapshot_from_node(node),
        updated_at: opt_str(node.get("updatedAt")).unwrap_or_default(),
        unresolved_threads,
        total_threads,
        fetched_at,
    })
}

fn thread_counts(node: &Value) -> (u32, u32) {
    let total = node
        .pointer("/reviewThreads/totalCount")
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    let unresolved = nodes(node.get("reviewThreads"))
        .iter()
        .filter(|thread| thread.get("isResolved").and_then(Value::as_bool) == Some(false))
        .count() as u32;
    (unresolved, total)
}

/// Latest review per person, then outstanding requests. A re-requested
/// reviewer shows as pending, like on GitHub.
fn reviewers(node: &Value) -> Vec<Reviewer> {
    let mut out: Vec<Reviewer> = Vec::new();
    for review in nodes(node.get("latestReviews")) {
        let state = match review.get("state").and_then(Value::as_str) {
            Some("APPROVED") => ReviewState::Approved,
            Some("CHANGES_REQUESTED") => ReviewState::ChangesRequested,
            Some("COMMENTED") => ReviewState::Commented,
            Some("DISMISSED") => ReviewState::Dismissed,
            // A draft review only its author can see.
            _ => continue,
        };
        if let Some(person) = review.get("author").and_then(actor_person) {
            out.push(Reviewer { person, state });
        }
    }
    for request in nodes(node.get("reviewRequests")) {
        let Some(reviewer) = request.get("requestedReviewer") else {
            continue;
        };
        let person = match reviewer.get("__typename").and_then(Value::as_str) {
            Some("Team") => {
                let Some(team) = team_ref(reviewer) else {
                    continue;
                };
                Person {
                    kind: PersonKind::Team,
                    login: team.to_string(),
                    name: opt_str(reviewer.get("name")),
                    avatar_url: opt_str(reviewer.get("avatarUrl")),
                }
            }
            Some("User") => match user_person(reviewer) {
                Some(person) => person,
                None => continue,
            },
            _ => continue,
        };
        match out
            .iter_mut()
            .find(|known| known.person.kind == person.kind && known.person.login == person.login)
        {
            Some(known) => known.state = ReviewState::Pending,
            None => out.push(Reviewer {
                person,
                state: ReviewState::Pending,
            }),
        }
    }
    out
}

/// People in first-seen order, each login once (case-insensitive).
fn dedupe(people: impl IntoIterator<Item = Person>) -> Vec<Person> {
    let mut out: Vec<Person> = Vec::new();
    for person in people {
        if !out
            .iter()
            .any(|known| known.login.eq_ignore_ascii_case(&person.login))
        {
            out.push(person);
        }
    }
    out
}

/// How many notes the cache keeps. Bot notes are never dropped ahead of
/// people's notes, so a long thread does not hide a bot comment.
const NOTE_CAP: usize = 80;
const OTHER_CAP: usize = 40;
const SNIPPET: usize = 180;

/// Conversation comments, the first comments of each review thread, and
/// submitted review bodies. Page sizes are the query's.
fn feedback(node: &Value) -> Vec<CommentNote> {
    let mut notes = Vec::new();
    for comment in nodes(node.get("comments")) {
        if let Some(note) = comment_note(comment, NoteKind::Issue, None, false) {
            notes.push(note);
        }
    }
    for (index, thread) in nodes(node.get("reviewThreads")).iter().enumerate() {
        let unresolved = thread.get("isResolved").and_then(Value::as_bool) == Some(false);
        let thread_id = u32::try_from(index).ok();
        for comment in nodes(thread.get("comments")) {
            if let Some(note) = comment_note(comment, NoteKind::Thread, thread_id, unresolved) {
                notes.push(note);
            }
        }
    }
    for review in nodes(node.get("latestReviews")) {
        match review.get("state").and_then(Value::as_str) {
            Some("APPROVED" | "CHANGES_REQUESTED" | "COMMENTED" | "DISMISSED") => {}
            _ => continue,
        }
        if let Some(note) = comment_note(review, NoteKind::Review, None, false) {
            let mut note = note;
            if note.at.is_empty() {
                note.at = opt_str(review.get("submittedAt")).unwrap_or_default();
            }
            notes.push(note);
        }
    }
    cap_notes(notes)
}

fn comment_note(
    node: &Value,
    kind: NoteKind,
    thread_id: Option<u32>,
    unresolved: bool,
) -> Option<CommentNote> {
    let author = node.get("author")?;
    let login = opt_str(author.get("login"))?;
    let actor_bot = author.get("__typename").and_then(Value::as_str) == Some("Bot")
        || pr_nexus_core::stats::is_bot_login(&login);
    let at = opt_str(node.get("createdAt"))
        .or_else(|| opt_str(node.get("submittedAt")))
        .unwrap_or_default();
    Some(CommentNote {
        login,
        actor_bot,
        kind,
        thread_id,
        snippet: bots::snippet(
            node.get("body").and_then(Value::as_str).unwrap_or(""),
            SNIPPET,
        ),
        url: opt_str(node.get("url")).unwrap_or_default(),
        unresolved,
        at,
    })
}

fn cap_notes(notes: Vec<CommentNote>) -> Vec<CommentNote> {
    let (mut bots, mut rest): (Vec<_>, Vec<_>) = notes.into_iter().partition(|note| note.actor_bot);
    rest.sort_by(|a, b| b.at.cmp(&a.at));
    rest.truncate(OTHER_CAP);
    bots.append(&mut rest);
    if bots.len() > NOTE_CAP {
        bots.sort_by(|a, b| b.at.cmp(&a.at));
        bots.truncate(NOTE_CAP);
    }
    bots
}

/// Authors of PR comments, then review-thread comments, deduped. Bots are
/// kept and marked `Bot`; the panel drops the viewer, author and reviewers.
fn commenters(node: &Value) -> Vec<Person> {
    let threads = nodes(node.get("reviewThreads"))
        .iter()
        .flat_map(|thread| nodes(thread.get("comments")));
    dedupe(
        nodes(node.get("comments"))
            .iter()
            .chain(threads)
            .filter_map(|comment| comment.get("author").and_then(actor_person)),
    )
}

/// A comment or review author: a user, or a bot marked as one. Deleted
/// accounts come back as `null` and are skipped.
fn actor_person(node: &Value) -> Option<Person> {
    let mut person = user_person(node)?;
    if node.get("__typename").and_then(Value::as_str) == Some("Bot") {
        person.kind = PersonKind::Bot;
    }
    Some(person)
}

fn check(node: &Value) -> Option<CheckItem> {
    let required = flag(node.get("isRequired"));
    match node.get("__typename").and_then(Value::as_str)? {
        "CheckRun" => {
            let state = if node.get("status").and_then(Value::as_str) != Some("COMPLETED") {
                CheckState::Pending
            } else {
                match node.get("conclusion").and_then(Value::as_str) {
                    Some("SUCCESS") => CheckState::Passed,
                    Some("NEUTRAL" | "SKIPPED") => CheckState::Skipped,
                    _ => CheckState::Failed,
                }
            };
            Some(CheckItem {
                name: opt_str(node.get("name"))?,
                state,
                url: opt_str(node.get("detailsUrl")),
                required,
            })
        }
        "StatusContext" => Some(CheckItem {
            name: opt_str(node.get("context"))?,
            state: match node.get("state").and_then(Value::as_str) {
                Some("SUCCESS") => CheckState::Passed,
                Some("PENDING" | "EXPECTED") => CheckState::Pending,
                _ => CheckState::Failed,
            },
            url: opt_str(node.get("targetUrl")),
            required,
        }),
        _ => None,
    }
}

fn user_person(node: &Value) -> Option<Person> {
    Some(Person {
        kind: PersonKind::User,
        login: opt_str(node.get("login"))?,
        name: opt_str(node.get("name")).filter(|name| !name.is_empty()),
        avatar_url: opt_str(node.get("avatarUrl")),
    })
}

fn rules_approvals(
    client: &GithubClient,
    pr: &PullRequest,
    base: &str,
) -> Result<Option<u32>, ProviderError> {
    let path = format!(
        "/repos/{}/{}/rules/branches/{}",
        pr.repo.owner,
        pr.repo.name,
        segment(base)
    );
    match client.rest_ok(&path, &[("per_page", "100")]) {
        Ok(body) => {
            let rules: Vec<Value> = serde_json::from_str(&body)
                .map_err(|err| ProviderError::Decode(format!("rules json: {err}")))?;
            Ok(Some(
                rules
                    .iter()
                    .filter(|rule| rule.get("type").and_then(Value::as_str) == Some("pull_request"))
                    .filter_map(|rule| {
                        rule.pointer("/parameters/required_approving_review_count")
                            .and_then(Value::as_u64)
                    })
                    .max()
                    .unwrap_or(0) as u32,
            ))
        }
        Err(err) if fatal(&err) => Err(err),
        Err(_) => Ok(None),
    }
}

fn protection_approvals(
    client: &GithubClient,
    pr: &PullRequest,
    base: &str,
) -> Result<Option<u32>, ProviderError> {
    let path = format!(
        "/repos/{}/{}/branches/{}/protection/required_pull_request_reviews",
        pr.repo.owner,
        pr.repo.name,
        segment(base)
    );
    match client.rest_ok(&path, &[]) {
        Ok(body) => {
            let value: Value = serde_json::from_str(&body)
                .map_err(|err| ProviderError::Decode(format!("protection json: {err}")))?;
            Ok(Some(
                value
                    .get("required_approving_review_count")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32,
            ))
        }
        // No classic protection on the branch: nothing required there.
        Err(ProviderError::NotFound(_)) => Ok(Some(0)),
        Err(err) if fatal(&err) => Err(err),
        Err(_) => Ok(None),
    }
}

fn nodes(connection: Option<&Value>) -> &[Value] {
    connection
        .and_then(|value| value.get("nodes"))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn opt_str(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_owned)
}

fn lower(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_ascii_lowercase)
}

fn flag(value: Option<&Value>) -> bool {
    value.and_then(Value::as_bool).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_ref_count_is_used_only_when_positive() {
        let body = |rule: Value| json!({"data": {"repository": {"pullRequest": {"baseRef": {"refUpdateRule": rule}}}}});
        let count = |count: u32| body(json!({"requiredApprovingReviewCount": count}));
        assert_eq!(base_ref_approvals(&count(2)), Some(2));
        assert_eq!(base_ref_approvals(&count(0)), None);
        assert_eq!(base_ref_approvals(&body(Value::Null)), None);
    }

    #[test]
    fn stricter_approval_count_wins_and_zero_rules_alone_is_unknown() {
        assert_eq!(required_approvals(Some(1), Some(2)), Some(2));
        assert_eq!(required_approvals(Some(2), None), Some(2));
        assert_eq!(required_approvals(Some(0), None), None);
        assert_eq!(required_approvals(None, Some(0)), Some(0));
        assert_eq!(required_approvals(None, None), None);
    }

    #[test]
    fn rerequested_reviewer_is_pending_and_draft_reviews_are_skipped() {
        let node = json!({
            "latestReviews": {"nodes": [
                {"state": "APPROVED", "author": {"login": "kim", "name": "Kim Lee", "avatarUrl": "https://example.test/k"}},
                {"state": "CHANGES_REQUESTED", "author": {"login": "sam", "name": null}},
                {"state": "PENDING", "author": {"login": "me"}}
            ]},
            "reviewRequests": {"nodes": [
                {"requestedReviewer": {"__typename": "User", "login": "sam", "name": "Sam"}},
                {"requestedReviewer": {"__typename": "Team", "slug": "web", "name": "Web", "organization": {"login": "acme"}}},
                {"requestedReviewer": {"__typename": "Mannequin", "login": "ghost"}}
            ]}
        });
        let reviewers = reviewers(&node);
        let summary: Vec<_> = reviewers
            .iter()
            .map(|reviewer| (reviewer.person.login.as_str(), reviewer.state))
            .collect();
        assert_eq!(
            summary,
            [
                ("kim", ReviewState::Approved),
                ("sam", ReviewState::Pending),
                ("acme/web", ReviewState::Pending),
            ]
        );
        assert_eq!(reviewers[2].person.kind, PersonKind::Team);
    }

    #[test]
    fn a_missing_organization_still_keeps_same_slug_teams_from_two_orgs() {
        let node = json!({
            "latestReviews": {"nodes": []},
            "reviewRequests": {"nodes": [
                {"requestedReviewer": {"__typename": "Team", "slug": "platform", "name": "Platform", "combinedSlug": "acme/platform", "organization": null}},
                {"requestedReviewer": {"__typename": "Team", "slug": "platform", "name": "Platform", "combinedSlug": "acme-labs/platform", "organization": null}}
            ]}
        });
        let items = reviewers(&node);
        let logins: Vec<_> = items
            .iter()
            .map(|reviewer| reviewer.person.login.as_str())
            .collect();
        assert_eq!(logins, ["acme/platform", "acme-labs/platform"]);
    }

    #[test]
    fn commenters_and_assignees_are_deduped_and_keep_bots() {
        let node = json!({
            "author": {"__typename": "Bot", "login": "deps-bot", "avatarUrl": "https://example.test/d"},
            "assignees": {"nodes": [{"login": "noor", "name": "Noor"}, {"login": "NOOR"}]},
            "comments": {"totalCount": 2, "nodes": [
                {"author": {"__typename": "Bot", "login": "ci-bot"}},
                {"author": {"__typename": "User", "login": "kim", "name": "Kim"}},
                {"author": null}
            ]},
            "reviewThreads": {"nodes": [
                {"comments": {"totalCount": 1, "nodes": [{"author": {"__typename": "User", "login": "KIM"}}]}}
            ]}
        });
        let people: Vec<_> = commenters(&node)
            .into_iter()
            .map(|person| (person.login, person.kind))
            .collect();
        assert_eq!(
            people,
            [
                ("ci-bot".to_string(), PersonKind::Bot),
                ("kim".to_string(), PersonKind::User),
            ]
        );
        let assignees = dedupe(nodes(node.get("assignees")).iter().filter_map(user_person));
        assert_eq!(assignees.len(), 1);
        assert_eq!(assignees[0].name.as_deref(), Some("Noor"));
        assert_eq!(
            node.get("author").and_then(actor_person).map(|p| p.kind),
            Some(PersonKind::Bot)
        );
    }

    #[test]
    fn feedback_keeps_bot_comments_reviews_and_unresolved_threads() {
        let node = json!({
            "comments": {"totalCount": 2, "nodes": [
                {"author": {"__typename": "Bot", "login": "dependabot[bot]"}, "body": "Bumps the date library from 1.0 to 1.1.", "url": "https://github.com/acme/widgets/pull/1#issuecomment-1", "createdAt": "2026-10-02T00:00:00Z"},
                {"author": {"__typename": "User", "login": "octocat"}, "body": "Thanks", "url": "https://github.com/acme/widgets/pull/1#issuecomment-2", "createdAt": "2026-10-01T00:00:00Z"}
            ]},
            "reviewThreads": {"nodes": [
                {"isResolved": false, "comments": {"totalCount": 1, "nodes": [
                    {"author": {"__typename": "User", "login": "copilot"}, "body": "Rename this before merging.", "url": "https://github.com/acme/widgets/pull/1#discussion_r1", "createdAt": "2026-10-03T00:00:00Z"}
                ]}},
                {"isResolved": true, "comments": {"totalCount": 1, "nodes": [
                    {"author": {"__typename": "User", "login": "sam"}, "body": "Looks good", "url": "https://github.com/acme/widgets/pull/1#discussion_r2", "createdAt": "2026-10-01T00:00:00Z"}
                ]}}
            ]},
            "latestReviews": {"nodes": [
                {"state": "COMMENTED", "body": "Left notes inline.", "url": "https://github.com/acme/widgets/pull/1#pullrequestreview-9", "submittedAt": "2026-10-04T00:00:00Z", "author": {"__typename": "Bot", "login": "review-app[bot]"}},
                {"state": "PENDING", "body": "draft", "author": {"__typename": "User", "login": "ada"}}
            ]}
        });
        let notes = feedback(&node);
        let logins: Vec<_> = notes.iter().map(|note| note.login.as_str()).collect();
        assert!(logins.contains(&"dependabot[bot]"));
        assert!(logins.contains(&"copilot"));
        assert!(logins.contains(&"review-app[bot]"));
        assert!(logins.contains(&"octocat"));
        assert!(!logins.contains(&"ada"));
        let copilot = notes.iter().find(|note| note.login == "copilot").unwrap();
        assert!(copilot.actor_bot);
        assert!(copilot.unresolved);
        assert_eq!(copilot.thread_id, Some(0));
        assert_eq!(copilot.snippet, "Rename this before merging.");
        let review = notes
            .iter()
            .find(|note| note.kind == NoteKind::Review)
            .unwrap();
        assert_eq!(review.at, "2026-10-04T00:00:00Z");
        assert_eq!(
            review.url,
            "https://github.com/acme/widgets/pull/1#pullrequestreview-9"
        );
    }

    #[test]
    fn draft_plan_error_is_recognised() {
        let plan = ProviderError::Api {
            code: "UNPROCESSABLE".into(),
            message: "Draft pull requests are not supported in this repository.".into(),
        };
        assert!(drafts_unsupported(&plan));
        assert!(!drafts_unsupported(&ProviderError::Forbidden(
            "nope".into()
        )));
    }
}
