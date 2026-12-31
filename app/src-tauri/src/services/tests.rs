//! Service tests over the demo seed. Slack is always a fake that records
//! what it would post; nothing here talks to a network.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use pr_nexus_core::domain::{Account, AccountId, AccountKind, AuthMode, ChatKind};
use pr_nexus_core::domain::{PrId, PrState, ProviderRef, PullRequest, TeamRef, VcsKind};
use pr_nexus_core::error::ProviderError;
use pr_nexus_core::providers::{
    ChatChannel, ChatProvider, ChatUser, OutgoingMessage, OwnershipInputs, OwnershipProbe, Page,
    PostedMessage, PrQuery, RateBudget, SyncedPullRequest, TeamMembers, VcsProvider, VcsUser,
};

use super::bulk::{self, BulkRequest};
use super::project_info::{self, JiraLinkInput};
use super::projects;
use super::prs::{self, PrFilter, PrStateFilter, PrStatus};
use super::review::{self, ChatSource};
use crate::error::AppError;
use crate::slack::ReviewTarget;
use crate::state::AppState;

struct Fixture {
    state: AppState,
    dir: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fixture(name: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!("pr-nexus-services-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let state = AppState::for_tests(&dir.join("test.db"), true);
    crate::demo::seed_if_empty(&state.store).unwrap();
    Fixture { state, dir }
}

fn pr_id(state: &AppState, number: u64) -> i64 {
    prs::list_prs(state, &PrFilter::default())
        .unwrap()
        .items
        .into_iter()
        .find(|item| item.row.number == number)
        .map(|item| item.row.id)
        .expect("seeded PR")
}

/// Records every post and answers like Slack would. Never sends anything.
#[derive(Default)]
struct FakeSlack {
    posts: Mutex<Vec<(String, Option<String>, String)>>,
    /// Channel ids read by id, in order.
    lookups: Mutex<Vec<String>>,
    /// How long each read takes.
    delay: Duration,
    calls: Concurrency,
}

/// Calls in flight now, and the most seen at once.
#[derive(Default)]
struct Concurrency {
    now: AtomicUsize,
    peak: AtomicUsize,
}

impl Concurrency {
    fn run<T>(&self, delay: Duration, work: impl FnOnce() -> T) -> T {
        let now = self.now.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        std::thread::sleep(delay);
        let out = work();
        self.now.fetch_sub(1, Ordering::SeqCst);
        out
    }
    fn peak(&self) -> usize {
        self.peak.load(Ordering::SeqCst)
    }
}

struct FakeChat {
    slack: Arc<FakeSlack>,
}

impl ChatProvider for FakeChat {
    fn kind(&self) -> ChatKind {
        ChatKind::Slack
    }
    fn whoami(&self) -> Result<ChatUser, ProviderError> {
        Ok(ChatUser {
            id: "U0ACME0001".into(),
            name: "ada".into(),
        })
    }
    fn list_channels(&self, _: Option<String>) -> Result<Page<ChatChannel>, ProviderError> {
        Err(ProviderError::Unsupported("fake".into()))
    }
    fn channel_info(&self, channel_id: &str) -> Result<ChatChannel, ProviderError> {
        self.slack.lookups.lock().unwrap().push(channel_id.into());
        // Slack knows two channels' names; any other read gives only the
        // id, like a probe that can't name the channel.
        let name = match channel_id {
            "C0ACME0002" => "new-channel",
            "C0ACME0003" => "docs-reviews",
            other => other,
        };
        Ok(self.slack.calls.run(self.slack.delay, || ChatChannel {
            id: channel_id.into(),
            name: name.into(),
        }))
    }
    fn post(&self, message: &OutgoingMessage<'_>) -> Result<PostedMessage, ProviderError> {
        let mut posts = self.slack.posts.lock().unwrap();
        posts.push((
            message.channel_id.to_owned(),
            message.thread_ts.map(str::to_owned),
            message.text.to_owned(),
        ));
        let ts = format!("1700000000.{:06}", posts.len());
        Ok(PostedMessage {
            channel_id: message.channel_id.to_owned(),
            permalink: Some(format!(
                "https://acme.slack.com/archives/{}/p{}",
                message.channel_id,
                ts.replace('.', "")
            )),
            thread_ts: message.thread_ts.map(str::to_owned),
            workspace: Some("acme".into()),
            ts,
        })
    }
    fn account_id(&self) -> AccountId {
        AccountId(1)
    }
}

impl ChatSource for Arc<FakeSlack> {
    fn chat(&self, _: &AppState, _: &str) -> Result<Arc<dyn ChatProvider>, AppError> {
        Ok(Arc::new(FakeChat {
            slack: Arc::clone(self),
        }))
    }
}

fn connect_fake_workspace(state: &AppState) {
    state
        .store
        .upsert_account(Account {
            id: AccountId(0),
            kind: AccountKind::Slack,
            display_name: "Acme Labs".into(),
            host: "acme.slack.com".into(),
            external_id: "T0ACME0001:U0ACME0001".into(),
            slack_workspace: Some("acme".into()),
            login: "ada".into(),
            auth_mode: AuthMode::SlackMcpOauth,
            keychain_key: Some("slack:T0ACME0001:U0ACME0001".into()),
            created_at: Utc::now(),
        })
        .unwrap();
}

fn channel() -> ReviewTarget {
    ReviewTarget {
        workspace: "acme".into(),
        team_id: Some("T0ACME0001".into()),
        workspace_name: String::new(),
        channel_id: "C0ACME0001".into(),
        channel_name: "team-reviews".into(),
    }
}

#[test]
fn project_lifecycle_and_links() {
    let fx = fixture("projects");
    let state = &fx.state;
    let created = projects::create_project(state, "Acme launch".into()).unwrap();
    projects::rename_project(state, created.id, "Acme rollout".into()).unwrap();
    let colored = projects::set_project_color(state, created.id, "#336699".into()).unwrap();
    assert_eq!(colored.color, "#336699");
    let pr = pr_id(state, 1);
    let outcome = projects::link_prs(state, created.id, vec![pr]).unwrap();
    assert_eq!(outcome.changed, 1);
    let links = projects::list_project_links(state, created.id).unwrap();
    assert!(
        links
            .iter()
            .any(|link| link.pr_id == pr && link.source == "manual")
    );
    let filter = PrFilter {
        project_id: Some(created.id),
        ..PrFilter::default()
    };
    assert_eq!(prs::list_prs(state, &filter).unwrap().total, 1);
    projects::unlink_pr(state, created.id, pr).unwrap();
    assert_eq!(prs::list_prs(state, &filter).unwrap().total, 0);
    projects::archive_project(state, created.id, true).unwrap();
    let listed = projects::list_projects(state).unwrap();
    let found = listed.iter().find(|p| p.id == created.id).unwrap();
    assert!(found.archived);
    assert_eq!(found.name, "Acme rollout");
    projects::archive_project(state, created.id, false).unwrap();
    let listed = projects::list_projects(state).unwrap();
    assert!(!listed.iter().find(|p| p.id == created.id).unwrap().archived);
    assert!(projects::link_prs(state, 9999, vec![pr]).is_err());
}

#[test]
fn link_candidates_returns_recent_unlinked_and_matches_pr_links() {
    let fx = fixture("link_candidates");
    let state = &fx.state;
    let project = projects::create_project(state, "Acme migration".into()).unwrap();
    let all = projects::link_candidates(state, project.id, String::new(), 10).unwrap();
    assert!(!all.is_empty());
    let target = all[0].clone();

    let by_hash = projects::link_candidates(
        state,
        project.id,
        format!("{}#{}", target.repo, target.number),
        10,
    )
    .unwrap();
    assert_eq!(by_hash.len(), 1);
    assert_eq!(by_hash[0].id, target.id);

    let by_url = projects::link_candidates(
        state,
        project.id,
        format!(
            "https://github.com/{}/pull/{}/files",
            target.repo, target.number
        ),
        10,
    )
    .unwrap();
    assert_eq!(by_url.len(), 1);
    assert_eq!(by_url[0].id, target.id);

    projects::link_prs(state, project.id, vec![target.id]).unwrap();
    let after = projects::link_candidates(state, project.id, String::new(), 10).unwrap();
    assert!(!after.iter().any(|row| row.id == target.id));
}

#[test]
fn list_prs_filters_and_pages() {
    let fx = fixture("list");
    let state = &fx.state;
    let all = prs::list_prs(state, &PrFilter::default()).unwrap();
    assert!(all.total >= 3);
    for item in &all.items {
        let both =
            item.statuses.contains(&PrStatus::Waiting) && item.statuses.contains(&PrStatus::Idle);
        assert!(!both, "waiting and idle are exclusive, as on the row");
    }
    let drafts = prs::list_prs(
        state,
        &PrFilter {
            statuses: vec![PrStatus::Draft],
            ..PrFilter::default()
        },
    )
    .unwrap();
    assert!(drafts.items.iter().all(|item| item.row.is_draft));
    let open = prs::list_prs(
        state,
        &PrFilter {
            state: Some(PrStateFilter::Open),
            author: Some("@NoSuchAuthor".into()),
            ..PrFilter::default()
        },
    )
    .unwrap();
    assert_eq!(open.total, 0);
    let first = prs::list_prs(
        state,
        &PrFilter {
            limit: Some(1),
            ..PrFilter::default()
        },
    )
    .unwrap();
    assert_eq!(first.items.len(), 1);
    let second = prs::list_prs(
        state,
        &PrFilter {
            limit: Some(1),
            cursor: first.next_cursor.clone(),
            ..PrFilter::default()
        },
    )
    .unwrap();
    assert_ne!(first.items[0].row.id, second.items[0].row.id);
    let repo = prs::list_prs(
        state,
        &PrFilter {
            repo: Some("ACME/widgets".into()),
            ..PrFilter::default()
        },
    )
    .unwrap();
    assert_eq!(repo.total, all.total);
    // The schema also takes the bare name.
    let bare = prs::list_prs(
        state,
        &PrFilter {
            repo: Some("Widgets".into()),
            ..PrFilter::default()
        },
    )
    .unwrap();
    assert_eq!(bare.total, all.total);
    let starred = PrFilter {
        starred: Some(true),
        ..PrFilter::default()
    };
    assert_eq!(prs::list_prs(state, &starred).unwrap().total, 0);
    let last = all.items.last().unwrap().row.id;
    project_info::set_pr_starred(state, last, true).unwrap();
    let only = prs::list_prs(state, &starred).unwrap();
    assert_eq!(only.total, 1);
    assert_eq!(only.items[0].row.id, last);
    assert!(only.items[0].row.starred);
    let pinned = prs::list_prs(state, &PrFilter::default()).unwrap();
    assert_eq!(pinned.items[0].row.id, last, "starred pins to the top");
    let unstarred = PrFilter {
        starred: Some(false),
        ..PrFilter::default()
    };
    assert_eq!(
        prs::list_prs(state, &unstarred).unwrap().total,
        all.total - 1
    );
}

#[test]
fn project_info_services_round_trip() {
    let fx = fixture("project-info");
    let state = &fx.state;
    let project = projects::create_project(state, "Acme info".into()).unwrap();
    let described =
        project_info::set_project_description(state, project.id, "Line one\nLine two".into())
            .unwrap();
    assert_eq!(described.description, "Line one\nLine two");

    let text = |text: &str| JiraLinkInput {
        text: Some(text.into()),
        ..JiraLinkInput::default()
    };
    let bare = project_info::add_jira_link(state, project.id, text("acme-7")).unwrap();
    assert_eq!(bare.key, "ACME-7");
    assert_eq!(bare.href, None, "a bare key needs jira.base_url");
    let url = "https://acme-labs.atlassian.net/browse/ACME-123";
    let linked = project_info::add_jira_link(state, project.id, text(url)).unwrap();
    assert_eq!(linked.key, "ACME-123");
    assert_eq!(linked.href.as_deref(), Some(url));
    assert!(project_info::add_jira_link(state, project.id, text("not a key")).is_err());

    let mut prefs = pr_nexus_core::settings::preferences(&state.store).unwrap();
    prefs.jira_base_url = "https://acme-labs.atlassian.net/".into();
    pr_nexus_core::settings::save_preferences(&state.store, &prefs).unwrap();
    let listed = projects::list_projects(state).unwrap();
    let shown = listed.iter().find(|p| p.id == project.id).unwrap();
    assert_eq!(shown.jira_links.len(), 2);
    assert_eq!(
        shown.jira_links[0].href.as_deref(),
        Some("https://acme-labs.atlassian.net/browse/ACME-7")
    );

    let reordered =
        project_info::set_jira_links(state, project.id, vec![text(url), text("ACME-7")]).unwrap();
    assert_eq!(reordered[0].key, "ACME-123");
    project_info::remove_jira_link(state, reordered[1].id).unwrap();
    assert_eq!(
        project_info::list_jira_links(state, project.id)
            .unwrap()
            .len(),
        1
    );

    let pr = pr_id(state, 1);
    assert_eq!(project_info::pr_note(state, pr).unwrap().note, "");
    let saved = project_info::set_pr_note(state, pr, "Check the rollout".into()).unwrap();
    assert!(saved.updated_at.is_some());
    assert_eq!(
        project_info::pr_note(state, pr).unwrap().note,
        "Check the rollout"
    );
    project_info::set_pr_note(state, pr, "  ".into()).unwrap();
    assert_eq!(project_info::pr_note(state, pr).unwrap().updated_at, None);

    assert!(project_info::set_pr_starred(state, pr, true).unwrap());
    assert!(project_info::set_pr_starred(state, pr, true).unwrap());
    assert!(project_info::is_pr_starred(state, pr).unwrap());
    assert!(!project_info::set_pr_starred(state, pr, false).unwrap());
    assert!(!project_info::is_pr_starred(state, pr).unwrap());
}

#[test]
fn status_names_are_stable() {
    let names: Vec<String> = PrStatus::ALL
        .iter()
        .map(|status| serde_json::to_string(status).unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "\"draft\"",
            "\"ready\"",
            "\"blocked\"",
            "\"unknown\"",
            "\"no_review\"",
            "\"ci_trouble\"",
            "\"declined\"",
            "\"merge_ready\"",
            "\"waiting\"",
            "\"idle\""
        ]
    );
    let filter: PrFilter =
        serde_json::from_str(r#"{"statuses":["merge_ready","ci_trouble"],"state":"open"}"#)
            .unwrap();
    assert_eq!(filter.statuses, [PrStatus::MergeReady, PrStatus::CiTrouble]);
}

#[test]
fn review_request_then_bump_post_through_the_fake() {
    let fx = fixture("review");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let pr = pr_id(state, 1);

    let before = review::preview(state, pr, channel()).unwrap();
    assert_eq!(before.action, "request");
    assert!(
        slack.posts.lock().unwrap().is_empty(),
        "preview posts nothing"
    );

    let sent = review::send(state, &slack, pr, channel(), &[], Some("Thanks!"), None).unwrap();
    assert_eq!(sent.channel_id, "C0ACME0001");
    {
        let posts = slack.posts.lock().unwrap();
        assert_eq!(posts.len(), 1);
        assert!(posts[0].1.is_none(), "a request is a new message");
    }

    let again = review::preview(state, pr, channel()).unwrap();
    assert_eq!(again.action, "bump");
}

#[test]
fn bulk_preview_posts_nothing_and_send_uses_the_fake() {
    let fx = fixture("bulk");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let ids: Vec<i64> = prs::list_prs(
        state,
        &PrFilter {
            state: Some(PrStateFilter::Open),
            ..PrFilter::default()
        },
    )
    .unwrap()
    .items
    .iter()
    .map(|item| item.row.id)
    .collect();
    let request: BulkRequest = serde_json::from_value(serde_json::json!({
        "pr_ids": ids,
        "target": channel_json(),
    }))
    .unwrap();
    let preview = bulk::preview(state, &request).unwrap();
    assert!(slack.posts.lock().unwrap().is_empty());
    let fingerprints: Vec<String> = preview
        .cards
        .iter()
        .map(|card| card.fingerprint.clone())
        .collect();
    let result = bulk::send(state, &slack, &request, &fingerprints).unwrap();
    let posted = slack.posts.lock().unwrap().len();
    let sent = result
        .results
        .iter()
        .filter(|outcome| outcome.outcome == "sent")
        .count();
    assert_eq!(posted > 0, sent > 0);
}

#[test]
fn previews_warn_about_drafts_without_blocking() {
    use pr_nexus_core::domain::PrId;
    let fx = fixture("draft-warning");
    let state = &fx.state;
    connect_fake_workspace(state);
    let pr = pr_id(state, 1);

    state.store.set_pull_request_draft(PrId(pr), false).unwrap();
    let ready = review::preview(state, pr, channel()).unwrap();
    assert!(ready.pr_warnings.is_empty(), "{:?}", ready.pr_warnings);

    state.store.set_pull_request_draft(PrId(pr), true).unwrap();
    let draft = review::preview(state, pr, channel()).unwrap();
    assert_eq!(draft.pr_warnings.len(), 1);
    assert_eq!(draft.pr_warnings[0].kind, "draft");
    assert_eq!(draft.pr_warnings[0].pr_id, pr);
    assert_eq!(draft.pr_warnings[0].number, 1);
    let json = serde_json::to_value(&draft).unwrap();
    assert_eq!(json["pr_warnings"][0]["kind"], "draft");

    let request: BulkRequest = serde_json::from_value(serde_json::json!({
        "pr_ids": [pr],
        "target": channel_json(),
    }))
    .unwrap();
    let bulk = bulk::preview(state, &request).unwrap();
    assert_eq!(bulk.pr_warnings.len(), 1);
    assert_eq!(bulk.pr_warnings[0].pr_id, pr);
    assert!(
        bulk.skipped
            .iter()
            .all(|skip| !skip.detail.contains("draft")),
        "a draft warns but is not skipped: {:?}",
        bulk.skipped
    );

    state.store.set_pull_request_draft(PrId(pr), false).unwrap();
    assert!(
        bulk::preview(state, &request)
            .unwrap()
            .pr_warnings
            .is_empty()
    );
}

#[test]
fn mark_ready_refreshes_the_preview_and_keeps_a_real_ci_block() {
    use pr_nexus_core::domain::{ChecksState, PrId, ReviewDecision};

    let fx = fixture("ready-preview");
    let state = &fx.state;
    connect_fake_workspace(state);
    let failing = pr_id(state, 3);
    let passing = pr_id(state, 1);
    let bulk_of = |ids: Vec<i64>, one_channel: bool| -> BulkRequest {
        let mut body = serde_json::json!({ "pr_ids": ids });
        if one_channel {
            body["target"] = channel_json();
        }
        serde_json::from_value(body).unwrap()
    };

    state
        .store
        .set_pull_request_draft(PrId(failing), true)
        .unwrap();
    state
        .store
        .set_pull_request_draft(PrId(passing), true)
        .unwrap();
    let before = bulk::preview(state, &bulk_of(vec![failing, passing], true)).unwrap();
    assert!(
        before
            .pr_warnings
            .iter()
            .any(|warning| warning.pr_id == failing),
        "{:?}",
        before.pr_warnings
    );
    assert!(
        before
            .pr_warnings
            .iter()
            .any(|warning| warning.pr_id == passing),
        "{:?}",
        before.pr_warnings
    );
    assert!(
        before
            .skipped
            .iter()
            .any(|skip| { skip.pr.pr_id == failing && skip.detail.contains("requested changes") }),
        "changes requested still skip the PR: {:?}",
        before.skipped
    );
    assert!(
        before
            .skipped
            .iter()
            .all(|skip| !skip.detail.contains("check ci is fail")),
        "a failing check is a note, not a skip: {:?}",
        before.skipped
    );
    assert!(
        before.cards.iter().any(|card| card
            .messages
            .iter()
            .any(|message| message.prs.iter().any(|item| item.pr_id == passing))),
        "a draft whose checks pass is in the message, not skipped: {:?}",
        before.skipped
    );

    state
        .store
        .set_pull_request_draft(PrId(failing), false)
        .unwrap();
    state
        .store
        .set_pull_request_draft(PrId(passing), false)
        .unwrap();
    let after = bulk::preview(state, &bulk_of(vec![failing, passing], true)).unwrap();
    assert!(
        after
            .pr_warnings
            .iter()
            .all(|warning| warning.kind != "draft"),
        "{:?}",
        after.pr_warnings
    );
    assert!(
        after
            .skipped
            .iter()
            .any(|skip| { skip.pr.pr_id == failing && skip.detail.contains("requested changes") }),
        "clearing the draft does not clear requested changes: {:?}",
        after.skipped
    );
    assert!(
        after
            .skipped
            .iter()
            .all(|skip| !skip.detail.contains("check ci is fail")),
        "a failing check stays a note after the draft is cleared: {:?}",
        after.skipped
    );
    assert!(after.cards.iter().any(|card| {
        card.messages
            .iter()
            .any(|message| message.prs.iter().any(|item| item.pr_id == passing))
    }));

    let mut row = state
        .store
        .get_pull_request(PrId(failing))
        .unwrap()
        .unwrap();
    assert_eq!(row.checks, ChecksState::Failure);
    row.checks = ChecksState::Success;
    row.review_decision = Some(ReviewDecision::Approved);
    state.store.update_pull_request_gate(&row).unwrap();
    let refreshed = bulk::preview(state, &bulk_of(vec![failing], true)).unwrap();
    assert!(
        refreshed
            .skipped
            .iter()
            .all(|skip| !skip.detail.contains("check ci is fail")),
        "{:?}",
        refreshed.skipped
    );
    assert!(
        refreshed.cards.iter().any(|card| card
            .messages
            .iter()
            .any(|message| message.prs.iter().any(|item| item.pr_id == failing))),
        "a status write-back that reports success includes the PR: {:?}",
        refreshed.skipped
    );

    let passing_row = state
        .store
        .get_pull_request(PrId(passing))
        .unwrap()
        .unwrap();
    crate::slack::lock(&state.owners).insert(
        passing,
        crate::state::OwnersEntry {
            head_sha: passing_row.head_sha.clone(),
            base_ref: passing_row.base_ref.clone(),
            is_draft: passing_row.is_draft,
            checks: ChecksState::Failure,
            at: std::time::Instant::now(),
            blocked: Some("check ci is fail".into()),
            teams: Vec::new(),
            groups: Vec::new(),
            detail: None,
        },
    );
    let stale = bulk::preview(state, &bulk_of(vec![passing], false)).unwrap();
    assert!(
        stale
            .skipped
            .iter()
            .all(|skip| !skip.detail.contains("check ci is fail")),
        "an owner decision recorded for a different checks rollup is not reused: {:?}",
        stale.skipped
    );

    row.checks = ChecksState::Failure;
    state.store.update_pull_request_gate(&row).unwrap();
    let failing_row = state
        .store
        .get_pull_request(PrId(failing))
        .unwrap()
        .unwrap();
    crate::slack::lock(&state.owners).insert(
        failing,
        crate::state::OwnersEntry {
            head_sha: failing_row.head_sha.clone(),
            base_ref: failing_row.base_ref.clone(),
            is_draft: failing_row.is_draft,
            checks: failing_row.checks,
            at: std::time::Instant::now(),
            blocked: Some("check ci is fail".into()),
            teams: Vec::new(),
            groups: Vec::new(),
            detail: None,
        },
    );
    let cached = bulk::preview(state, &bulk_of(vec![failing], true)).unwrap();
    assert!(
        cached
            .skipped
            .iter()
            .all(|skip| !skip.detail.contains("check ci is fail")),
        "a cached failing check does not keep the PR out: {:?}",
        cached.skipped
    );
    assert!(
        cached
            .pr_warnings
            .iter()
            .any(|warning| { warning.pr_id == failing && warning.kind == "checks" }),
        "{:?}",
        cached.pr_warnings
    );
    assert!(cached.cards.iter().any(|card| {
        card.messages
            .iter()
            .any(|message| message.prs.iter().any(|item| item.pr_id == failing))
    }));
}

#[test]
fn a_branch_behind_its_base_warns_but_is_still_sent() {
    use pr_nexus_core::domain::{MergeStateStatus, PrId};

    let fx = fixture("behind-note");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let pr = pr_id(state, 1);
    let mut row = state.store.get_pull_request(PrId(pr)).unwrap().unwrap();
    row.merge_state = MergeStateStatus::Behind;
    state.store.update_pull_request_gate(&row).unwrap();
    let base = row.base_ref.clone();
    assert!(!base.is_empty());

    let preview = review::preview(state, pr, channel()).unwrap();
    assert_eq!(
        preview
            .pr_warnings
            .iter()
            .map(|w| (w.kind.as_str(), w.message.clone()))
            .collect::<Vec<_>>(),
        [("behind", format!("#1 is behind {base}."))]
    );

    let request: BulkRequest = serde_json::from_value(serde_json::json!({
        "pr_ids": [pr],
        "target": channel_json(),
    }))
    .unwrap();
    let bulk = bulk::preview(state, &request).unwrap();
    assert!(
        bulk.skipped.is_empty(),
        "behind is not a skip: {:?}",
        bulk.skipped
    );
    assert!(
        bulk.pr_warnings
            .iter()
            .any(|w| w.pr_id == pr && w.kind == "behind")
    );

    review::send(state, &slack, pr, channel(), &[], None, None)
        .expect("a branch behind its base does not block the request");
    assert_eq!(slack.posts.lock().unwrap().len(), 1);
}

#[test]
fn failing_checks_stay_in_the_request_and_pending_checks_do_not() {
    use pr_nexus_core::domain::{ChecksState, PrId};

    let fx = fixture("checks-note");
    let state = &fx.state;
    connect_fake_workspace(state);
    let failing = pr_id(state, 1);
    let pending = pr_id(state, 2);
    let mut row = state
        .store
        .get_pull_request(PrId(failing))
        .unwrap()
        .unwrap();
    row.checks = ChecksState::Failure;
    state.store.update_pull_request_gate(&row).unwrap();
    map_team(state, "acme/billing", "C0ACME0001", "team-reviews");
    crate::slack::lock(&state.owners).insert(
        failing,
        crate::state::OwnersEntry {
            head_sha: row.head_sha.clone(),
            base_ref: row.base_ref.clone(),
            is_draft: row.is_draft,
            checks: row.checks,
            at: std::time::Instant::now(),
            blocked: Some("check ci is fail".into()),
            teams: vec!["acme/billing".into()],
            groups: Vec::new(),
            detail: None,
        },
    );
    let request: BulkRequest = serde_json::from_value(serde_json::json!({
        "pr_ids": [failing, pending]
    }))
    .unwrap();
    let preview = bulk::preview(state, &request).unwrap();
    assert!(
        preview.cards.iter().any(|card| card
            .messages
            .iter()
            .any(|message| { message.prs.iter().any(|item| item.pr_id == failing) })),
        "a failing check is still requested: {:?}",
        preview.skipped
    );
    assert!(preview.pr_warnings.iter().any(|warning| {
        warning.pr_id == failing
            && warning.kind == "checks"
            && warning.message.contains("failing checks")
    }));
    assert!(
        preview
            .skipped
            .iter()
            .any(|skip| skip.pr.pr_id == pending && skip.detail.contains("pending")),
        "{:?}",
        preview.skipped
    );
}

#[test]
fn codeowners_lines_become_one_send_each() {
    use pr_nexus_core::domain::{PrId, RequestStatus};

    let fx = fixture("codeowners-lines");
    let state = &fx.state;
    connect_fake_workspace(state);
    let id = pr_id(state, 1);
    for request in state
        .store
        .list_review_requests(PrId(id))
        .unwrap()
        .into_iter()
        .filter(|request| request.status == RequestStatus::Active)
    {
        state
            .store
            .close_review_request(
                request.id,
                pr_nexus_core::domain::CloseReason::Dismissed,
                Utc::now(),
            )
            .unwrap();
    }
    map_team(state, "acme/team-a", "C0ACME0001", "team-a");
    map_team(state, "acme/team-b", "C0ACME0002", "team-b");
    map_team(state, "acme/team-c", "C0ACME0003", "team-c");
    let row = state.store.get_pull_request(PrId(id)).unwrap().unwrap();
    let group = |group_id: &str, pattern: &str, teams: &[&str]| crate::commands::OwnerGroupDto {
        id: group_id.into(),
        pattern: pattern.into(),
        teams: teams.iter().map(|team| (*team).to_owned()).collect(),
        users: Vec::new(),
        satisfied: false,
    };
    let line_a = "teams:acme/team-a,acme/team-b|users:";
    let line_c = "teams:acme/team-c,acme/team-d|users:";
    let remember = |groups: Vec<crate::commands::OwnerGroupDto>| {
        crate::slack::lock(&state.owners).insert(
            id,
            crate::state::OwnersEntry {
                head_sha: row.head_sha.clone(),
                base_ref: row.base_ref.clone(),
                is_draft: row.is_draft,
                checks: row.checks,
                at: std::time::Instant::now(),
                blocked: None,
                teams: vec!["acme/team-a".into()],
                groups,
                detail: None,
            },
        );
    };
    remember(vec![
        group(line_a, "*", &["acme/team-a", "acme/team-b"]),
        group(line_c, "/billing/", &["acme/team-c", "acme/team-d"]),
    ]);
    let request = |choices: serde_json::Value| -> BulkRequest {
        serde_json::from_value(serde_json::json!({
            "pr_ids": [id],
            "group_choices": choices,
        }))
        .unwrap()
    };
    let preview = bulk::preview(state, &request(serde_json::json!([]))).unwrap();
    let channels: Vec<&str> = preview
        .cards
        .iter()
        .map(|card| card.target.channel_id.as_str())
        .collect();
    assert_eq!(
        channels,
        vec!["C0ACME0001", "C0ACME0003"],
        "{:?}",
        preview.skipped
    );
    assert!(preview.groups.iter().any(|group| {
        group.group_id == line_a && group.selected.as_deref() == Some("acme/team-a")
    }));
    assert!(preview.groups.iter().all(|group| group.hint.is_none()));

    let switched = bulk::preview(
        state,
        &request(serde_json::json!([{
            "pr_id": id,
            "group_id": line_a,
            "team": "acme/team-b"
        }])),
    )
    .unwrap();
    assert!(
        switched
            .cards
            .iter()
            .any(|card| card.target.channel_id == "C0ACME0002")
    );
    assert!(switched.groups.iter().any(|group| {
        group.group_id == line_a
            && group.selected.as_deref() == Some("acme/team-b")
            && group.channel_id.as_deref() == Some("C0ACME0002")
    }));

    map_team(state, "acme/team-c", "C0ACME0001", "team-a");
    let merged = bulk::preview(state, &request(serde_json::json!([]))).unwrap();
    assert_eq!(merged.cards.len(), 1, "{:?}", merged.cards);
    assert_eq!(merged.cards[0].target.channel_id, "C0ACME0001");

    remember(vec![
        group(line_a, "*", &["acme/team-a", "acme/team-b"]),
        group(line_c, "/billing/", &["acme/team-e"]),
    ]);
    let hinted = bulk::preview(state, &request(serde_json::json!([]))).unwrap();
    assert_eq!(hinted.cards.len(), 1);
    assert!(hinted.groups.iter().any(|group| {
        group.group_id == line_c
            && group.needs_channel
            && group
                .hint
                .as_deref()
                .is_some_and(|hint| hint.contains("No Slack channel"))
    }));
    assert!(hinted.skipped.is_empty(), "{:?}", hinted.skipped);

    let picked = bulk::preview(
        state,
        &serde_json::from_value(serde_json::json!({
            "pr_ids": [id],
            "group_channels": [{
                "pr_id": id,
                "group_id": line_c,
                "target": {
                    "workspace": "acme",
                    "channel_id": "C0ACME0009",
                    "channel_name": "ops-reviews"
                }
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let picked_channels: Vec<&str> = picked
        .cards
        .iter()
        .map(|card| card.target.channel_id.as_str())
        .collect();
    assert!(
        picked_channels.contains(&"C0ACME0009"),
        "{picked_channels:?}"
    );
    assert!(picked.groups.iter().any(|group| {
        group.group_id == line_c
            && group.channel_id.as_deref() == Some("C0ACME0009")
            && !group.needs_channel
    }));

    let same = bulk::preview(
        state,
        &serde_json::from_value(serde_json::json!({
            "pr_ids": [id],
            "group_channels": [{
                "pr_id": id,
                "group_id": line_c,
                "target": {
                    "workspace": "acme",
                    "channel_id": "C0ACME0001",
                    "channel_name": "team-a"
                }
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        same.cards.len(),
        1,
        "same channel is one message: {:?}",
        same.cards
    );
    assert_eq!(same.cards[0].messages.len(), 1);
}

/// An open thread in one channel does not drop the other CODEOWNERS line.
/// The requested channel is a bump; a line with no mapping stays a card the
/// user can still address.
#[test]
fn an_open_request_does_not_hide_other_codeowners_lines() {
    use pr_nexus_core::domain::{
        AccountKind, PrId, ProviderRef, RequestSource, RequestStatus, ReviewRequest,
        ReviewRequestId,
    };

    let fx = fixture("codeowners-open-request");
    let state = &fx.state;
    connect_fake_workspace(state);
    let id = pr_id(state, 1);
    for request in state.store.list_review_requests(PrId(id)).unwrap() {
        if request.status == RequestStatus::Active {
            state
                .store
                .close_review_request(
                    request.id,
                    pr_nexus_core::domain::CloseReason::Dismissed,
                    Utc::now(),
                )
                .unwrap();
        }
    }
    map_team(state, "acme/team-a", "C0ACME0001", "team-a-pr-reviews");
    let account = state
        .store
        .list_accounts()
        .unwrap()
        .into_iter()
        .find(|account| account.kind == AccountKind::Slack)
        .expect("slack account");
    state
        .store
        .insert_review_request(ReviewRequest {
            id: ReviewRequestId(0),
            pr: PrId(id),
            root: ProviderRef {
                account: account.id,
                id: "C0ACME0001:1700000000.000100".into(),
            },
            workspace: "acme".into(),
            team_id: None,
            channel_id: "C0ACME0001".into(),
            channel_name: "team-a-pr-reviews".into(),
            root_ts: "1700000000.000100".into(),
            permalink: None,
            requested_at: Utc::now() - chrono::Duration::days(3),
            last_bumped_at: None,
            bump_count: 0,
            status: RequestStatus::Active,
            closed_at: None,
            source: RequestSource::App,
        })
        .unwrap();
    let row = state.store.get_pull_request(PrId(id)).unwrap().unwrap();
    let group = |group_id: &str, pattern: &str, teams: &[&str]| crate::commands::OwnerGroupDto {
        id: group_id.into(),
        pattern: pattern.into(),
        teams: teams.iter().map(|team| (*team).to_owned()).collect(),
        users: Vec::new(),
        satisfied: false,
    };
    let line_a = "teams:acme/team-a|users:";
    let line_b = "teams:acme/team-b|users:";
    crate::slack::lock(&state.owners).insert(
        id,
        crate::state::OwnersEntry {
            head_sha: row.head_sha.clone(),
            base_ref: row.base_ref.clone(),
            is_draft: row.is_draft,
            checks: row.checks,
            at: std::time::Instant::now(),
            blocked: None,
            teams: vec!["acme/team-a".into(), "acme/team-b".into()],
            groups: vec![
                group(line_a, "/src/", &["acme/team-a"]),
                group(line_b, "/billing/", &["acme/team-b"]),
            ],
            detail: None,
        },
    );
    let preview = bulk::preview(
        state,
        &serde_json::from_value(serde_json::json!({ "pr_ids": [id] })).unwrap(),
    )
    .unwrap();
    assert!(
        preview
            .groups
            .iter()
            .any(|group| group.group_id == line_a && !group.needs_channel),
        "mapped line stays: {:?}",
        preview.groups
    );
    assert!(
        preview
            .groups
            .iter()
            .any(|group| group.group_id == line_b && group.needs_channel),
        "unmapped line is still proposed: {:?}",
        preview.groups
    );
    assert_eq!(preview.cards.len(), 1, "{:?}", preview.cards);
    assert_eq!(preview.cards[0].target.channel_id, "C0ACME0001");
    assert_eq!(preview.cards[0].messages[0].action, "bump");
    assert!(preview.skipped.is_empty(), "{:?}", preview.skipped);

    map_team(state, "acme/team-b", "C0ACME0004", "team-b-pr-reviews");
    let both = bulk::preview(
        state,
        &serde_json::from_value(serde_json::json!({ "pr_ids": [id] })).unwrap(),
    )
    .unwrap();
    assert_eq!(
        both.cards.len(),
        2,
        "the other team is its own send: {:?}",
        both.cards
    );
    assert!(both.cards.iter().any(|card| {
        card.target.channel_id == "C0ACME0001"
            && card.messages.iter().any(|message| message.action == "bump")
    }));
    assert!(both.cards.iter().any(|card| {
        card.target.channel_id == "C0ACME0004"
            && card
                .messages
                .iter()
                .any(|message| message.action == "request")
    }));

    let dropped = bulk::preview(
        state,
        &serde_json::from_value(serde_json::json!({
            "pr_ids": [id],
            "skipped_groups": [{ "pr_id": id, "group_id": line_a }]
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(
        dropped.groups.iter().all(|group| group.group_id != line_a),
        "removed group is gone: {:?}",
        dropped.groups
    );
    assert!(
        dropped
            .groups
            .iter()
            .any(|group| group.group_id == line_b && !group.needs_channel)
    );
    assert_eq!(dropped.cards.len(), 1, "{:?}", dropped.cards);
    assert_eq!(dropped.cards[0].target.channel_id, "C0ACME0004");
    assert_eq!(dropped.cards[0].messages[0].action, "request");
}

fn channel_json() -> serde_json::Value {
    serde_json::json!({
        "workspace": "acme",
        "team_id": "T0ACME0001",
        "workspace_name": "",
        "channel_id": "C0ACME0001",
        "channel_name": "team-reviews",
    })
}

#[test]
fn branch_status_and_update_go_through_the_demo_provider() {
    use pr_nexus_core::branch::BranchState;
    let fixture = fixture("branch");
    let state = &fixture.state;
    let id = pr_id(
        state,
        prs::list_prs(state, &PrFilter::default()).unwrap().items[0]
            .row
            .number,
    );
    let status = super::branch::branch_status(state, id).unwrap();
    assert!(status.conflicts_url.ends_with("/conflicts"));
    assert_ne!(status.state, BranchState::Checking);
    let cached = super::branch::branch_status_cached(state, id).unwrap();
    assert_eq!(cached, status);
    let updated = super::branch::update_branch(state, id, "merge").unwrap();
    assert_eq!(updated.branch.base_ref, status.base_ref);
    let err = super::branch::update_branch(state, id, "squash").unwrap_err();
    assert_eq!(err.kind, "validation");
}

/// An open PR of the seed whose owners resolve to at least one team, and
/// that team (`org/slug`).
fn pr_with_team(state: &AppState) -> (i64, String) {
    prs::list_prs(
        state,
        &PrFilter {
            state: Some(PrStateFilter::Open),
            ..PrFilter::default()
        },
    )
    .unwrap()
    .items
    .iter()
    .find_map(|item| {
        let stored = crate::slack::load_pr(&state.store, item.row.id).ok()?;
        if stored.state != pr_nexus_core::domain::PrState::Open
            || !stored
                .involvement
                .contains(pr_nexus_core::domain::Involvement::AUTHOR)
        {
            return None;
        }
        let detail = prs::pr_detail(state, item.row.id).ok()?;
        if detail.readiness == "blocked" {
            return None;
        }
        let teams = if detail.mandatory_teams.is_empty() {
            detail.candidate_teams
        } else {
            detail.mandatory_teams
        };
        teams.first().cloned().map(|team| (item.row.id, team))
    })
    .map(|(pr, team)| {
        // Start from no tracked thread: dismiss the demo's seeded request.
        let requests = state
            .store
            .list_review_requests(pr_nexus_core::domain::PrId(pr))
            .unwrap();
        for request in requests
            .iter()
            .filter(|r| r.status == pr_nexus_core::domain::RequestStatus::Active)
        {
            state
                .store
                .close_review_request(
                    request.id,
                    pr_nexus_core::domain::CloseReason::Dismissed,
                    Utc::now(),
                )
                .unwrap();
        }
        (pr, team)
    })
    .expect("a seeded PR with an owning team")
}

fn map_team(state: &AppState, team: &str, channel_id: &str, channel_name: &str) {
    let (org, slug) = team.trim_start_matches('@').split_once('/').unwrap();
    pr_nexus_core::mapping::save_user_mapping(
        &state.store,
        pr_nexus_core::mapping::CsvRow {
            github_org: org.into(),
            team_slug: slug.into(),
            team_name: String::new(),
            slack_channel_name: channel_name.into(),
            slack_channel_id: channel_id.into(),
            slack_workspace: "acme".into(),
            slack_team_id: "T0ACME0001".into(),
        },
        false,
        Utc::now(),
    )
    .unwrap();
}

/// The channel id is the truth: a mapping saved with a stale name still
/// previews (bulk and single) under the name Slack gives for the id, and a
/// channel Slack can't name keeps its stored name.
#[test]
fn preview_names_the_channel_from_its_id() {
    let fx = fixture("remap-name");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let (pr, team) = pr_with_team(state);
    map_team(state, &team, "C0ACME0002", "stale-name");

    let request: BulkRequest =
        serde_json::from_value(serde_json::json!({ "pr_ids": [pr] })).unwrap();
    let preview = bulk::preview_with(state, &slack, &bulk::LiveVcs, &request).unwrap();
    assert_eq!(preview.cards.len(), 1, "{:?}", preview.cards);
    assert_eq!(preview.cards[0].target.channel_id, "C0ACME0002");
    assert_eq!(preview.cards[0].target.channel_name, "new-channel");

    let single = review::preview_with(
        state,
        &slack,
        pr,
        ReviewTarget {
            channel_id: "C0ACME0002".into(),
            channel_name: "stale-name".into(),
            ..channel()
        },
    )
    .unwrap();
    assert_eq!(single.target.channel_name, "new-channel");

    let unnamed = review::preview_with(state, &slack, pr, channel()).unwrap();
    assert_eq!(
        unnamed.target.channel_name, "team-reviews",
        "stored fallback"
    );
}

/// Bug: after a team was remapped, the bulk card named the new channel and
/// the send bumped the tracked thread in the old one. Now the preview and
/// the send both target the newly mapped channel, as a new request.
#[test]
fn remapped_team_gets_a_new_request_in_the_mapped_channel() {
    let fx = fixture("remap-bulk");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let (pr, team) = pr_with_team(state);
    map_team(state, &team, "C0ACME0001", "old-channel");
    let old = ReviewTarget {
        channel_id: "C0ACME0001".into(),
        channel_name: "old-channel".into(),
        ..channel()
    };
    review::send(
        state,
        &slack,
        pr,
        old.clone(),
        std::slice::from_ref(&team),
        None,
        None,
    )
    .unwrap();
    map_team(state, &team, "C0ACME0002", "new-channel");
    let before = slack.posts.lock().unwrap().len();

    let request: BulkRequest =
        serde_json::from_value(serde_json::json!({ "pr_ids": [pr] })).unwrap();
    let preview = bulk::preview(state, &request).unwrap();
    assert_eq!(
        preview.cards.len(),
        1,
        "{:?} {:?}",
        preview.cards,
        serde_json::to_string(&preview.skipped).unwrap()
    );
    let card = &preview.cards[0];
    assert_eq!(card.target.channel_id, "C0ACME0002");
    assert_eq!(card.target.channel_name, "new-channel");
    assert_eq!(card.messages.len(), 1);
    assert_eq!(card.messages[0].action, "request");
    assert!(card.warnings.is_empty(), "{:?}", card.warnings);
    assert_eq!(card.notes.len(), 1);
    assert!(card.notes[0].contains("#new-channel"), "{}", card.notes[0]);
    assert!(card.notes[0].contains("#old-channel"), "{}", card.notes[0]);

    let result = bulk::send(
        state,
        &slack,
        &request,
        std::slice::from_ref(&card.fingerprint),
    )
    .unwrap();
    assert!(result.results.iter().all(|r| r.outcome == "sent"));
    let posts = slack.posts.lock().unwrap();
    assert_eq!(posts.len(), before + 1);
    assert_eq!(posts[before].0, "C0ACME0002", "posted where the card said");
    assert!(
        posts[before].1.is_none(),
        "a new top-level request, not a bump"
    );
}

/// The single-PR dialog opens on the mapped channel (a new request); the old
/// thread stays an explicit pick, and picking it previews a bump that names
/// the old channel, where the send then goes.
#[test]
fn remapped_team_keeps_the_old_thread_as_an_explicit_pick() {
    let fx = fixture("remap-single");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let (pr, team) = pr_with_team(state);
    map_team(state, &team, "C0ACME0001", "old-channel");
    let old = ReviewTarget {
        channel_id: "C0ACME0001".into(),
        channel_name: "old-channel".into(),
        ..channel()
    };
    review::send(
        state,
        &slack,
        pr,
        old.clone(),
        std::slice::from_ref(&team),
        None,
        None,
    )
    .unwrap();
    map_team(state, &team, "C0ACME0002", "new-channel");
    let before = slack.posts.lock().unwrap().len();

    let stored = crate::slack::load_pr(&state.store, pr).unwrap();
    let choices =
        crate::slack::targets_for(&state.store, &stored, std::slice::from_ref(&team)).unwrap();
    let sources: Vec<(&str, &str)> = choices
        .iter()
        .map(|c| (c.target.channel_id.as_str(), c.source.as_str()))
        .collect();
    assert_eq!(
        sources,
        [("C0ACME0002", "mapping"), ("C0ACME0001", "previous")]
    );

    let fresh = review::preview(state, pr, choices[0].target.clone()).unwrap();
    assert_eq!(fresh.action, "request");
    assert_eq!(fresh.target.channel_name, "new-channel");

    let bump = review::preview(state, pr, choices[1].target.clone()).unwrap();
    assert_eq!(bump.action, "bump");
    assert_eq!(bump.target.channel_name, "old-channel");
    review::send(
        state,
        &slack,
        pr,
        choices[1].target.clone(),
        &[team],
        None,
        None,
    )
    .unwrap();
    let posts = slack.posts.lock().unwrap();
    assert_eq!(posts[before].0, "C0ACME0001");
    assert!(posts[before].1.is_some(), "a reply in the old thread");
}

/// Teams still mapped where the request lives keep bumping it.
#[test]
fn unchanged_mapping_still_bumps_the_tracked_thread() {
    let fx = fixture("remap-none");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let (pr, team) = pr_with_team(state);
    map_team(state, &team, "C0ACME0001", "team-reviews");
    review::send(
        state,
        &slack,
        pr,
        channel(),
        std::slice::from_ref(&team),
        None,
        None,
    )
    .unwrap();
    let request: BulkRequest =
        serde_json::from_value(serde_json::json!({ "pr_ids": [pr] })).unwrap();
    let preview = bulk::preview(state, &request).unwrap();
    assert_eq!(
        preview.cards.len(),
        1,
        "{}",
        serde_json::to_string(&preview.skipped).unwrap()
    );
    assert_eq!(preview.cards[0].target.channel_id, "C0ACME0001");
    assert_eq!(preview.cards[0].messages[0].action, "bump");
    assert!(preview.cards[0].notes.is_empty());
}

/// GitHub as the demo provider answers it, counting ownership probes and
/// how many run at once.
#[derive(Default)]
struct CountingGithub {
    probes: AtomicUsize,
    clients: AtomicUsize,
    delay: Duration,
    calls: Concurrency,
    /// PR numbers `set_draft` was asked to touch, in order.
    marked: Mutex<Vec<u64>>,
    /// PR numbers GitHub refuses to mark ready.
    refuse_ready: Mutex<Vec<u64>>,
}

struct CountingClient(Arc<CountingGithub>);

impl VcsProvider for CountingClient {
    fn kind(&self) -> VcsKind {
        VcsKind::GitHub
    }
    fn viewer(&self) -> Result<VcsUser, ProviderError> {
        crate::demo::DemoProvider.viewer()
    }
    fn search_pull_requests(&self, q: &PrQuery) -> Result<Vec<SyncedPullRequest>, ProviderError> {
        crate::demo::DemoProvider.search_pull_requests(q)
    }
    fn refresh_pull_requests(
        &self,
        ids: &[ProviderRef],
    ) -> Result<Vec<SyncedPullRequest>, ProviderError> {
        crate::demo::DemoProvider.refresh_pull_requests(ids)
    }
    fn pull_request_status(
        &self,
        ids: &[ProviderRef],
    ) -> Result<Vec<pr_nexus_core::providers::PrStatus>, ProviderError> {
        crate::demo::DemoProvider.pull_request_status(ids)
    }
    fn ownership_probe(&self, pr: &PullRequest) -> Result<OwnershipProbe, ProviderError> {
        self.0.probes.fetch_add(1, Ordering::SeqCst);
        self.0.calls.run(self.0.delay, || {
            crate::demo::DemoProvider.ownership_probe(pr)
        })
    }
    fn ownership_inputs(
        &self,
        pr: &PullRequest,
        probe: &OwnershipProbe,
    ) -> Result<OwnershipInputs, ProviderError> {
        crate::demo::DemoProvider.ownership_inputs(pr, probe)
    }
    fn team_members(&self, team: &TeamRef) -> Result<TeamMembers, ProviderError> {
        crate::demo::DemoProvider.team_members(team)
    }
    fn rate_limit(&self) -> Result<RateBudget, ProviderError> {
        crate::demo::DemoProvider.rate_limit()
    }
    fn request_team_review(
        &self,
        pr: &PullRequest,
        teams: &[TeamRef],
    ) -> Result<(), ProviderError> {
        crate::demo::DemoProvider.request_team_review(pr, teams)
    }
    fn set_draft(&self, pr: &PullRequest, draft: bool) -> Result<(), ProviderError> {
        assert!(!draft, "the Slack flow only marks ready");
        self.0.marked.lock().unwrap().push(pr.number);
        if self.0.refuse_ready.lock().unwrap().contains(&pr.number) {
            return Err(ProviderError::Forbidden(
                "Resource not accessible by integration".into(),
            ));
        }
        Ok(())
    }
}

impl bulk::VcsSource for Arc<CountingGithub> {
    fn vcs(&self, _: &AppState) -> Result<Box<dyn VcsProvider>, AppError> {
        self.clients.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(CountingClient(Arc::clone(self))))
    }
}

fn probes(github: &CountingGithub) -> usize {
    github.probes.load(Ordering::SeqCst)
}

fn lookups(slack: &FakeSlack) -> usize {
    slack.lookups.lock().unwrap().len()
}

/// Forget what earlier calls (e.g. the detail panel) left in the session
/// caches.
fn cold_caches(state: &AppState) {
    state.owners.lock().unwrap().clear();
    state.channel_names.lock().unwrap().clear();
}

/// A second preview (a toggle, a re-open) asks neither GitHub nor Slack;
/// Send still resolves owners again but reuses the channel name.
#[test]
fn second_preview_makes_no_network_calls() {
    let fx = fixture("preview-cache");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let github = Arc::new(CountingGithub::default());
    let (pr, team) = pr_with_team(state);
    map_team(state, &team, "C0ACME0002", "stale-name");
    cold_caches(state);

    let request: BulkRequest =
        serde_json::from_value(serde_json::json!({ "pr_ids": [pr] })).unwrap();
    let first = bulk::preview_with(state, &slack, &github, &request).unwrap();
    assert_eq!(first.cards[0].target.channel_name, "new-channel");
    assert_eq!((probes(&github), lookups(&slack)), (1, 1));

    let again = bulk::preview_with(state, &slack, &github, &request).unwrap();
    assert_eq!(again.cards[0].target, first.cards[0].target);
    assert_eq!(
        (probes(&github), lookups(&slack)),
        (1, 1),
        "all from the cache"
    );

    let result = bulk::send_with_vcs(
        state,
        &slack,
        &github,
        &request,
        std::slice::from_ref(&again.cards[0].fingerprint),
    )
    .unwrap();
    assert!(result.results.iter().all(|r| r.outcome == "sent"));
    assert_eq!(probes(&github), 2, "send re-validates owners");
    // The one extra read is the send's own access probe (route.rs), not a
    // name lookup: the name stays cached.
    assert_eq!(lookups(&slack), 2);
    assert_eq!(slack.posts.lock().unwrap()[0].0, "C0ACME0002");
}

/// Sending one card (the MCP `request_reviews` path) re-resolves only that
/// card's pull requests, and the narrowed request still plans the card the
/// preview fingerprinted.
#[test]
fn card_send_resolves_only_its_own_prs() {
    let fx = fixture("card-owners");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let github = Arc::new(CountingGithub::default());
    let mut pr_ids = Vec::new();
    let mut teams: Vec<String> = Vec::new();
    for item in prs::list_prs(
        state,
        &PrFilter {
            state: Some(PrStateFilter::Open),
            ..PrFilter::default()
        },
    )
    .unwrap()
    .items
    {
        let Ok(detail) = prs::pr_detail(state, item.row.id) else {
            continue;
        };
        let team = detail
            .mandatory_teams
            .first()
            .or(detail.candidate_teams.first());
        if let Some(team) = team
            && !teams.contains(team)
        {
            teams.push(team.clone());
            map_team(
                state,
                team,
                &format!("C0ACME1{:03}", teams.len()),
                "reviews",
            );
        }
        pr_ids.push(item.row.id);
    }
    cold_caches(state);
    let request: BulkRequest =
        serde_json::from_value(serde_json::json!({ "pr_ids": pr_ids })).unwrap();
    let preview = bulk::preview_with(state, &slack, &github, &request).unwrap();
    let resolved = probes(&github);
    assert!(preview.cards.len() > 1, "needs several channels");
    for card in &preview.cards {
        let narrowed = bulk::card_request(&request, card);
        assert!(narrowed.pr_ids.len() < resolved, "{narrowed:?}");
        let before = probes(&github);
        let result = bulk::send_with_vcs(
            state,
            &slack,
            &github,
            &narrowed,
            std::slice::from_ref(&card.fingerprint),
        )
        .unwrap();
        assert!(
            result.results.iter().any(|r| r.outcome == "sent"),
            "the narrowed plan kept the fingerprint"
        );
        assert_eq!(probes(&github) - before, narrowed.pr_ids.len());
    }
}

/// With `cached_names` the preview never waits on Slack: unknown names
/// keep the stored one and `names_pending` asks for a live pass, which
/// renames the card to what Slack says for the id.
#[test]
fn cached_names_preview_skips_slack_and_flags_pending() {
    let fx = fixture("preview-pending");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let (pr, team) = pr_with_team(state);
    map_team(state, &team, "C0ACME0002", "stale-name");
    cold_caches(state);

    let quick: BulkRequest =
        serde_json::from_value(serde_json::json!({ "pr_ids": [pr], "cached_names": true }))
            .unwrap();
    let draft = bulk::preview_with(state, &slack, &bulk::LiveVcs, &quick).unwrap();
    assert_eq!(lookups(&slack), 0);
    assert!(draft.names_pending);
    assert_eq!(draft.cards[0].target.channel_id, "C0ACME0002");
    assert_eq!(draft.cards[0].target.channel_name, "stale-name");

    let live: BulkRequest = serde_json::from_value(serde_json::json!({ "pr_ids": [pr] })).unwrap();
    let named = bulk::preview_with(state, &slack, &bulk::LiveVcs, &live).unwrap();
    assert!(!named.names_pending);
    assert_eq!(named.cards[0].target.channel_name, "new-channel");
    assert_eq!(
        named.cards[0].fingerprint, draft.cards[0].fingerprint,
        "same id, same plan"
    );

    let reopened = bulk::preview_with(state, &slack, &bulk::LiveVcs, &quick).unwrap();
    assert!(!reopened.names_pending);
    assert_eq!(reopened.cards[0].target.channel_name, "new-channel");
    assert_eq!(lookups(&slack), 1);
}

/// Owners of several PRs resolve through one client, a bounded number at
/// a time; channel names are read once per channel, in parallel.
#[test]
fn many_prs_resolve_in_bounded_parallel() {
    let fx = fixture("preview-parallel");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack {
        delay: Duration::from_millis(40),
        ..FakeSlack::default()
    });
    let github = Arc::new(CountingGithub {
        delay: Duration::from_millis(40),
        ..CountingGithub::default()
    });
    let ids: Vec<i64> = prs::list_prs(state, &PrFilter::default())
        .unwrap()
        .items
        .iter()
        .map(|item| item.row.id)
        .collect();
    assert!(ids.len() >= 2, "the seed has several PRs");
    let (_, team) = pr_with_team(state);
    map_team(state, &team, "C0ACME0002", "stale-name");
    cold_caches(state);

    let request: BulkRequest =
        serde_json::from_value(serde_json::json!({ "pr_ids": ids })).unwrap();
    bulk::preview_with(state, &slack, &github, &request).unwrap();
    assert_eq!(
        github.clients.load(Ordering::SeqCst),
        1,
        "one shared client"
    );
    let (probed, peak) = (probes(&github), github.calls.peak());
    assert!(probed >= 2, "{probed}");
    assert!(
        (2.min(probed)..=bulk::OWNER_LOOKUPS).contains(&peak),
        "owner lookups overlap but stay bounded: {peak} of {probed}"
    );

    // Five targets over two channels in two workspaces: two reads, at once.
    let target = |workspace: &str, id: &str| ReviewTarget {
        workspace: workspace.into(),
        team_id: None,
        workspace_name: String::new(),
        channel_id: id.into(),
        channel_name: "stored".into(),
    };
    slack.lookups.lock().unwrap().clear();
    let targets = vec![
        target("acme", "C0ACME0002"),
        target("acme-labs", "C0ACME0003"),
        target("acme", "C0ACME0002"),
        target("acme-labs", "C0ACME0003"),
        target("acme", "C0ACME0002"),
    ];
    let named = crate::slack::resolve_targets(state, &slack, targets, crate::slack::Names::Live);
    let mut read = slack.lookups.lock().unwrap().clone();
    read.sort();
    assert_eq!(read, ["C0ACME0002", "C0ACME0003"]);
    assert_eq!(
        slack.calls.peak(),
        2,
        "the two channels are read in parallel"
    );
    assert_eq!(
        named
            .iter()
            .map(|t| t.channel_name.as_str())
            .collect::<Vec<_>>(),
        [
            "new-channel",
            "docs-reviews",
            "new-channel",
            "docs-reviews",
            "new-channel"
        ]
    );
}

/// A mapping that names a channel but has no ID yet is listed as
/// `unresolved`: never an empty-ID target to preselect or preview (§7.11).
#[test]
fn a_name_only_mapping_is_an_unresolved_suggestion() {
    let fx = fixture("name-only");
    let state = &fx.state;
    connect_fake_workspace(state);
    let (pr, team) = pr_with_team(state);
    map_team(state, &team, "", "acme-data");
    let stored = crate::slack::load_pr(&state.store, pr).unwrap();
    let choices =
        crate::slack::targets_for(&state.store, &stored, std::slice::from_ref(&team)).unwrap();
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0].source, "unresolved");
    assert_eq!(choices[0].target.channel_name, "acme-data");
    assert!(choices[0].target.channel_id.is_empty());

    map_team(state, &team, "C0ACME0001", "acme-data");
    let choices =
        crate::slack::targets_for(&state.store, &stored, std::slice::from_ref(&team)).unwrap();
    assert_eq!(choices[0].source, "mapping");
    assert_eq!(choices[0].target.channel_id, "C0ACME0001");
}

fn replace_pr(state: &AppState, pr: PullRequest) {
    let accounts = state.store.list_accounts().unwrap();
    let github = accounts
        .into_iter()
        .find(|account| account.kind == AccountKind::GitHub)
        .unwrap();
    let repos = state.store.list_repositories(github.id).unwrap();
    let repo = repos
        .into_iter()
        .find(|repo| repo.owner == pr.repo.owner && repo.name == pr.repo.name)
        .unwrap();
    state.store.upsert_pull_request(repo.id, pr).unwrap();
}

fn preselected(choices: &[crate::slack::TargetChoice]) -> &crate::slack::TargetChoice {
    choices
        .iter()
        .find(|choice| choice.source != "unresolved" && !choice.target.channel_id.is_empty())
        .expect("a sendable channel")
}

/// Stored owners, a stored workspace list, and a cached channel name reach a
/// preview without a GitHub resolve or a Slack token check.
#[test]
fn review_dialog_paints_from_the_store_without_network() {
    let mut fx = fixture("paint-store");
    let state = &mut fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let (pr, team) = pr_with_team(state);
    map_team(state, &team, "C0ACME0002", "web-reviews");
    let github = state.github_resolves.load(Ordering::SeqCst);
    let validations = state.token_validations.load(Ordering::SeqCst);

    state.demo = false;
    let stored = prs::stored_review_teams(state, pr).unwrap();
    assert!(
        stored.source == "session" || stored.source == "cache",
        "{}",
        stored.source
    );
    assert!(
        stored
            .teams
            .iter()
            .any(|name| name.trim_start_matches('@') == team.trim_start_matches('@'))
    );
    let row = crate::slack::load_pr(&state.store, pr).unwrap();
    let choices = crate::slack::targets_for(&state.store, &row, &stored.teams).unwrap();
    let choice = preselected(&choices);
    assert_eq!(choice.target.channel_id, "C0ACME0002");
    let preview = review::preview_named(
        state,
        &slack,
        pr,
        choice.target.clone(),
        crate::slack::Names::Cached,
    )
    .unwrap();
    assert!(!preview.text.is_empty());
    assert!(slack.lookups.lock().unwrap().is_empty());
    assert_eq!(state.github_resolves.load(Ordering::SeqCst), github);
    assert_eq!(state.token_validations.load(Ordering::SeqCst), validations);
    assert_eq!(state.token_probes.load(Ordering::SeqCst), 0);

    state.demo = true;
    let (quiet, checked) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let quiet = crate::slack::load_workspaces(state, false).await.unwrap();
            let checked = crate::slack::load_workspaces(state, true).await.unwrap();
            (quiet, checked)
        });
    assert!(!quiet.is_empty());
    assert!(!checked.is_empty());
    assert_eq!(
        state.token_validations.load(Ordering::SeqCst),
        validations + 1
    );
    assert_eq!(state.token_probes.load(Ordering::SeqCst), 0);
    assert!(slack.lookups.lock().unwrap().is_empty());
    assert_eq!(state.github_resolves.load(Ordering::SeqCst), github);
}

/// No owner cache: the requested reviewer team already on the pull request
/// is the suggestion. A later resolve can name different teams.
#[test]
fn review_dialog_falls_back_to_requested_teams() {
    let mut fx = fixture("paint-requested");
    let state = &mut fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let (pr, team) = pr_with_team(state);
    let github = state.github_resolves.load(Ordering::SeqCst);
    let requested = if team.contains("docs") {
        "acme/platform"
    } else {
        "acme/docs"
    };
    let (org, slug) = requested.split_once('/').unwrap();
    let mut stored_pr = crate::slack::load_pr(&state.store, pr).unwrap();
    stored_pr.head_sha = format!("{}-moved", stored_pr.head_sha);
    stored_pr.requested_reviewers = vec![pr_nexus_core::domain::RequestedReviewer::bare(
        pr_nexus_core::domain::Reviewer::Team(TeamRef {
            org: org.into(),
            slug: slug.into(),
        }),
    )];
    replace_pr(state, stored_pr);
    map_team(state, requested, "C0ACME0003", "docs-reviews");

    state.demo = false;
    let stored = prs::stored_review_teams(state, pr).unwrap();
    assert_eq!(stored.source, "requested");
    assert_eq!(stored.teams, vec![requested.to_string()]);
    assert_eq!(state.github_resolves.load(Ordering::SeqCst), github);
    let row = crate::slack::load_pr(&state.store, pr).unwrap();
    let choices = crate::slack::targets_for(&state.store, &row, &stored.teams).unwrap();
    let choice = preselected(&choices);
    assert_eq!(choice.target.channel_id, "C0ACME0003");
    let preview = review::preview_named(
        state,
        &slack,
        pr,
        choice.target.clone(),
        crate::slack::Names::Cached,
    )
    .unwrap();
    assert!(!preview.text.is_empty());
    assert_eq!(state.github_resolves.load(Ordering::SeqCst), github);
    assert!(slack.lookups.lock().unwrap().is_empty());

    state.demo = true;
    let live = prs::pr_detail_resolve(state, pr).unwrap();
    let live_teams = if live.mandatory_teams.is_empty() {
        live.candidate_teams
    } else {
        live.mandatory_teams
    };
    assert_ne!(live_teams, stored.teams);
    assert_eq!(state.github_resolves.load(Ordering::SeqCst), github + 1);
}

/// The review channel picked by typing its ID: no workspace, no team.
fn typed_channel_id() -> ReviewTarget {
    ReviewTarget {
        workspace: String::new(),
        team_id: None,
        workspace_name: String::new(),
        channel_id: "C0ACME0001".into(),
        channel_name: String::new(),
    }
}

#[test]
fn a_typed_channel_id_bumps_the_open_thread_in_that_channel() {
    let fx = fixture("typed-id-single");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let pr = pr_id(state, 1);
    review::send(state, &slack, pr, channel(), &[], None, None).unwrap();

    let preview = review::preview_with(state, &slack, pr, typed_channel_id()).unwrap();
    assert_eq!(preview.action, "bump");
    review::send(state, &slack, pr, typed_channel_id(), &[], None, None).unwrap();
    let posts = slack.posts.lock().unwrap().clone();
    assert_eq!(posts.len(), 2);
    assert!(posts[1].1.is_some(), "the second post is a thread reply");
}

#[test]
fn all_to_one_typed_channel_id_bumps_the_open_thread() {
    let fx = fixture("typed-id-bulk");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let pr = pr_id(state, 1);
    review::send(state, &slack, pr, channel(), &[], None, None).unwrap();
    let request: BulkRequest = serde_json::from_value(serde_json::json!({
        "pr_ids": [pr],
        "target": {"workspace": "", "channel_id": "C0ACME0001", "channel_name": ""},
    }))
    .unwrap();

    let preview = bulk::preview_with(state, &slack, &bulk::LiveVcs, &request).unwrap();
    let actions: Vec<&str> = preview
        .cards
        .iter()
        .flat_map(|card| card.messages.iter().map(|m| m.action.as_str()))
        .collect();
    assert_eq!(actions, ["bump"]);
    let fingerprints: Vec<String> = preview
        .cards
        .iter()
        .map(|card| card.fingerprint.clone())
        .collect();
    let result = bulk::send(state, &slack, &request, &fingerprints).unwrap();
    assert!(result.results.iter().all(|r| r.outcome == "sent"));
    let posts = slack.posts.lock().unwrap().clone();
    assert!(posts[1].1.is_some(), "the second post is a thread reply");
}

#[test]
fn single_send_refuses_a_pr_merged_since_the_preview() {
    let fx = fixture("send-merged");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let pr = pr_id(state, 1);
    review::preview_with(state, &slack, pr, channel()).unwrap();
    // Background sync sees the merge while the dialog is open.
    let mut row = state.store.get_pull_request(PrId(pr)).unwrap().unwrap();
    row.state = PrState::Merged;
    replace_pr(state, row);

    let err = review::send(state, &slack, pr, channel(), &[], None, None).unwrap_err();
    assert_eq!(err.kind, "conflict");
    assert!(slack.posts.lock().unwrap().is_empty());
}

#[test]
fn single_send_refuses_an_action_other_than_the_preview() {
    let fx = fixture("send-preview-drift");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let pr = pr_id(state, 1);
    let shown = review::preview_with(state, &slack, pr, channel()).unwrap();
    assert_eq!(shown.action, "request");
    // Another window sends the same request after this preview.
    review::send(state, &slack, pr, channel(), &[], None, Some("request")).unwrap();

    let err = review::send(state, &slack, pr, channel(), &[], None, Some("request")).unwrap_err();
    assert_eq!(err.kind, "conflict");
    let posts = slack.posts.lock().unwrap();
    assert_eq!(posts.len(), 1, "the stale preview posts nothing");
    assert_eq!(posts[0].2, shown.text);
}

fn draft_all(state: &AppState, numbers: &[u64]) -> Vec<i64> {
    numbers
        .iter()
        .map(|&number| {
            let id = pr_id(state, number);
            state
                .store
                .set_pull_request_draft(pr_nexus_core::domain::PrId(id), true)
                .unwrap();
            id
        })
        .collect()
}

fn is_draft(state: &AppState, id: i64) -> bool {
    crate::slack::load_pr(&state.store, id).unwrap().is_draft
}

fn one_channel_request(ids: &[i64], mark_ready: bool) -> BulkRequest {
    serde_json::from_value(serde_json::json!({
        "pr_ids": ids,
        "target": channel_json(),
        "mark_ready": mark_ready,
    }))
    .unwrap()
}

/// A draft goes out in one step: marked ready on GitHub, then posted. The
/// row follows, and the result says which PRs were marked.
#[test]
fn bulk_send_marks_drafts_ready_then_posts() {
    let fx = fixture("ready-then-send");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let github = Arc::new(CountingGithub::default());
    let ids = draft_all(state, &[1]);
    let request = one_channel_request(&ids, true);

    let preview = bulk::preview_with(state, &slack, &github, &request).unwrap();
    assert_eq!(
        preview.pr_warnings.len(),
        1,
        "the preview still tags the draft"
    );
    assert!(
        github.marked.lock().unwrap().is_empty(),
        "a preview writes nothing"
    );
    let fingerprints: Vec<String> = preview
        .cards
        .iter()
        .map(|c| c.fingerprint.clone())
        .collect();
    let result = bulk::send_with_vcs(state, &slack, &github, &request, &fingerprints).unwrap();

    assert_eq!(*github.marked.lock().unwrap(), [1]);
    assert_eq!(result.marked_ready, ids);
    assert!(
        result.results.iter().all(|r| r.outcome == "sent"),
        "{:?}",
        result.results.iter().map(|r| &r.detail).collect::<Vec<_>>()
    );
    assert_eq!(slack.posts.lock().unwrap().len(), 1);
    assert!(!is_draft(state, ids[0]));
}

/// Without the flag (agents, older callers) a draft is posted as before and
/// GitHub is not written to.
#[test]
fn bulk_send_without_the_flag_leaves_drafts_alone() {
    let fx = fixture("no-ready-flag");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let github = Arc::new(CountingGithub::default());
    let ids = draft_all(state, &[1]);
    let request = one_channel_request(&ids, false);
    let preview = bulk::preview_with(state, &slack, &github, &request).unwrap();
    let fingerprints: Vec<String> = preview
        .cards
        .iter()
        .map(|c| c.fingerprint.clone())
        .collect();
    let result = bulk::send_with_vcs(state, &slack, &github, &request, &fingerprints).unwrap();

    assert!(github.marked.lock().unwrap().is_empty());
    assert!(result.marked_ready.is_empty());
    assert_eq!(slack.posts.lock().unwrap().len(), 1);
    assert!(is_draft(state, ids[0]));
}

/// A PR that is not a draft is never written to, and a draft whose card the
/// user did not confirm is not marked either.
#[test]
fn bulk_send_only_marks_drafts_it_posts() {
    let fx = fixture("ready-only-posted");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let github = Arc::new(CountingGithub::default());
    let ids = draft_all(state, &[1]);
    let request = one_channel_request(&ids, true);

    let stale =
        bulk::send_with_vcs(state, &slack, &github, &request, &["stale".to_owned()]).unwrap();
    assert!(
        github.marked.lock().unwrap().is_empty(),
        "an unconfirmed card is not marked"
    );
    assert!(stale.marked_ready.is_empty());
    assert!(slack.posts.lock().unwrap().is_empty());
    assert!(is_draft(state, ids[0]));

    state
        .store
        .set_pull_request_draft(pr_nexus_core::domain::PrId(ids[0]), false)
        .unwrap();
    let preview = bulk::preview_with(state, &slack, &github, &request).unwrap();
    let fingerprints: Vec<String> = preview
        .cards
        .iter()
        .map(|c| c.fingerprint.clone())
        .collect();
    bulk::send_with_vcs(state, &slack, &github, &request, &fingerprints).unwrap();
    assert!(
        github.marked.lock().unwrap().is_empty(),
        "a ready PR needs no write"
    );
    assert_eq!(slack.posts.lock().unwrap().len(), 1);
}

/// GitHub refuses one draft: that PR is reported failed with the reason and
/// leaves its message; the other draft is marked and still posted.
#[test]
fn a_refused_mark_ready_fails_that_pr_and_the_rest_go_on() {
    let fx = fixture("ready-refused");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let github = Arc::new(CountingGithub::default());
    // PR 2's CI is pending in the seed; let it pass so both can be posted.
    let mut second = crate::slack::load_pr(&state.store, pr_id(state, 2)).unwrap();
    second.checks = pr_nexus_core::domain::ChecksState::Success;
    state.store.update_pull_request_gate(&second).unwrap();
    let ids = draft_all(state, &[1, 2]);
    let request = one_channel_request(&ids, true);
    let preview = bulk::preview_with(state, &slack, &github, &request).unwrap();
    let posted: Vec<u64> = preview
        .cards
        .iter()
        .flat_map(|card| {
            card.messages
                .iter()
                .flat_map(|m| m.prs.iter().map(|pr| pr.number))
        })
        .collect();
    assert_eq!(
        posted.len(),
        2,
        "both drafts are in the message: {:?}",
        preview
            .skipped
            .iter()
            .map(|s| &s.detail)
            .collect::<Vec<_>>()
    );
    let refused = posted[0];
    let kept = posted[1];
    let title_of = |number: u64| {
        preview
            .cards
            .iter()
            .flat_map(|card| card.messages.iter().flat_map(|m| m.prs.iter()))
            .find(|pr| pr.number == number)
            .unwrap()
            .title
            .clone()
    };
    github.refuse_ready.lock().unwrap().push(refused);
    let fingerprints: Vec<String> = preview
        .cards
        .iter()
        .map(|c| c.fingerprint.clone())
        .collect();
    let result = bulk::send_with_vcs(state, &slack, &github, &request, &fingerprints).unwrap();

    let failed: Vec<_> = result
        .results
        .iter()
        .filter(|r| r.outcome == "failed")
        .collect();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].pr.number, refused);
    assert!(
        failed[0]
            .detail
            .starts_with("Couldn't mark ready for review: "),
        "{}",
        failed[0].detail
    );
    assert!(
        failed[0].detail.contains("Resource not accessible"),
        "{}",
        failed[0].detail
    );
    assert!(
        failed[0].detail.ends_with("Nothing was sent."),
        "{}",
        failed[0].detail
    );
    assert_eq!(failed[0].target.as_ref().unwrap().channel_id, "C0ACME0001");
    let sent: Vec<_> = result
        .results
        .iter()
        .filter(|r| r.outcome == "sent")
        .collect();
    assert_eq!(
        sent.len(),
        1,
        "{:?}",
        result
            .results
            .iter()
            .map(|r| (&r.outcome, &r.detail))
            .collect::<Vec<_>>()
    );
    assert_eq!(sent[0].pr.number, kept);
    assert_eq!(result.marked_ready, [pr_id(state, kept)]);

    let posts = slack.posts.lock().unwrap().clone();
    assert_eq!(posts.len(), 1, "one message, without the refused PR");
    assert!(posts[0].2.contains(&title_of(kept)));
    assert!(!posts[0].2.contains(&title_of(refused)));
    assert!(is_draft(state, pr_id(state, refused)));
    assert!(!is_draft(state, pr_id(state, kept)));
}

/// When no draft can be marked, nothing is posted at all.
#[test]
fn nothing_is_posted_when_every_mark_ready_is_refused() {
    let fx = fixture("ready-all-refused");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let github = Arc::new(CountingGithub::default());
    let ids = draft_all(state, &[1]);
    github.refuse_ready.lock().unwrap().push(1);
    let request = one_channel_request(&ids, true);
    let preview = bulk::preview_with(state, &slack, &github, &request).unwrap();
    let fingerprints: Vec<String> = preview
        .cards
        .iter()
        .map(|c| c.fingerprint.clone())
        .collect();
    let result = bulk::send_with_vcs(state, &slack, &github, &request, &fingerprints).unwrap();

    assert!(slack.posts.lock().unwrap().is_empty());
    assert!(result.marked_ready.is_empty());
    assert!(result.results.iter().all(|r| r.outcome == "failed"));
    assert_eq!(result.results.len(), 1);
}

/// The single-PR dialog's send: mark ready first, and a refusal posts nothing.
#[test]
fn single_send_marks_a_draft_ready_first_and_stops_when_refused() {
    let fx = fixture("ready-single");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let github = Arc::new(CountingGithub::default());
    let id = draft_all(state, &[1])[0];
    let options = review::SendOptions {
        mark_ready: true,
        ..review::SendOptions::default()
    };

    github.refuse_ready.lock().unwrap().push(1);
    let err = review::send_with(state, &slack, &github, id, channel(), &[], options).unwrap_err();
    assert!(
        err.message
            .starts_with("Couldn't mark #1 ready for review: "),
        "{}",
        err.message
    );
    assert!(
        err.message.ends_with("Nothing was sent."),
        "{}",
        err.message
    );
    assert!(slack.posts.lock().unwrap().is_empty());
    assert!(is_draft(state, id));

    github.refuse_ready.lock().unwrap().clear();
    review::send_with(state, &slack, &github, id, channel(), &[], options).unwrap();
    assert_eq!(slack.posts.lock().unwrap().len(), 1);
    assert!(!is_draft(state, id));
    assert_eq!(*github.marked.lock().unwrap(), [1, 1]);

    // Already ready: no second write.
    review::send_with(state, &slack, &github, id, channel(), &[], options).unwrap();
    assert_eq!(github.marked.lock().unwrap().len(), 2);
}

/// Without the option the single send leaves a draft as it is.
#[test]
fn single_send_without_the_option_does_not_touch_github() {
    let fx = fixture("ready-single-off");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let github = Arc::new(CountingGithub::default());
    let id = draft_all(state, &[1])[0];
    review::send_with(
        state,
        &slack,
        &github,
        id,
        channel(),
        &[],
        review::SendOptions::default(),
    )
    .unwrap();
    assert!(github.marked.lock().unwrap().is_empty());
    assert!(is_draft(state, id));
}

/// Running checks stop the first send with `checks_pending` and post nothing.
/// The second send, with `allow_pending`, goes out. Nothing else is let through.
#[test]
fn a_pending_check_stops_the_first_single_send_and_the_second_goes_out() {
    let fx = fixture("pending-single");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let github = Arc::new(CountingGithub::default());
    let id = pr_id(state, 2);

    let err = review::send_with(
        state,
        &slack,
        &github,
        id,
        channel(),
        &[],
        review::SendOptions::default(),
    )
    .unwrap_err();
    assert_eq!(err.kind, "checks_pending");
    assert!(
        err.message.starts_with("Check ")
            && err.message.ends_with(" still running. Nothing was sent."),
        "{}",
        err.message
    );
    assert!(slack.posts.lock().unwrap().is_empty());

    let confirmed = review::SendOptions {
        allow_pending: true,
        ..review::SendOptions::default()
    };
    review::send_with(state, &slack, &github, id, channel(), &[], confirmed).unwrap();
    assert_eq!(slack.posts.lock().unwrap().len(), 1);
}

/// "Mark ready & send" on a draft with running checks: the first click marks
/// nothing and posts nothing; the second marks it ready and posts.
#[test]
fn a_pending_check_stops_mark_ready_and_send_before_anything_is_written() {
    let fx = fixture("pending-mark-ready");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let github = Arc::new(CountingGithub::default());
    let id = draft_all(state, &[2])[0];
    let first = review::SendOptions {
        mark_ready: true,
        ..review::SendOptions::default()
    };

    let err = review::send_with(state, &slack, &github, id, channel(), &[], first).unwrap_err();
    assert_eq!(err.kind, "checks_pending", "{}", err.message);
    assert!(github.marked.lock().unwrap().is_empty());
    assert!(is_draft(state, id));
    assert!(slack.posts.lock().unwrap().is_empty());

    let second = review::SendOptions {
        allow_pending: true,
        ..first
    };
    review::send_with(state, &slack, &github, id, channel(), &[], second).unwrap();
    assert_eq!(*github.marked.lock().unwrap(), [2]);
    assert!(!is_draft(state, id));
    assert_eq!(slack.posts.lock().unwrap().len(), 1);
}

/// Bulk: a PR held only by running checks is skipped with its check names so
/// the dialog can offer "Send anyway". Naming it in `allow_pending` plans and
/// sends it, with a note on the card. Agents never set it.
#[test]
fn bulk_offers_send_anyway_for_pending_checks_and_sends_when_chosen() {
    let fx = fixture("pending-bulk");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let github = Arc::new(CountingGithub::default());
    let id = pr_id(state, 2);
    let request = one_channel_request(&[id], false);

    let preview = bulk::preview_with(state, &slack, &github, &request).unwrap();
    assert!(preview.cards.is_empty(), "{:?}", preview.cards);
    assert_eq!(preview.skipped.len(), 1);
    assert!(!preview.skipped[0].pending_checks.is_empty());
    assert!(preview.skipped[0].detail.starts_with("Blocked: check "));
    assert!(preview.pr_warnings.iter().all(|w| w.kind != "pending"));
    let fingerprints: Vec<String> = Vec::new();
    let result = bulk::send_with_vcs(state, &slack, &github, &request, &fingerprints).unwrap();
    assert!(slack.posts.lock().unwrap().is_empty());
    assert!(result.results.iter().all(|r| r.outcome != "sent"));

    let mut anyway = request.clone();
    anyway.allow_pending = vec![id];
    let preview = bulk::preview_with(state, &slack, &github, &anyway).unwrap();
    assert!(preview.skipped.is_empty(), "{:?}", preview.skipped);
    assert!(
        preview
            .pr_warnings
            .iter()
            .any(|w| w.pr_id == id && w.kind == "pending"),
        "{:?}",
        preview.pr_warnings
    );
    let fingerprints: Vec<String> = preview
        .cards
        .iter()
        .map(|card| card.fingerprint.clone())
        .collect();
    let result = bulk::send_with_vcs(state, &slack, &github, &anyway, &fingerprints).unwrap();
    assert!(
        result.results.iter().all(|r| r.outcome == "sent"),
        "{:?}",
        result.results.iter().map(|r| &r.detail).collect::<Vec<_>>()
    );
    assert_eq!(slack.posts.lock().unwrap().len(), 1);
}

/// Bulk dialog: `include_pending` puts a PR held only by running checks in
/// its channel's message by default, with the pending note. Listing it in
/// `exclude_pending` leaves it out again. Without the flag (agents) it stays
/// skipped.
#[test]
fn bulk_includes_pending_checks_by_default_when_asked_and_can_leave_one_out() {
    let fx = fixture("pending-bulk-included");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let github = Arc::new(CountingGithub::default());
    let id = pr_id(state, 2);
    let mut request = one_channel_request(&[id], false);
    request.include_pending = true;

    let preview = bulk::preview_with(state, &slack, &github, &request).unwrap();
    assert!(preview.skipped.is_empty(), "{:?}", preview.skipped);
    assert_eq!(preview.cards.len(), 1);
    assert!(
        preview
            .pr_warnings
            .iter()
            .any(|w| w.pr_id == id && w.kind == "pending"),
        "{:?}",
        preview.pr_warnings
    );

    let mut left_out = request.clone();
    left_out.exclude_pending = vec![id];
    let preview = bulk::preview_with(state, &slack, &github, &left_out).unwrap();
    assert!(preview.cards.is_empty(), "{:?}", preview.cards);
    assert_eq!(preview.skipped.len(), 1);
    assert!(!preview.skipped[0].pending_checks.is_empty());
    assert!(slack.posts.lock().unwrap().is_empty());
}

/// An open pull request the demo viewer (`ada`) authored.
fn own_open_pr(state: &AppState) -> i64 {
    prs::list_prs(state, &PrFilter::default())
        .unwrap()
        .items
        .into_iter()
        .find(|item| item.row.author_login == "ada" && item.row.state == "open")
        .map(|item| item.row.id)
        .expect("an open PR by ada in the demo seed")
}

fn dismiss_review(state: &AppState, pr: i64, login: &str) {
    use pr_nexus_core::review_clock::{ReviewClock, ReviewDismissal, SubmittedReview};
    let at = Utc::now() - chrono::Duration::hours(2);
    let clock = ReviewClock {
        reviews: vec![SubmittedReview {
            at: at - chrono::Duration::hours(1),
            login: login.into(),
            state: Some("dismissed".into()),
            name: Some("Grace Example".into()),
            avatar_url: None,
        }],
        dismissals: vec![ReviewDismissal {
            at,
            login: login.into(),
            previous_state: Some("approved".into()),
        }],
        ..ReviewClock::default()
    };
    state.store.set_review_clock(PrId(pr), &clock).unwrap();
    crate::state::note_list_changed(state);
}

fn member() -> ReviewTarget {
    ReviewTarget {
        workspace: "acme".into(),
        team_id: Some("T0ACME0001".into()),
        workspace_name: String::new(),
        channel_id: "U0GRACE001".into(),
        channel_name: "Grace Example".into(),
    }
}

fn row_of(state: &AppState, id: i64) -> crate::commands::ListRow {
    prs::pr_info(state, id).unwrap().item.row
}

#[test]
fn a_dismissed_review_shows_on_the_row_and_a_dm_asks_for_a_re_review() {
    let fx = fixture("rereview");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let pr = own_open_pr(state);
    assert!(row_of(state, pr).dismissed_reviews.is_empty());

    dismiss_review(state, pr, "grace-dev");
    let row = row_of(state, pr);
    assert_eq!(row.dismissed_reviews.len(), 1);
    assert_eq!(row.dismissed_reviews[0].login, "grace-dev");
    assert_eq!(
        row.dismissed_reviews[0].previous_state.as_deref(),
        Some("approved")
    );
    assert!(row.dismissed_reviews[0].asked_at.is_none());

    let text =
        "Hi Grace, your approval was dismissed after a new push. Could you take another look?";
    let sent = review::send_rereview(state, &slack, pr, "grace-dev", member(), text).unwrap();
    {
        let posts = slack.posts.lock().unwrap();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].0, "U0GRACE001", "the DM goes to the member shown");
        assert!(posts[0].1.is_none());
        assert_eq!(posts[0].2, text, "the edited text is sent as is");
    }
    assert_eq!(sent.slack.channel_id, "U0GRACE001");
    assert_eq!(sent.person.member_id, "U0GRACE001");
    assert_eq!(sent.person.team_id, "T0ACME0001");

    let row = row_of(state, pr);
    assert!(
        row.dismissed_reviews[0].asked_at.is_some(),
        "now re-review requested"
    );
    assert_eq!(
        row.slack.as_ref().map(|slack| slack.channel_id.as_str()),
        Some("U0GRACE001"),
        "Follow up sees the DM as the active request"
    );
    let saved = state.store.slack_people("GRACE-DEV").unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].member_id, "U0GRACE001");

    // A second ask replaces the first request instead of failing.
    review::send_rereview(state, &slack, pr, "grace-dev", member(), text).unwrap();
    assert_eq!(slack.posts.lock().unwrap().len(), 2);
}

#[test]
fn a_re_review_dm_refuses_channels_strangers_and_unknown_workspaces() {
    let fx = fixture("rereview-refusals");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let pr = own_open_pr(state);
    dismiss_review(state, pr, "grace-dev");

    let err = review::send_rereview(state, &slack, pr, "grace-dev", channel(), "Hi").unwrap_err();
    assert_eq!(err.kind, "validation");
    let err = review::send_rereview(state, &slack, pr, "sam", member(), "Hi").unwrap_err();
    assert_eq!(err.kind, "conflict");
    let err = review::send_rereview(state, &slack, pr, "grace-dev", member(), "  ").unwrap_err();
    assert_eq!(err.kind, "validation");
    let elsewhere = ReviewTarget {
        team_id: Some("T0OTHER001".into()),
        ..member()
    };
    let err = review::send_rereview(state, &slack, pr, "grace-dev", elsewhere, "Hi").unwrap_err();
    assert_eq!(err.kind, "workspace_disabled");
    let unknown_team = ReviewTarget {
        team_id: None,
        ..member()
    };
    let err =
        review::send_rereview(state, &slack, pr, "grace-dev", unknown_team, "Hi").unwrap_err();
    assert_eq!(err.kind, "validation");
    assert!(slack.posts.lock().unwrap().is_empty(), "nothing was sent");
}

/// Opening Bumps due asks for `cached_names`. With the session cache cold,
/// that first pass still asks GitHub nothing when the ownership stored for
/// the same head and base is enough: it draws the same cards as the live
/// plan and says the owners may still be confirmed live.
#[test]
fn cached_preview_reads_stored_owners_without_probing_github() {
    let fx = fixture("preview-stored-owners");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let github = Arc::new(CountingGithub::default());
    let (pr, team) = pr_with_team(state);
    map_team(state, &team, "C0ACME0002", "reviews");
    cold_caches(state);

    let quick: BulkRequest =
        serde_json::from_value(serde_json::json!({ "pr_ids": [pr], "cached_names": true }))
            .unwrap();
    let stored = bulk::preview_with(state, &slack, &github, &quick).unwrap();
    assert_eq!(probes(&github), 0, "stored owners, no GitHub probe");
    assert!(stored.owners_pending);
    assert_eq!(stored.cards.len(), 1);

    cold_caches(state);
    let live: BulkRequest = serde_json::from_value(serde_json::json!({ "pr_ids": [pr] })).unwrap();
    let resolved = bulk::preview_with(state, &slack, &github, &live).unwrap();
    assert_eq!(
        probes(&github),
        1,
        "a preview without cached_names resolves live"
    );
    assert!(!resolved.owners_pending);
    // Only the channel name may differ: the live pass reads it from Slack.
    let without_names = |cards: &[bulk::BulkCard]| {
        cards
            .iter()
            .map(|card| {
                let mut card = card.clone();
                card.target.channel_name = String::new();
                card
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        without_names(&stored.cards),
        without_names(&resolved.cards),
        "same plan as live owners"
    );
    assert_eq!(stored.skipped, resolved.skipped);
    assert_eq!(stored.pr_warnings, resolved.pr_warnings);

    // The live pass filled the session cache: the next quick pass is the
    // session's, and nothing is left to confirm.
    let again = bulk::preview_with(state, &slack, &github, &quick).unwrap();
    assert_eq!(probes(&github), 1);
    assert!(!again.owners_pending);
}

/// Without any stored ownership either, the quick pass still asks GitHub
/// nothing: it plans from the synced readiness and the requested teams, and
/// flags the owners for the live pass.
#[test]
fn cached_preview_without_stored_ownership_still_skips_github() {
    let fx = fixture("preview-no-ownership");
    let state = &fx.state;
    connect_fake_workspace(state);
    let slack = Arc::new(FakeSlack::default());
    let github = Arc::new(CountingGithub::default());
    let (pr, team) = pr_with_team(state);
    map_team(state, &team, "C0ACME0002", "reviews");
    cold_caches(state);
    // A stored row without a usable probe is no stored ownership.
    let id = pr_nexus_core::domain::PrId(pr);
    let mut entry = state
        .store
        .get_ownership_cache(id)
        .unwrap()
        .expect("the detail panel stored the ownership");
    entry.decision_json = "{}".into();
    state.store.upsert_ownership_cache(entry).unwrap();

    let quick: BulkRequest =
        serde_json::from_value(serde_json::json!({ "pr_ids": [pr], "cached_names": true }))
            .unwrap();
    let stored = bulk::preview_with(state, &slack, &github, &quick).unwrap();
    assert_eq!(probes(&github), 0, "no GitHub probe on the quick pass");
    assert!(stored.owners_pending);

    let live: BulkRequest = serde_json::from_value(serde_json::json!({ "pr_ids": [pr] })).unwrap();
    let resolved = bulk::preview_with(state, &slack, &github, &live).unwrap();
    assert_eq!(probes(&github), 1);
    assert!(!resolved.owners_pending);
    assert_eq!(resolved.cards.len(), 1);
}
