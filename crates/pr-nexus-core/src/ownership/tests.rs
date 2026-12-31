use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration as StdDuration, Instant};

use chrono::TimeZone;

use super::*;
use crate::domain::{
    Account, AccountId, AccountKind, AuthMode, ChecksState, Involvement, MergeStateStatus,
    Mergeable, PrId, PrState, ProviderRef, RepoRef, Repository, VcsKind,
};
use crate::providers::{
    CodeownersBlob, PrQuery, RateBudget, SyncedPullRequest, TeamMembers, VcsUser,
};
use crate::review::owners::{ReviewBundle, ReviewRecord};
use crate::review::readiness::CODE_OWNER_REVIEW_UNKNOWN;

const CODEOWNERS: &str = "* @acme/core\n/docs/ @acme/docs\n";

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 26, 12, 0, 0).unwrap()
}

struct Fake {
    reviews: Vec<ReviewRecord>,
    protection: ClassicProtection,
    rules: Option<bool>,
    members: fn() -> Result<TeamMembers, ProviderError>,
    input_calls: AtomicU32,
    probe_calls: AtomicU32,
    member_calls: Mutex<Vec<String>>,
    /// Lookups currently inside [`VcsProvider::team_members`].
    member_in_flight: Mutex<u32>,
    member_gate: Condvar,
    /// When set, each lookup waits until two are in flight (or five seconds).
    wait_for_overlap: bool,
    peak_members: AtomicU32,
    codeowners: Option<String>,
    /// What the base ref's update rule says about code owners.
    base_requires_code_owners: Option<bool>,
}

impl Fake {
    fn new() -> Self {
        Self {
            reviews: Vec::new(),
            protection: ClassicProtection::Unknown {
                reason: "branch protection is only visible to repository admins".into(),
            },
            rules: Some(true),
            members: || {
                Ok(TeamMembers {
                    complete: true,
                    logins: vec!["bob".into()],
                })
            },
            input_calls: AtomicU32::new(0),
            probe_calls: AtomicU32::new(0),
            member_calls: Mutex::new(Vec::new()),
            member_in_flight: Mutex::new(0),
            member_gate: Condvar::new(),
            wait_for_overlap: false,
            peak_members: AtomicU32::new(0),
            codeowners: None,
            base_requires_code_owners: None,
        }
    }
}

fn approval(login: &str, behalf: &[&str]) -> ReviewRecord {
    ReviewRecord {
        id: Some(format!("R_{login}")),
        state: "APPROVED".into(),
        author_typename: "User".into(),
        author_login: login.into(),
        commit: Some("h1".into()),
        on_behalf_of: behalf
            .iter()
            .map(|slug| crate::review::owners::OnBehalfOf {
                org: "acme".into(),
                slug: (*slug).into(),
            })
            .collect(),
    }
}

impl VcsProvider for Fake {
    fn kind(&self) -> VcsKind {
        VcsKind::GitHub
    }
    fn viewer(&self) -> Result<VcsUser, ProviderError> {
        Err(ProviderError::Unsupported("not used".into()))
    }
    fn search_pull_requests(&self, _: &PrQuery) -> Result<Vec<SyncedPullRequest>, ProviderError> {
        Err(ProviderError::Unsupported("not used".into()))
    }
    fn refresh_pull_requests(
        &self,
        _: &[ProviderRef],
    ) -> Result<Vec<SyncedPullRequest>, ProviderError> {
        Err(ProviderError::Unsupported("not used".into()))
    }
    fn pull_request_status(
        &self,
        _: &[ProviderRef],
    ) -> Result<Vec<crate::providers::PrStatus>, ProviderError> {
        Err(ProviderError::Unsupported("not used".into()))
    }
    fn ownership_probe(&self, _: &PullRequest) -> Result<OwnershipProbe, ProviderError> {
        self.probe_calls.fetch_add(1, Ordering::SeqCst);
        Ok(OwnershipProbe {
            head_sha: "h1".into(),
            base_ref: "main".into(),
            codeowners: Some(CodeownersBlob {
                path: ".github/CODEOWNERS".into(),
                oid: "blob1".into(),
                text: self.codeowners.clone().unwrap_or_else(|| CODEOWNERS.into()),
            }),
            reviews: ReviewBundle {
                fetched: true,
                complete: true,
                reviews: self.reviews.clone(),
            },
            viewer_is_admin: false,
            base_requires_code_owner_reviews: self.base_requires_code_owners,
        })
    }
    fn ownership_inputs(
        &self,
        _: &PullRequest,
        _: &OwnershipProbe,
    ) -> Result<OwnershipInputs, ProviderError> {
        self.input_calls.fetch_add(1, Ordering::SeqCst);
        Ok(OwnershipInputs {
            files: vec!["src/lib.rs".into()],
            files_truncated: false,
            rules_require_code_owner: self.rules,
            rules_error: None,
            protection: self.protection.clone(),
        })
    }
    fn team_members(&self, team: &TeamRef) -> Result<TeamMembers, ProviderError> {
        self.member_calls.lock().unwrap().push(team.to_string());
        if self.wait_for_overlap {
            let mut in_flight = self.member_in_flight.lock().unwrap();
            *in_flight += 1;
            self.peak_members.fetch_max(*in_flight, Ordering::SeqCst);
            if *in_flight >= 2 {
                self.member_gate.notify_all();
            }
            let started = Instant::now();
            while *in_flight < 2 && started.elapsed() < StdDuration::from_secs(5) {
                let (guard, timeout) = self
                    .member_gate
                    .wait_timeout(in_flight, StdDuration::from_secs(5))
                    .unwrap();
                in_flight = guard;
                if timeout.timed_out() {
                    break;
                }
            }
            self.peak_members.fetch_max(*in_flight, Ordering::SeqCst);
            drop(in_flight);
        }
        let result = (self.members)();
        if self.wait_for_overlap {
            let mut in_flight = self.member_in_flight.lock().unwrap();
            *in_flight = in_flight.saturating_sub(1);
            self.member_gate.notify_all();
        }
        result
    }
    fn rate_limit(&self) -> Result<RateBudget, ProviderError> {
        Err(ProviderError::Unsupported("not used".into()))
    }
    fn request_team_review(&self, _: &PullRequest, _: &[TeamRef]) -> Result<(), ProviderError> {
        Err(ProviderError::Unsupported("not used".into()))
    }
}

fn seed() -> (tempfile::TempDir, Store, PullRequest) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("ownership.db")).unwrap();
    let account = store
        .insert_account(Account {
            id: AccountId(0),
            kind: AccountKind::GitHub,
            display_name: "alice".into(),
            host: "github.com".into(),
            external_id: "U_alice".into(),
            slack_workspace: None,
            login: "alice".into(),
            auth_mode: AuthMode::GhCli,
            keychain_key: None,
            created_at: now(),
        })
        .unwrap();
    let repo = store
        .insert_repository(Repository {
            id: 0,
            account_id: account.id,
            owner: "acme".into(),
            name: "widgets".into(),
            node_id: Some("R_1".into()),
            default_branch: Some("main".into()),
            archived: false,
        })
        .unwrap();
    let pr = PullRequest {
        id: PrId(0),
        remote: ProviderRef {
            account: account.id,
            id: "PR_1".into(),
        },
        repo: RepoRef {
            host: "github.com".into(),
            owner: "acme".into(),
            name: "widgets".into(),
        },
        number: 7,
        title: "Tighten the widget latch".into(),
        url: "https://github.com/acme/widgets/pull/7".into(),
        author_login: "alice".into(),
        body: String::new(),
        state: PrState::Open,
        is_draft: false,
        head_ref: "latch".into(),
        base_ref: "main".into(),
        head_sha: "h1".into(),
        labels: Vec::new(),
        // GitHub reports no decision while BLOCKED: the nit this milestone fixes.
        review_decision: None,
        checks: ChecksState::Success,
        mergeable: Mergeable::Mergeable,
        merge_state: MergeStateStatus::Blocked,
        requested_reviewers: Vec::new(),
        assignees: Vec::new(),
        unresolved_threads: 0,
        total_threads: 0,
        involvement: Involvement::AUTHOR,
        created_at: now(),
        updated_at: now(),
        last_activity_at: now(),
        synced_at: now(),
        hidden: false,
    };
    let pr = store.upsert_pull_request(repo.id, pr).unwrap();
    (dir, store, pr)
}

#[test]
fn a_pending_code_owner_review_makes_a_null_decision_ready() {
    let (_dir, store, pr) = seed();
    let fake = Fake::new();
    let report = resolve(&store, &fake, &pr, true, now()).unwrap();
    assert_eq!(report.code_owner_review_pending, Some(true));
    assert!(
        matches!(report.readiness, Readiness::Ready { .. }),
        "{:?}",
        report.readiness
    );
    assert_eq!(report.decision.codeowners_required, Tri::True);
    assert_eq!(
        report.codeowners_path.as_deref(),
        Some(".github/CODEOWNERS")
    );
    assert_eq!(report.files[0].teams[0].to_string(), "acme/core");
    // No approval to attribute, so no membership lookups.
    assert!(fake.member_calls.lock().unwrap().is_empty());
}

#[test]
fn an_unreadable_team_leaves_code_owner_status_unknown() {
    let (_dir, store, pr) = seed();
    let mut fake = Fake::new();
    fake.reviews = vec![approval("bob", &[])];
    fake.members = || {
        Ok(TeamMembers {
            complete: false,
            logins: Vec::new(),
        })
    };
    let report = resolve(&store, &fake, &pr, true, now()).unwrap();
    assert_eq!(report.code_owner_review_pending, None);
    assert_eq!(
        report.readiness,
        Readiness::Unknown {
            reasons: vec![CODE_OWNER_REVIEW_UNKNOWN.into()]
        }
    );
    assert!(!report.decision.review_attribution_unknown.is_empty());
}

#[test]
fn an_approval_on_behalf_of_the_owner_team_needs_no_lookup() {
    let (_dir, store, pr) = seed();
    let mut fake = Fake::new();
    fake.reviews = vec![approval("bob", &["core"])];
    let report = resolve(&store, &fake, &pr, true, now()).unwrap();
    assert_eq!(report.code_owner_review_pending, Some(false));
    assert!(fake.member_calls.lock().unwrap().is_empty());
    // GitHub still says BLOCKED with nothing pending: something else blocks.
    assert!(matches!(report.readiness, Readiness::Unknown { .. }));
}

#[test]
fn unknown_protection_without_rules_is_unknown_never_false() {
    let (_dir, store, pr) = seed();
    let mut fake = Fake::new();
    fake.rules = Some(false);
    let report = resolve(&store, &fake, &pr, true, now()).unwrap();
    assert_eq!(report.decision.codeowners_required, Tri::Unknown);
    assert_eq!(report.code_owner_review_pending, None);
}

#[test]
fn the_base_ref_rule_reveals_a_protection_hidden_from_non_admins() {
    let (_dir, store, pr) = seed();
    let mut fake = Fake::new();
    fake.rules = Some(false);
    fake.base_requires_code_owners = Some(true);
    let report = resolve(&store, &fake, &pr, true, now()).unwrap();
    assert_eq!(report.decision.codeowners_required, Tri::True);
    assert_eq!(report.code_owner_review_pending, Some(true));
    assert_eq!(
        report.decision.mandatory_teams,
        vec![TeamRef {
            org: "acme".into(),
            slug: "core".into(),
        }]
    );
}

#[test]
fn a_base_ref_rule_without_code_owners_proves_nothing() {
    let (_dir, store, pr) = seed();
    let mut fake = Fake::new();
    fake.rules = Some(false);
    fake.base_requires_code_owners = Some(false);
    let report = resolve(&store, &fake, &pr, true, now()).unwrap();
    assert_eq!(report.decision.codeowners_required, Tri::Unknown);
    assert_eq!(report.code_owner_review_pending, None);
}

#[test]
fn one_approval_covers_every_team_on_the_same_line() {
    let (_dir, store, pr) = seed();
    let mut fake = Fake::new();
    fake.codeowners = Some("* @acme/core @acme/infra\n".into());
    fake.reviews = vec![approval("bob", &["core"])];
    fake.members = || {
        Ok(TeamMembers {
            complete: true,
            logins: Vec::new(),
        })
    };
    let report = resolve(&store, &fake, &pr, true, now()).unwrap();
    assert!(report.owner_groups[0].satisfied);
    assert_eq!(report.code_owner_review_pending, Some(false));
}

#[test]
fn a_probe_cached_before_the_base_ref_rule_still_reads() {
    let mut value = serde_json::to_value(OwnershipProbe {
        head_sha: "h1".into(),
        base_ref: "main".into(),
        codeowners: None,
        reviews: ReviewBundle {
            fetched: true,
            complete: true,
            reviews: Vec::new(),
        },
        viewer_is_admin: false,
        base_requires_code_owner_reviews: Some(true),
    })
    .unwrap();
    value
        .as_object_mut()
        .unwrap()
        .remove("base_requires_code_owner_reviews");
    let probe: OwnershipProbe = serde_json::from_value(value).unwrap();
    assert_eq!(probe.base_requires_code_owner_reviews, None);
}

#[test]
fn the_cache_skips_inputs_and_member_lookups_on_the_same_key() {
    let (_dir, store, pr) = seed();
    let mut fake = Fake::new();
    fake.reviews = vec![approval("bob", &[])];
    let first = resolve(&store, &fake, &pr, true, now()).unwrap();
    let second = resolve(&store, &fake, &pr, true, now() + Duration::hours(1)).unwrap();
    assert!(!first.from_cache);
    assert!(second.from_cache);
    assert_eq!(fake.input_calls.load(Ordering::SeqCst), 1);
    assert_eq!(fake.member_calls.lock().unwrap().len(), 1);
    assert_eq!(
        first.decision.approved_teams,
        second.decision.approved_teams
    );

    let entry = store.get_ownership_cache(pr.id).unwrap().unwrap();
    let cached = CachedOwnership::for_pr(&entry, &pr).unwrap();
    assert_eq!(cached.code_owner_review_pending, Some(false));
    let mut moved = pr.clone();
    moved.head_sha = "h2".into();
    assert!(CachedOwnership::for_pr(&entry, &moved).is_none());
}

#[test]
fn a_cache_hit_skips_the_probe() {
    let (_dir, store, pr) = seed();
    let mut fake = Fake::new();
    fake.reviews = vec![approval("bob", &[])];
    resolve(&store, &fake, &pr, true, now()).unwrap();
    assert_eq!(fake.probe_calls.load(Ordering::SeqCst), 1);
    let cached = report_from_cache(&store, &pr, true, now() + Duration::hours(1))
        .unwrap()
        .expect("head and base still match");
    assert!(cached.from_cache);
    assert_eq!(fake.probe_calls.load(Ordering::SeqCst), 1);
    assert_eq!(fake.input_calls.load(Ordering::SeqCst), 1);
    let mut moved = pr.clone();
    moved.head_sha = "h2".into();
    assert!(
        report_from_cache(&store, &moved, true, now())
            .unwrap()
            .is_none()
    );
}

#[test]
fn cold_member_lookups_overlap_and_a_cache_hit_does_not_probe() {
    let (_dir, store, pr) = seed();
    let mut fake = Fake::new();
    fake.wait_for_overlap = true;
    fake.reviews = vec![approval("bob", &[])];
    // One unattributed approval makes every owner team need a member lookup.
    fake.codeowners = Some("* @acme/core @acme/docs @acme/web\n".into());
    resolve(&store, &fake, &pr, true, now()).unwrap();
    assert_eq!(fake.member_calls.lock().unwrap().len(), 3);
    let peak = fake.peak_members.load(Ordering::SeqCst);
    assert!(
        peak >= 2,
        "team lookups ran one at a time (peak in flight {peak})"
    );
    let started = Instant::now();
    assert!(
        report_from_cache(&store, &pr, true, now())
            .unwrap()
            .is_some()
    );
    assert_eq!(fake.probe_calls.load(Ordering::SeqCst), 1);
    assert!(
        started.elapsed() < StdDuration::from_secs(5),
        "cache hit took {:?}; it should not probe",
        started.elapsed()
    );
}

#[test]
fn a_rate_limit_on_team_members_stops_resolution() {
    let (_dir, store, pr) = seed();
    let mut fake = Fake::new();
    fake.reviews = vec![approval("bob", &[])];
    fake.members = || {
        Err(ProviderError::RateLimited {
            reset_at: now(),
            secondary: false,
        })
    };
    assert!(resolve(&store, &fake, &pr, true, now()).is_err());
}

#[test]
fn a_network_error_on_team_members_is_not_cached() {
    let (_dir, store, pr) = seed();
    let mut fake = Fake::new();
    fake.reviews = vec![approval("bob", &[])];
    fake.members = || Err(ProviderError::Network("reset".into()));
    let report = resolve(&store, &fake, &pr, true, now()).unwrap();
    assert_eq!(report.code_owner_review_pending, None);
    assert!(
        store
            .get_team_members("acme".into(), "core".into())
            .unwrap()
            .is_none()
    );
}

#[test]
fn list_rows_read_the_cache_and_the_sync_pass_fills_it() {
    let (_dir, store, pr) = seed();
    let fake = Fake::new();
    assert_eq!(
        cached_readiness(&store, &pr, true).unwrap(),
        Readiness::Unknown {
            reasons: vec![CODE_OWNER_REVIEW_UNKNOWN.into()]
        }
    );
    let mut clean = pr.clone();
    clean.id = PrId(pr.id.0 + 1000);
    clean.merge_state = MergeStateStatus::Clean;
    let done = resolve_unknown_code_owner_reviews(
        &store,
        &fake,
        &[clean, pr.clone()],
        true,
        now(),
        MAX_RESOLVES_PER_SYNC,
    )
    .unwrap();
    assert_eq!(done, 1);
    assert!(matches!(
        cached_readiness(&store, &pr, true).unwrap(),
        Readiness::Ready { .. }
    ));
    // Already known: the next pass makes no calls.
    let again = resolve_unknown_code_owner_reviews(
        &store,
        &fake,
        &[pr],
        true,
        now(),
        MAX_RESOLVES_PER_SYNC,
    )
    .unwrap();
    assert_eq!(again, 0);
    assert_eq!(fake.input_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn an_unresolvable_code_owner_review_is_probed_once_per_head() {
    let (_dir, store, pr) = seed();
    let mut fake = Fake::new();
    // Not an admin and no ruleset: the requirement stays unknown.
    fake.rules = Some(false);
    let repo_id = store.list_repositories(pr.remote.account).unwrap()[0].id;
    let mut other = pr.clone();
    other.remote.id = "PR_2".into();
    other.number = 8;
    let other = store.upsert_pull_request(repo_id, other).unwrap();
    let prs = [pr.clone(), other.clone()];
    let mut changed = Vec::new();
    for _ in 0..3 {
        changed
            .push(resolve_unknown_code_owner_reviews(&store, &fake, &prs, true, now(), 1).unwrap());
    }
    assert!(matches!(
        cached_readiness(&store, &pr, true).unwrap(),
        Readiness::Unknown { reasons } if reasons.iter().any(|r| r == CODE_OWNER_REVIEW_UNKNOWN)
    ));
    // One probe each, then none until the head or base moves.
    assert_eq!(fake.probe_calls.load(Ordering::SeqCst), 2);
    assert!(store.get_ownership_cache(other.id).unwrap().is_some());
    // Still unknown, so the list has nothing new to show.
    assert_eq!(changed, vec![0, 0, 0]);

    let mut moved = pr.clone();
    moved.head_sha = "h2".into();
    resolve_unknown_code_owner_reviews(&store, &fake, &[moved], true, now(), 1).unwrap();
    assert_eq!(fake.probe_calls.load(Ordering::SeqCst), 3);
}

#[test]
fn viewer_team_codeowner_check_matches_caches_and_short_circuits() {
    let (_dir, store, pr) = seed();
    let fake = Fake::new();
    let viewer_teams = vec![TeamRef {
        org: "ACME".into(),
        slug: "Core".into(),
    }];

    // First check probes CODEOWNERS, fetches inputs, caches them, and matches case-insensitively.
    let first = check_viewer_team_codeowner(&store, &fake, &pr, &viewer_teams, now()).unwrap();
    assert!(first.matched);
    assert!(!first.from_cache);
    assert!(first.cache_entry.is_none());
    assert_eq!(fake.probe_calls.load(Ordering::SeqCst), 1);
    assert_eq!(fake.input_calls.load(Ordering::SeqCst), 1);

    // Second check hits ownership_cache with zero provider calls.
    let second = check_viewer_team_codeowner(&store, &fake, &pr, &viewer_teams, now()).unwrap();
    assert!(second.matched);
    assert!(second.from_cache);
    assert_eq!(fake.probe_calls.load(Ordering::SeqCst), 1);
    assert_eq!(fake.input_calls.load(Ordering::SeqCst), 1);

    // A team not in CODEOWNERS short-circuits after probe without calling ownership_inputs.
    let mut unsaved = pr.clone();
    unsaved.id = crate::domain::PrId(0);
    let other_team = vec![TeamRef {
        org: "acme".into(),
        slug: "billing".into(),
    }];
    let miss = check_viewer_team_codeowner(&store, &fake, &unsaved, &other_team, now()).unwrap();
    assert!(!miss.matched);
    assert!(!miss.from_cache);
    assert!(miss.cache_entry.is_none());
    assert_eq!(fake.probe_calls.load(Ordering::SeqCst), 2);
    assert_eq!(fake.input_calls.load(Ordering::SeqCst), 1);

    // An unsaved PR (id == 0) that matches returns a cache_entry for the caller to persist.
    let unsaved_hit =
        check_viewer_team_codeowner(&store, &fake, &unsaved, &viewer_teams, now()).unwrap();
    assert!(unsaved_hit.matched);
    assert!(unsaved_hit.cache_entry.is_some());
    assert_eq!(fake.probe_calls.load(Ordering::SeqCst), 3);
    assert_eq!(fake.input_calls.load(Ordering::SeqCst), 2);
}

#[test]
fn owner_teams_are_cached_for_drafts_and_reused_without_calls() {
    let (_dir, store, mut pr) = seed();
    pr.is_draft = true;
    let fake = Fake::new();
    assert_eq!(cached_owner_teams(None, &pr), None);
    assert_eq!(
        cache_owner_teams(&store, &fake, std::slice::from_ref(&pr), now(), 25).unwrap(),
        1
    );
    let entry = store.get_ownership_cache(pr.id).unwrap();
    assert_eq!(
        cached_owner_teams(entry.as_ref(), &pr),
        Some(vec!["acme/core".to_owned()])
    );
    // Cached for this head and base: no further provider call.
    assert_eq!(
        cache_owner_teams(&store, &fake, std::slice::from_ref(&pr), now(), 25).unwrap(),
        0
    );
    assert_eq!(fake.probe_calls.load(Ordering::SeqCst), 1);
    assert_eq!(fake.input_calls.load(Ordering::SeqCst), 1);
    // A new head invalidates the cached owner teams.
    let mut moved = pr.clone();
    moved.head_sha = "h2".into();
    assert_eq!(cached_owner_teams(entry.as_ref(), &moved), None);
}

#[test]
fn owner_team_probes_stop_at_the_limit_and_skip_closed_rows() {
    let (_dir, store, pr) = seed();
    let fake = Fake::new();
    let mut closed = pr.clone();
    closed.state = PrState::Closed;
    assert_eq!(
        cache_owner_teams(&store, &fake, &[closed], now(), 25).unwrap(),
        0
    );
    assert_eq!(fake.probe_calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        cache_owner_teams(&store, &fake, std::slice::from_ref(&pr), now(), 0).unwrap(),
        0
    );
    assert!(store.get_ownership_cache(pr.id).unwrap().is_none());
}
