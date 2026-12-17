//! Open a pull request named by a URL in the search field.
//!
//! A stored row is returned as it is. A pull request GitHub can see but this
//! app has not synced is read for the detail panel and is not written into
//! the list, so a later sync does not adopt it. That read is kept in memory
//! for the session: for [`LINK_FRESH`] it is reused without asking GitHub,
//! and later, when GitHub fails (a rate limit, offline), it is shown instead
//! of an error.

use pr_nexus_core::domain::PrId;
use pr_nexus_core::error::ProviderError;
use pr_nexus_core::overview::{self, PrOverview};
use pr_nexus_core::pr_link::PrLink;
use pr_nexus_core::providers::VcsProvider;
use pr_nexus_core::settings;
use serde::Serialize;
use std::time::{Duration, Instant};

use crate::commands::{self, ListRow};
use crate::error::AppError;
use crate::state::AppState;

/// What the search field should show for one pull request link.
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PrLinkHit {
    Stored {
        row: ListRow,
    },
    Opened {
        row: ListRow,
        overview: Box<PrOverview>,
    },
    Missing {
        message: String,
    },
}

/// A link read from GitHub that is not in the lists, kept in memory for the
/// session so pasting it again does not ask GitHub again.
#[derive(Debug, Clone)]
pub struct CachedLink {
    pub row: ListRow,
    pub overview: PrOverview,
    pub fetched_at: Instant,
}

/// A link read within this window is served from memory with no GitHub call.
pub const LINK_FRESH: Duration = Duration::from_secs(5 * 60);
/// Entries older than this are dropped; at most this many are kept.
const LINK_KEEP: Duration = Duration::from_secs(24 * 60 * 60);
const LINK_CACHE_MAX: usize = 50;

fn cache_key(state: &AppState, link: &PrLink) -> (String, String) {
    let profile = state
        .profile_id
        .read()
        .map(|id| id.clone())
        .unwrap_or_default();
    (
        profile,
        format!(
            "{}/{}#{}",
            link.owner.to_lowercase(),
            link.name.to_lowercase(),
            link.number
        ),
    )
}

fn cached_link(state: &AppState, key: &(String, String)) -> Option<CachedLink> {
    state
        .pr_links
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get(key)
        .cloned()
}

fn remember_link(state: &AppState, key: (String, String), row: &ListRow, overview: &PrOverview) {
    let mut cache = state.pr_links.lock().unwrap_or_else(|err| err.into_inner());
    let now = Instant::now();
    cache.retain(|_, entry| now.duration_since(entry.fetched_at) < LINK_KEEP);
    cache.insert(
        key,
        CachedLink {
            row: row.clone(),
            overview: overview.clone(),
            fetched_at: now,
        },
    );
    while cache.len() > LINK_CACHE_MAX {
        let Some(oldest) = cache
            .iter()
            .min_by_key(|(_, entry)| entry.fetched_at)
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        cache.remove(&oldest);
    }
}

fn opened(row: ListRow, overview: PrOverview) -> PrLinkHit {
    PrLinkHit::Opened {
        row,
        overview: Box::new(overview),
    }
}

/// A stored overview of `row`, as the detail panel would show it.
fn stored_overview(state: &AppState, row: &ListRow) -> Result<Option<PrOverview>, AppError> {
    let Some(overview) = overview::cached(&state.store, PrId(row.id))? else {
        return Ok(None);
    };
    let extra = settings::bot_logins(&state.store)?;
    Ok(Some(overview::for_viewer(overview, &extra)))
}

pub fn lookup(
    state: &AppState,
    provider: &dyn VcsProvider,
    owner: &str,
    name: &str,
    number: u64,
) -> Result<PrLinkHit, AppError> {
    lookup_at(state, provider, owner, name, number, Instant::now())
}

pub fn lookup_at(
    state: &AppState,
    provider: &dyn VcsProvider,
    owner: &str,
    name: &str,
    number: u64,
    now: Instant,
) -> Result<PrLinkHit, AppError> {
    let link = PrLink {
        owner: owner.to_owned(),
        name: name.to_owned(),
        number,
    };
    if let Some(row) = stored_row(state, &link)? {
        // In the lists: the row as stored, no GitHub call. Hidden rows (closed
        // past the keep window, or out of the tracked orgs) are not listed, so
        // they open in the panel from their stored overview when there is one.
        if !row.hidden {
            return Ok(PrLinkHit::Stored { row });
        }
        if let Some(overview) = stored_overview(state, &row)? {
            return Ok(opened(row, overview));
        }
    }
    let key = cache_key(state, &link);
    let cached = cached_link(state, &key);
    if let Some(hit) = cached
        .as_ref()
        .filter(|hit| now.duration_since(hit.fetched_at) < LINK_FRESH)
    {
        return Ok(opened(hit.row.clone(), hit.overview.clone()));
    }
    let item = match provider.pull_request_by_number(owner, name, number) {
        Ok(Some(item)) => item,
        Ok(None)
        | Err(ProviderError::NotFound(_))
        | Err(ProviderError::Forbidden(_))
        | Err(ProviderError::Unsupported(_)) => return Ok(missing(owner, name, number)),
        Err(err) => return stale_or_error(cached, err),
    };
    let overview = match provider.pull_request_overview(&item.pull_request) {
        Ok(overview) => overview,
        Err(err) => return stale_or_error(cached, err),
    };
    let extra = settings::bot_logins(&state.store)?;
    let row = commands::row_for_untracked(&item.pull_request);
    let overview = overview::for_viewer(overview, &extra);
    remember_link(state, key, &row, &overview);
    Ok(opened(row, overview))
}

/// GitHub failed (rate limit, offline). A copy read earlier this session is
/// shown instead of an error; without one the error stands.
fn stale_or_error(cached: Option<CachedLink>, err: ProviderError) -> Result<PrLinkHit, AppError> {
    match cached {
        Some(hit) => {
            tracing::info!(error = %err, "pull request link: showing the copy read earlier");
            Ok(opened(hit.row, hit.overview))
        }
        None => Err(err.into()),
    }
}

fn stored_row(state: &AppState, link: &PrLink) -> Result<Option<ListRow>, AppError> {
    let items = commands::list_items(state)?;
    Ok(items
        .iter()
        .find(|item| link.matches(&item.row.owner, &item.row.repo, item.row.number))
        .map(|item| item.row.clone()))
}

fn missing(owner: &str, name: &str, number: u64) -> PrLinkHit {
    PrLinkHit::Missing {
        message: format!("No pull request {owner}/{name}#{number}, or no access."),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use chrono::TimeZone;
    use chrono::Utc;
    use pr_nexus_core::domain::{
        Account, AccountId, AccountKind, AuthMode, ChecksState, Involvement, MergeStateStatus,
        Mergeable, PrId, PrState, ProviderRef, PullRequest, RepoRef, Repository, TeamRef, VcsKind,
    };
    use pr_nexus_core::error::ProviderError;
    use pr_nexus_core::overview::{MergeSettings, PrOverview, ViewerAccess};
    use pr_nexus_core::providers::{
        OwnershipInputs, OwnershipProbe, PrQuery, PrStatus, RateBudget, SyncedPullRequest,
        TeamMembers, VcsProvider, VcsUser,
    };

    use super::*;

    struct Fake {
        by_number: AtomicUsize,
        overviews: AtomicUsize,
        found: Option<PullRequest>,
        limited: bool,
    }

    impl Fake {
        fn found(pr: PullRequest) -> Self {
            Self {
                by_number: AtomicUsize::new(0),
                overviews: AtomicUsize::new(0),
                found: Some(pr),
                limited: false,
            }
        }

        fn missing() -> Self {
            Self {
                by_number: AtomicUsize::new(0),
                overviews: AtomicUsize::new(0),
                found: None,
                limited: false,
            }
        }

        fn limited() -> Self {
            Self {
                limited: true,
                ..Self::missing()
            }
        }
    }

    impl VcsProvider for Fake {
        fn kind(&self) -> VcsKind {
            VcsKind::GitHub
        }

        fn viewer(&self) -> Result<VcsUser, ProviderError> {
            unreachable!("viewer")
        }

        fn search_pull_requests(
            &self,
            _query: &PrQuery,
        ) -> Result<Vec<SyncedPullRequest>, ProviderError> {
            unreachable!("search")
        }

        fn refresh_pull_requests(
            &self,
            _ids: &[ProviderRef],
        ) -> Result<Vec<SyncedPullRequest>, ProviderError> {
            unreachable!("refresh")
        }

        fn pull_request_status(
            &self,
            _ids: &[ProviderRef],
        ) -> Result<Vec<PrStatus>, ProviderError> {
            unreachable!("status")
        }

        fn ownership_probe(&self, _pr: &PullRequest) -> Result<OwnershipProbe, ProviderError> {
            unreachable!("probe")
        }

        fn ownership_inputs(
            &self,
            _pr: &PullRequest,
            _probe: &OwnershipProbe,
        ) -> Result<OwnershipInputs, ProviderError> {
            unreachable!("inputs")
        }

        fn team_members(&self, _team: &TeamRef) -> Result<TeamMembers, ProviderError> {
            unreachable!("team")
        }

        fn rate_limit(&self) -> Result<RateBudget, ProviderError> {
            unreachable!("rate")
        }

        fn request_team_review(
            &self,
            _pr: &PullRequest,
            _teams: &[TeamRef],
        ) -> Result<(), ProviderError> {
            unreachable!("request")
        }

        fn pull_request_by_number(
            &self,
            _owner: &str,
            _name: &str,
            _number: u64,
        ) -> Result<Option<SyncedPullRequest>, ProviderError> {
            self.by_number.fetch_add(1, Ordering::SeqCst);
            if self.limited {
                return Err(ProviderError::RateLimited {
                    reset_at: Utc::now(),
                    secondary: true,
                });
            }
            Ok(self.found.clone().map(|pull_request| SyncedPullRequest {
                pull_request,
                repo_node_id: None,
                default_branch: Some("main".into()),
                repo_archived: false,
                merge_queue: None,
                failing_checks: None,
                review_clock: None,
            }))
        }

        fn pull_request_overview(&self, _pr: &PullRequest) -> Result<PrOverview, ProviderError> {
            self.overviews.fetch_add(1, Ordering::SeqCst);
            Ok(overview())
        }
    }

    fn overview() -> PrOverview {
        PrOverview {
            state: "open".into(),
            is_draft: false,
            base_ref: "main".into(),
            head_ref: "feature/retry".into(),
            head_sha: "abc".into(),
            base_sha: "def".into(),
            head_owner: "acme".into(),
            mergeable: "mergeable".into(),
            merge_state: "clean".into(),
            review_decision: None,
            issue_comments: 0,
            review_comments: 0,
            checks: Vec::new(),
            checks_total: 0,
            approvals: 0,
            required_approvals: None,
            reviewers: Vec::new(),
            author: None,
            assignees: Vec::new(),
            commenters: Vec::new(),
            feedback: Vec::new(),
            bot_reviews: pr_nexus_core::bots::BotReviews::default(),
            viewer: ViewerAccess {
                login: "ada".into(),
                permission: Some("write".into()),
                can_merge_as_admin: false,
                can_enable_auto_merge: false,
                can_disable_auto_merge: false,
                can_close: Some(true),
            },
            merge_settings: MergeSettings {
                auto_merge_allowed: false,
                squash: true,
                merge: true,
                rebase: true,
            },
            auto_merge: None,
            merge_queue: None,
            updated_at: "2026-11-20T09:00:00Z".into(),
            unresolved_threads: 0,
            total_threads: 0,
            fetched_at: "2026-11-20T09:00:00Z".into(),
        }
    }

    fn sample(number: u64) -> PullRequest {
        let now = Utc.with_ymd_and_hms(2026, 11, 20, 9, 0, 0).unwrap();
        PullRequest {
            id: PrId(0),
            remote: ProviderRef {
                account: AccountId(0),
                id: format!("PR_{number}"),
            },
            repo: RepoRef {
                host: "github.com".into(),
                owner: "acme".into(),
                name: "widgets".into(),
            },
            number,
            title: "Add a retry budget".into(),
            url: format!("https://github.com/acme/widgets/pull/{number}"),
            author_login: "lee".into(),
            body: String::new(),
            state: PrState::Open,
            is_draft: false,
            head_ref: "feature/retry".into(),
            base_ref: "main".into(),
            head_sha: "abc".into(),
            labels: Vec::new(),
            review_decision: None,
            checks: ChecksState::None,
            mergeable: Mergeable::Unknown,
            merge_state: MergeStateStatus::Unknown,
            requested_reviewers: Vec::new(),
            assignees: Vec::new(),
            unresolved_threads: 0,
            total_threads: 0,
            involvement: Involvement::empty(),
            created_at: now,
            updated_at: now,
            last_activity_at: now,
            synced_at: now,
            hidden: false,
        }
    }

    fn state() -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("pr-nexus.db"), false);
        (dir, state)
    }

    #[test]
    fn a_missing_pull_request_is_fetched_and_not_stored() {
        let (_dir, state) = state();
        let before = state.store.revision();
        let fake = Fake::found(sample(332));
        let hit = lookup(&state, &fake, "acme", "widgets", 332).unwrap();
        match hit {
            PrLinkHit::Opened { row, overview } => {
                assert_eq!(row.id, 0);
                assert_eq!(row.number, 332);
                assert_eq!(row.title, "Add a retry budget");
                assert_eq!(overview.head_ref, "feature/retry");
            }
            other => panic!("expected opened, got {other:?}"),
        }
        assert_eq!(fake.by_number.load(Ordering::SeqCst), 1);
        assert_eq!(fake.overviews.load(Ordering::SeqCst), 1);
        assert_eq!(state.store.revision(), before);
    }

    #[test]
    fn github_with_no_such_pull_request_does_not_fetch_an_overview() {
        let (_dir, state) = state();
        let before = state.store.revision();
        let fake = Fake::missing();
        let hit = lookup(&state, &fake, "acme", "widgets", 332).unwrap();
        match hit {
            PrLinkHit::Missing { message } => {
                assert_eq!(message, "No pull request acme/widgets#332, or no access.");
            }
            other => panic!("expected missing, got {other:?}"),
        }
        assert_eq!(fake.by_number.load(Ordering::SeqCst), 1);
        assert_eq!(fake.overviews.load(Ordering::SeqCst), 0);
        assert_eq!(state.store.revision(), before);
    }

    #[test]
    fn a_stored_pull_request_is_not_fetched_again() {
        let (_dir, state) = state();
        let now = Utc.with_ymd_and_hms(2026, 11, 20, 9, 0, 0).unwrap();
        let account = state
            .store
            .insert_account(Account {
                id: AccountId(0),
                kind: AccountKind::GitHub,
                display_name: "ada".into(),
                host: "github.com".into(),
                external_id: "U_ada".into(),
                slack_workspace: None,
                login: "ada".into(),
                auth_mode: AuthMode::GhCli,
                keychain_key: None,
                created_at: now,
            })
            .unwrap();
        let repo = state
            .store
            .insert_repository(Repository {
                id: 0,
                account_id: account.id,
                owner: "acme".into(),
                name: "widgets".into(),
                node_id: Some("R_widgets".into()),
                default_branch: Some("main".into()),
                archived: false,
            })
            .unwrap();
        let mut pr = sample(332);
        pr.remote.account = account.id;
        pr.involvement = Involvement::REVIEW_REQUESTED;
        pr.author_login = "lee".into();
        state.store.upsert_pull_request(repo.id, pr).unwrap();
        let fake = Fake::found(sample(332));
        let hit = lookup(&state, &fake, "ACME", "Widgets", 332).unwrap();
        match hit {
            PrLinkHit::Stored { row } => {
                assert_ne!(row.id, 0);
                assert_eq!(row.number, 332);
                assert_eq!(row.title, "Add a retry budget");
            }
            other => panic!("expected stored, got {other:?}"),
        }
        assert_eq!(fake.by_number.load(Ordering::SeqCst), 0);
    }

    fn is_opened(hit: PrLinkHit) -> bool {
        matches!(hit, PrLinkHit::Opened { .. })
    }

    #[test]
    fn a_link_read_from_github_is_reused_for_a_while_without_asking_again() {
        let (_dir, state) = state();
        let fake = Fake::found(sample(332));
        assert!(is_opened(
            lookup(&state, &fake, "acme", "widgets", 332).unwrap()
        ));
        assert_eq!(fake.by_number.load(Ordering::SeqCst), 1);
        // Same link again, in another case: served from memory.
        assert!(is_opened(
            lookup(&state, &fake, "ACME", "Widgets", 332).unwrap()
        ));
        assert_eq!(fake.by_number.load(Ordering::SeqCst), 1);
        assert_eq!(fake.overviews.load(Ordering::SeqCst), 1);
        // Once stale, GitHub is asked again.
        let later = Instant::now() + LINK_FRESH + Duration::from_secs(1);
        assert!(is_opened(
            lookup_at(&state, &fake, "acme", "widgets", 332, later).unwrap()
        ));
        assert_eq!(fake.by_number.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_stale_link_falls_back_to_the_earlier_copy_when_github_rate_limits() {
        let (_dir, state) = state();
        let fake = Fake::found(sample(332));
        assert!(is_opened(
            lookup(&state, &fake, "acme", "widgets", 332).unwrap()
        ));
        let later = Instant::now() + LINK_FRESH + Duration::from_secs(1);
        let limited = Fake::limited();
        match lookup_at(&state, &limited, "acme", "widgets", 332, later).unwrap() {
            PrLinkHit::Opened { row, .. } => assert_eq!(row.number, 332),
            other => panic!("expected the cached copy, got {other:?}"),
        }
        assert_eq!(limited.by_number.load(Ordering::SeqCst), 1);
        // Another link that was never read still reports the rate limit.
        let err = lookup(&state, &limited, "acme", "widgets", 333).unwrap_err();
        assert_eq!(err.kind, "rate_limited");
    }

    #[test]
    fn a_hidden_stored_pull_request_opens_from_its_stored_overview() {
        let (_dir, state) = state();
        let now = Utc.with_ymd_and_hms(2026, 11, 20, 9, 0, 0).unwrap();
        let account = state
            .store
            .insert_account(Account {
                id: AccountId(0),
                kind: AccountKind::GitHub,
                display_name: "ada".into(),
                host: "github.com".into(),
                external_id: "U_ada".into(),
                slack_workspace: None,
                login: "ada".into(),
                auth_mode: AuthMode::GhCli,
                keychain_key: None,
                created_at: now,
            })
            .unwrap();
        let repo = state
            .store
            .insert_repository(Repository {
                id: 0,
                account_id: account.id,
                owner: "acme".into(),
                name: "widgets".into(),
                node_id: Some("R_widgets".into()),
                default_branch: Some("main".into()),
                archived: false,
            })
            .unwrap();
        let mut pr = sample(332);
        pr.remote.account = account.id;
        pr.state = PrState::Merged;
        let saved = state.store.upsert_pull_request(repo.id, pr).unwrap();
        state.store.set_pull_request_hidden(saved.id, true).unwrap();

        // Hidden and no stored overview: GitHub is asked.
        let fake = Fake::found(sample(332));
        assert!(is_opened(
            lookup(&state, &fake, "acme", "widgets", 332).unwrap()
        ));
        assert_eq!(fake.by_number.load(Ordering::SeqCst), 1);

        // With a stored overview, the stored copy is shown, no GitHub call.
        state
            .store
            .upsert_pr_overview(saved.id, serde_json::to_string(&overview()).unwrap(), now)
            .unwrap();
        state.pr_links.lock().unwrap().clear();
        let fake = Fake::limited();
        match lookup(&state, &fake, "acme", "widgets", 332).unwrap() {
            PrLinkHit::Opened { row, overview } => {
                assert_eq!(row.id, saved.id.0);
                assert_eq!(overview.head_ref, "feature/retry");
            }
            other => panic!("expected the stored copy, got {other:?}"),
        }
        assert_eq!(fake.by_number.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_link_github_does_not_know_is_not_cached() {
        let (_dir, state) = state();
        let fake = Fake::missing();
        for _ in 0..2 {
            assert!(matches!(
                lookup(&state, &fake, "acme", "widgets", 332).unwrap(),
                PrLinkHit::Missing { .. }
            ));
        }
        assert_eq!(fake.by_number.load(Ordering::SeqCst), 2);
    }
}
