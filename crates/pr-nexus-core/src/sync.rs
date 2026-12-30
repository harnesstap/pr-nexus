//! GitHub sync: two search buckets scoped to the tracked orgs, a status pass,
//! a client-side org filter as a safety net, and a nodes refresh.
//!
//! A full reconcile searches every open pull request. An incremental pass
//! searches only what changed since the high-water mark and reads the status
//! of open rows that are still moving (§6).
//!
//! The provider performs HTTP. This module decides what to keep and what to hide.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};

use crate::domain::{
    AccountId, AccountKind, ChecksState, CloseReason, Involvement, Mergeable, OwnershipCacheEntry,
    PrState, ProviderRef, PullRequest, Repository, ReviewDecision,
};
use crate::error::{CoreError, ProviderError};
use crate::providers::{
    PrQuery, PrStatus, RateBudget, SearchBucket, SyncedPullRequest, VcsProvider,
};
use crate::review_filter::RemoteReviewFilter;
use crate::settings::{self, SyncMark};
use crate::store::Store;

pub const MINE_QUERY: &str = "is:pr is:open author:@me archived:false sort:updated-desc";
pub const REVIEW_QUERY: &str =
    "is:pr is:open review-requested:@me archived:false sort:updated-desc";
/// Companion search for ready, review-required pull requests the viewer has
/// participated in, so team CODEOWNERS pull requests whose pending team review
/// request was cleared after a comment review still land in To review.
pub const CODEOWNERS_REVIEW_QUERY: &str = "is:pr is:open draft:false review:required archived:false involves:@me -author:@me sort:updated-desc";
/// Maximum uncached CODEOWNERS ownership probes per review sync. Pull requests
/// already cached for their `(head_sha, base_ref)` do not count toward this cap.
pub const MAX_CODEOWNERS_PROBES_PER_SYNC: usize = 25;
/// Page sizes for search, status and `nodes` refresh, largest first. GitHub
/// stops a GraphQL query after about 10 s and answers 502. Mergeability is the
/// slow part, about 0.3 s per pull request, so sync starts at 10 and drops to
/// the next size on a 502/503/504 or a GraphQL timeout (§6).
pub const PAGE_SIZES: [u32; 3] = [10, 5, 3];
/// GitHub rejects a search string longer than this.
pub const SEARCH_QUERY_MAX: usize = 256;
/// Sync reports how many pull requests it has stored at most this often.
pub const PROGRESS_EVERY: std::time::Duration = std::time::Duration::from_millis(500);
/// An incremental search reaches this far behind the mark, for search-index
/// lag and clock skew.
pub const MARK_OVERLAP_MINUTES: i64 = 5;
/// A mark older than this, counted from the last full reconcile, means a full
/// reconcile: it is what catches a pull request that left a view.
pub const FULL_EVERY_HOURS: i64 = 6;
/// The status of every open pull request is read at least this often, not
/// only the ones whose checks or mergeability are still moving.
pub const ROLLUP_EVERY_MINUTES: i64 = 30;

/// Bump when the way a pull request's check status is read or derived changes.
/// It is part of the scope key, so a mark written by an older build no longer
/// matches: the next sync reads every open row's status again instead of
/// trusting a cached one for up to [`ROLLUP_EVERY_MINUTES`].
pub const STATUS_REV: u32 = 2;

/// Lets a progress update through at most once per `every`.
#[derive(Debug, Clone)]
pub struct Throttle {
    every: std::time::Duration,
    last: Option<std::time::Instant>,
}

impl Throttle {
    pub fn new(every: std::time::Duration) -> Self {
        Self { every, last: None }
    }

    /// True for the first call and then once `every` has passed since the
    /// last true.
    pub fn ready(&mut self, now: std::time::Instant) -> bool {
        if self
            .last
            .is_some_and(|last| now.duration_since(last) < self.every)
        {
            return false;
        }
        self.last = Some(now);
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncKind {
    /// The timer. Pauses on a low rate budget. Incremental when it can be.
    Scheduled,
    /// The Refresh button. Ignores the pause. Incremental when it can be.
    Manual,
    /// App start and "Full resync": always a full reconcile.
    Full,
}

/// Why a pass is a full reconcile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullReason {
    Requested,
    NoMark,
    StaleMark,
    ScopeChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncPlan {
    Full(FullReason),
    /// Search `updated:>=since`; `rollup` reads the status of every open row.
    Incremental {
        since: DateTime<Utc>,
        rollup: bool,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub fetched: usize,
    pub stored: usize,
    pub refreshed: usize,
    pub hidden: usize,
    /// Rows whose stored content changed (written or hidden/shown).
    pub updated: usize,
    pub full: bool,
    pub paused: bool,
    pub message: String,
    /// Review requests GitHub reports in all, when the sync read a window.
    pub review_total: Option<u64>,
}

impl SyncReport {
    fn idle(paused: bool, message: String) -> Self {
        Self {
            fetched: 0,
            stored: 0,
            refreshed: 0,
            hidden: 0,
            updated: 0,
            full: false,
            paused,
            message,
            review_total: None,
        }
    }
}

/// What [`sync_account_with_progress`] reports while it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncProgress {
    pub full: bool,
    /// The bucket being synced: authored pull requests first, then review
    /// requests.
    pub bucket: SearchBucket,
    /// What the sync is doing now: the search, then reading the status of
    /// what it found. Without the second stage the header kept the last
    /// search count for minutes after the search ended.
    pub stage: SyncStage,
    /// In-scope pull requests this bucket's search returned so far.
    pub seen: usize,
    /// Rows written so far because their content changed.
    pub updated: usize,
}

/// The stage a running sync is in, for its progress line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncStage {
    /// Search pages are arriving.
    Searching,
    /// The search is done; reading checks, reviews and mergeability for
    /// `total` pull requests, `done` of them so far.
    Checking { done: usize, total: usize },
    /// A full reconcile re-reads `total` open rows its search no longer
    /// returned, to learn whether they closed or merged.
    Rechecking { total: usize },
}

/// Status ids per provider call, so progress moves between calls. A multiple
/// of the provider's chunk size times its concurrency keeps both busy.
pub const STATUS_BATCH: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedScope {
    pub orgs: Vec<String>,
    pub include_personal: bool,
    pub viewer_login: String,
}

pub fn search_query(bucket: SearchBucket) -> &'static str {
    match bucket {
        SearchBucket::Mine => MINE_QUERY,
        SearchBucket::ReviewRequested => REVIEW_QUERY,
    }
}

/// The bucket's search strings, narrowed on GitHub's side to the tracked
/// scope: one ` org:NAME` per tracked org, plus ` user:LOGIN` when personal
/// repositories are on. GitHub ORs several owner qualifiers. A string never
/// exceeds [`SEARCH_QUERY_MAX`]; the qualifiers spill into more strings.
/// Names with characters GitHub logins never have are skipped.
pub fn search_queries(bucket: SearchBucket, scope: &TrackedScope) -> Vec<String> {
    scoped_queries(search_query(bucket), scope)
}

/// The incremental form of [`search_queries`]: no `is:open`, so a pull
/// request merged or closed since the mark comes back too, and
/// `updated:>=since`.
pub fn incremental_queries(
    bucket: SearchBucket,
    scope: &TrackedScope,
    since: DateTime<Utc>,
) -> Vec<String> {
    let base = format!(
        "{} updated:>={}",
        search_query(bucket).replace(" is:open", ""),
        since.format("%Y-%m-%dT%H:%M:%SZ")
    );
    scoped_queries(&base, scope)
}

/// An on-demand search: the bucket query plus a filter's qualifiers and
/// typed terms, packed with the owners like [`search_queries`] so the
/// 256-character cap still holds.
pub fn on_demand_queries(
    bucket: SearchBucket,
    scope: &TrackedScope,
    filter: Option<&RemoteReviewFilter>,
    terms: Option<&str>,
) -> Vec<String> {
    let mut base = search_query(bucket).to_owned();
    if let Some(filter) = filter {
        base.push_str(&filter.qualifiers());
    }
    if let Some(terms) = terms.map(str::trim).filter(|terms| !terms.is_empty()) {
        base.push(' ');
        base.push_str(terms);
    }
    let scoped = scoped_queries(&base, scope);
    match filter {
        Some(filter) => pack_repo_terms(&scoped, &filter.repo_terms()),
        None => scoped,
    }
}

/// Companion search queries for ready, `REVIEW_REQUIRED` pull requests that
/// may be owned by one of the viewer's teams via CODEOWNERS without a pending
/// review request.
fn codeowners_review_queries(
    plan: &SyncPlan,
    on_demand: bool,
    scope: &TrackedScope,
    filter: Option<&RemoteReviewFilter>,
    terms: Option<&str>,
) -> Vec<String> {
    if let Some(filter) = filter {
        if filter.draft == Some(true) || !filter.teams.is_empty() {
            return Vec::new();
        }
        if matches!(
            filter.review,
            Some(
                crate::review_filter::ReviewQualifier::Approved
                    | crate::review_filter::ReviewQualifier::ChangesRequested
            )
        ) {
            return Vec::new();
        }
    }
    if on_demand {
        let mut base = CODEOWNERS_REVIEW_QUERY.to_owned();
        if let Some(filter) = filter {
            for token in filter.qualifiers().split_whitespace() {
                if token.eq_ignore_ascii_case("draft:false")
                    || token.eq_ignore_ascii_case("review:required")
                {
                    continue;
                }
                base.push(' ');
                base.push_str(token);
            }
        }
        if let Some(terms) = terms.map(str::trim).filter(|terms| !terms.is_empty()) {
            base.push(' ');
            base.push_str(terms);
        }
        let scoped = scoped_queries(&base, scope);
        return match filter {
            Some(filter) => pack_repo_terms(&scoped, &filter.repo_terms()),
            None => scoped,
        };
    }
    match plan {
        SyncPlan::Full(_) => scoped_queries(CODEOWNERS_REVIEW_QUERY, scope),
        SyncPlan::Incremental { since, .. } => {
            let base = format!(
                "{} updated:>={}",
                CODEOWNERS_REVIEW_QUERY.replace(" is:open", ""),
                since.format("%Y-%m-%dT%H:%M:%SZ")
            );
            scoped_queries(&base, scope)
        }
    }
}

/// Repeats each already-scoped query with a subset of `repo:` terms.
///
/// Org chunks and repository chunks stay together: the union of (the same
/// owner query AND a subset of repositories) is every owner AND every
/// repository. A term that cannot fit beside its stem is skipped. When none
/// fit, the stem is kept, so the search stays a superset of the local filter.
pub(crate) fn pack_repo_terms(scoped: &[String], repos: &[String]) -> Vec<String> {
    if repos.is_empty() {
        return scoped.to_vec();
    }
    let mut out = Vec::new();
    for stem in scoped {
        let mut current = stem.clone();
        let mut fitted = false;
        for term in repos {
            let piece = format!(" {term}");
            if stem.len() + piece.len() > SEARCH_QUERY_MAX {
                continue;
            }
            if current.len() + piece.len() > SEARCH_QUERY_MAX {
                out.push(std::mem::replace(&mut current, stem.clone()));
            }
            current.push_str(&piece);
            fitted = true;
        }
        if fitted && current.len() > stem.len() {
            out.push(current);
        } else if !fitted {
            out.push(stem.clone());
        }
    }
    out
}

pub(crate) fn scoped_queries(base: &str, scope: &TrackedScope) -> Vec<String> {
    let mut owners: Vec<String> = Vec::new();
    let mut add = |qualifier: &str, name: &str| {
        let valid = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        let term = format!(" {qualifier}:{name}");
        if valid && !owners.iter().any(|known| known.eq_ignore_ascii_case(&term)) {
            owners.push(term);
        }
    };
    for org in &scope.orgs {
        add("org", org);
    }
    if scope.include_personal {
        add("user", &scope.viewer_login);
    }
    let mut queries = Vec::new();
    let mut current = base.to_owned();
    for term in owners {
        if current.len() + term.len() > SEARCH_QUERY_MAX && current.len() > base.len() {
            queries.push(std::mem::replace(&mut current, base.to_owned()));
        }
        current.push_str(&term);
    }
    if current.len() > base.len() {
        queries.push(current);
    }
    queries
}

/// Identifies the tracked scope a mark belongs to. Order and case of the
/// orgs do not matter.
pub fn scope_key(scope: &TrackedScope) -> String {
    let mut orgs: Vec<String> = scope
        .orgs
        .iter()
        .map(|org| org.to_ascii_lowercase())
        .filter(|org| !org.is_empty())
        .collect();
    orgs.sort();
    orgs.dedup();
    format!(
        "{}|{}|{}|status{}",
        scope.viewer_login.to_ascii_lowercase(),
        scope.include_personal,
        orgs.join(","),
        STATUS_REV
    )
}

/// Full or incremental, from the kind of sync and the stored mark.
pub fn plan_sync(
    kind: SyncKind,
    mark: Option<&SyncMark>,
    scope_key: &str,
    now: DateTime<Utc>,
) -> SyncPlan {
    if kind == SyncKind::Full {
        return SyncPlan::Full(FullReason::Requested);
    }
    let Some(mark) = mark else {
        return SyncPlan::Full(FullReason::NoMark);
    };
    if mark.scope != scope_key {
        return SyncPlan::Full(FullReason::ScopeChanged);
    }
    if now - mark.full_at >= Duration::hours(FULL_EVERY_HOURS) {
        return SyncPlan::Full(FullReason::StaleMark);
    }
    SyncPlan::Incremental {
        since: mark.updated_at - Duration::minutes(MARK_OVERLAP_MINUTES),
        rollup: now - mark.rollup_at >= Duration::minutes(ROLLUP_EVERY_MINUTES),
    }
}

/// An open pull request whose checks or mergeability GitHub is still working
/// out. Its status changes without a search hit, so incremental sync reads
/// it on every pass.
pub fn status_is_moving(pr: &PullRequest) -> bool {
    matches!(pr.checks, ChecksState::Pending | ChecksState::Expected)
        || pr.mergeable == Mergeable::Unknown
}

pub fn in_scope(owner: &str, scope: &TrackedScope) -> bool {
    if scope.orgs.iter().any(|org| org.eq_ignore_ascii_case(owner)) {
        return true;
    }
    scope.include_personal && scope.viewer_login.eq_ignore_ascii_case(owner)
}

pub fn scope_is_empty(scope: &TrackedScope) -> bool {
    scope.orgs.is_empty() && !scope.include_personal
}

/// Scheduled polls stop below 10% of the limit until it resets, and while a
/// secondary limit is active. Manual refresh ignores this. Past `reset_at` the
/// stored reading is stale: only a sync that runs can refresh it.
pub fn scheduled_poll_paused(budget: &RateBudget, now: DateTime<Utc>) -> bool {
    resume_at(budget, now).is_some()
}

/// When a paused scheduled poll may run again, or `None` when it is not paused.
pub fn resume_at(budget: &RateBudget, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let secondary = budget.secondary_until.filter(|until| now < *until);
    let primary = (budget.limit > 0
        && now < budget.reset_at
        && u64::from(budget.remaining) * 10 < u64::from(budget.limit))
    .then_some(budget.reset_at);
    secondary.max(primary)
}

pub fn should_hide_closed(
    state: PrState,
    updated_at: DateTime<Utc>,
    now: DateTime<Utc>,
    keep_days: i64,
) -> bool {
    if state == PrState::Open {
        return false;
    }
    now.signed_duration_since(updated_at).num_days() >= keep_days
}

pub fn sync_account(
    store: &Store,
    provider: &dyn VcsProvider,
    account_id: AccountId,
    kind: SyncKind,
    now: DateTime<Utc>,
) -> Result<SyncReport, CoreError> {
    sync_account_with_progress(store, provider, account_id, kind, now, &mut |_| {})
}

/// [`sync_account`], storing each search page as it arrives and calling
/// `progress` as it goes. The caller throttles what it shows (see
/// [`Throttle`]).
pub fn sync_account_with_progress(
    store: &Store,
    provider: &dyn VcsProvider,
    account_id: AccountId,
    kind: SyncKind,
    now: DateTime<Utc>,
    progress: &mut dyn FnMut(SyncProgress),
) -> Result<SyncReport, CoreError> {
    sync_buckets(
        store,
        provider,
        account_id,
        kind,
        now,
        &[BucketPlan::mine(), BucketPlan::reviews(None)],
        &SyncHint::default(),
        progress,
    )
}

/// The review requests a sync reads by default: the most recently updated
/// ones. "Load more" widens the window by this much.
pub const REVIEW_WINDOW: usize = 100;
/// Hits an on-demand review search (the To review search box) reads.
pub const REVIEW_MATCH_LIMIT: usize = 50;

/// One bucket of a sync and how much of it to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BucketPlan {
    pub bucket: SearchBucket,
    /// Read only the `limit` most recently updated hits. Rows past the
    /// window are left as stored: never rechecked, closed or hidden.
    pub limit: Option<usize>,
    /// Extra search terms: an on-demand search that stores and checks what
    /// it finds, and changes nothing else (no vanished recheck, no mark).
    pub terms: Option<String>,
    /// The GitHub-side part of a To review filter: an on-demand search like
    /// `terms`, over the owners it keeps, with its qualifiers.
    pub filter: Option<RemoteReviewFilter>,
}

impl BucketPlan {
    pub fn mine() -> Self {
        Self {
            bucket: SearchBucket::Mine,
            limit: None,
            terms: None,
            filter: None,
        }
    }

    /// Review requests: the `limit` most recent ones, or all of them.
    pub fn reviews(limit: Option<usize>) -> Self {
        Self {
            bucket: SearchBucket::ReviewRequested,
            limit,
            terms: None,
            filter: None,
        }
    }

    /// Review requests matching `terms`, on demand.
    pub fn review_search(terms: &str) -> Self {
        Self {
            bucket: SearchBucket::ReviewRequested,
            limit: Some(REVIEW_MATCH_LIMIT),
            terms: Some(terms.trim().to_owned()),
            filter: None,
        }
    }

    /// Review requests matching a To review filter, the `limit` most
    /// recently updated ones.
    pub fn review_filter(filter: RemoteReviewFilter, limit: usize) -> Self {
        Self {
            bucket: SearchBucket::ReviewRequested,
            limit: Some(limit),
            terms: None,
            filter: Some(filter),
        }
    }
}

/// The involvement flag a bucket's search decides.
fn bucket_flag(bucket: SearchBucket) -> Involvement {
    match bucket {
        SearchBucket::Mine => Involvement::AUTHOR,
        SearchBucket::ReviewRequested => Involvement::REVIEW_REQUESTED,
    }
}

/// Which bucket keeps a stored row current: review requests own the rows
/// that are only review requests; authored sync owns everything else, so
/// every row has exactly one owner and a sync of one bucket never rechecks,
/// closes or hides the other's rows.
pub fn owned_by(pr: &PullRequest, bucket: SearchBucket) -> bool {
    let review_only = pr.involvement.contains(Involvement::REVIEW_REQUESTED)
        && !pr.involvement.contains(Involvement::AUTHOR);
    match bucket {
        SearchBucket::Mine => !review_only,
        SearchBucket::ReviewRequested => review_only,
    }
}

/// The settings key of a bucket's sync mark.
pub fn mark_key(bucket: SearchBucket) -> &'static str {
    match bucket {
        SearchBucket::Mine => settings::SYNC_MARK,
        SearchBucket::ReviewRequested => settings::SYNC_MARK_REVIEWS,
    }
}

/// Which view is on screen. A hint only reorders work a sync already does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncHint {
    pub view_key: String,
    /// The view's saved rule. Empty for a project.
    pub query: String,
    /// Visible pull requests, GitHub node ids, first on screen first.
    pub remote_ids: Vec<String>,
    /// `owner/name` of those rows, first seen first.
    pub repos: Vec<String>,
    /// Bucket to run first. `None` keeps mine before reviews.
    pub lead: Option<SearchBucket>,
}

/// The bucket whose rows the view is showing, when that is knowable.
pub fn lead_bucket(view_key: &str, query: &str, visible: &[PullRequest]) -> Option<SearchBucket> {
    if view_key == "to_review" {
        return Some(SearchBucket::ReviewRequested);
    }
    if view_key == "mine" || view_key == "bumps_due" {
        return Some(SearchBucket::Mine);
    }
    let folded = query.to_ascii_lowercase();
    let reviews = folded.contains("review-requested:@me");
    let authored = folded.contains("author:@me");
    if reviews && !authored {
        return Some(SearchBucket::ReviewRequested);
    }
    if authored && !reviews {
        return Some(SearchBucket::Mine);
    }
    if visible.is_empty() {
        return None;
    }
    let mut review_only = 0usize;
    let mut mine = 0usize;
    for pr in visible {
        if owned_by(pr, SearchBucket::ReviewRequested) {
            review_only += 1;
        } else {
            mine += 1;
        }
    }
    if review_only > mine {
        Some(SearchBucket::ReviewRequested)
    } else {
        Some(SearchBucket::Mine)
    }
}

fn hot_repos(hint: &SyncHint) -> Vec<String> {
    let mut hot = Vec::new();
    let mut push = |repo: &str| {
        let repo = repo.trim().trim_matches('"').to_ascii_lowercase();
        if repo.is_empty() || hot.iter().any(|known: &String| known == &repo) {
            return;
        }
        hot.push(repo);
    };
    for repo in &hint.repos {
        push(repo);
    }
    for term in hint.query.split_whitespace() {
        if let Some((name, value)) = term.split_once(':')
            && name.eq_ignore_ascii_case("repo")
        {
            push(value);
        }
    }
    hot
}

fn query_mentions(query: &str, repo: &str) -> bool {
    let wanted_repo = repo.to_ascii_lowercase();
    let wanted_org = wanted_repo.split('/').next().unwrap_or("");
    query.split_whitespace().any(|term| {
        let (name, value) = term.split_once(':').unwrap_or(("", ""));
        let value = value.to_ascii_lowercase();
        (name.eq_ignore_ascii_case("repo") && value == wanted_repo)
            || (name.eq_ignore_ascii_case("org") && !wanted_org.is_empty() && value == wanted_org)
    })
}

fn heat(query: &str, hot: &[String]) -> usize {
    hot.iter()
        .position(|repo| query_mentions(query, repo))
        .unwrap_or(usize::MAX)
}

/// Stable: the chunk that covers the first visible repository comes first.
fn order_query_strings(queries: &mut [String], hint: &SyncHint) {
    if queries.len() < 2 {
        return;
    }
    let hot = hot_repos(hint);
    if hot.is_empty() {
        return;
    }
    queries.sort_by_key(|query| heat(query, &hot));
}

fn id_rank(id: &str, priority: &[String]) -> usize {
    priority
        .iter()
        .position(|item| item == id)
        .unwrap_or(usize::MAX)
}

/// Stable: hinted node ids come first, in the order they are on screen.
pub(crate) fn order_refs(ids: &mut [ProviderRef], priority: &[String]) {
    if priority.is_empty() || ids.len() < 2 {
        return;
    }
    ids.sort_by_key(|item| id_rank(&item.id, priority));
}

/// [`order_refs`] for stored rows (live checks).
pub(crate) fn order_pull_requests(rows: &mut [&PullRequest], priority: &[String]) {
    if priority.is_empty() || rows.len() < 2 {
        return;
    }
    rows.sort_by_key(|row| id_rank(&row.remote.id, priority));
}

#[allow(clippy::too_many_arguments)]
/// Runs `plans` one after the other, each through search, status pass,
/// vanished-row recheck, closing finished review requests and its own mark.
/// With no [`SyncHint::lead`], authored pull requests finish before reviews.
/// A hint only moves the on-screen bucket, query chunk, and pull requests first.
pub fn sync_buckets(
    store: &Store,
    provider: &dyn VcsProvider,
    account_id: AccountId,
    kind: SyncKind,
    now: DateTime<Utc>,
    plans: &[BucketPlan],
    hint: &SyncHint,
    progress: &mut dyn FnMut(SyncProgress),
) -> Result<SyncReport, CoreError> {
    let account = store
        .get_account(account_id)?
        .ok_or_else(|| CoreError::Validation("github account is missing".into()))?;
    if account.kind != AccountKind::GitHub {
        return Err(CoreError::Validation(
            "sync account is not a GitHub account".into(),
        ));
    }
    let scope = TrackedScope {
        orgs: settings::tracked_orgs(store)?,
        include_personal: settings::include_personal_repos(store)?,
        viewer_login: account.login,
    };
    if scope_is_empty(&scope) {
        return Ok(SyncReport::idle(false, "Choose orgs to track".into()));
    }
    refresh_viewer_teams(store, provider, account_id, &scope.viewer_login)?;
    if kind == SyncKind::Scheduled
        && let Some(budget) = settings::rate_budget(store)?
        && scheduled_poll_paused(&budget, now)
    {
        return Ok(SyncReport::idle(
            true,
            format!(
                "Rate limited · resets {}",
                budget
                    .reset_at
                    .with_timezone(&chrono::Local)
                    .format("%H:%M")
            ),
        ));
    }
    let mut run = RunState::default();
    let mut total = SyncReport::idle(false, String::new());
    let mut ordered: Vec<&BucketPlan> = plans.iter().collect();
    if let Some(lead) = hint.lead {
        ordered.sort_by_key(|plan| u8::from(plan.bucket != lead));
    }
    for plan in ordered {
        let report = sync_bucket(
            store, provider, account_id, kind, now, &scope, plan, &mut run, hint, progress,
        )?;
        total.fetched += report.fetched;
        total.refreshed += report.refreshed;
        total.hidden += report.hidden;
        total.full |= report.full;
        total.review_total = total.review_total.or(report.review_total);
    }
    total.stored = run.stored.len();
    total.updated = run.updated.len();
    total.message = if total.full {
        format!("{} pull requests", total.stored)
    } else {
        format!("{} updated", total.updated)
    };
    Ok(total)
}

/// Stores the viewer's teams once per sync. A failed lookup keeps the previous list.
fn refresh_viewer_teams(
    store: &Store,
    provider: &dyn VcsProvider,
    account_id: AccountId,
    login: &str,
) -> Result<(), CoreError> {
    let teams = match provider.viewer_teams(login) {
        Ok(Some(teams)) => teams,
        Ok(None) => return Ok(()),
        Err(err) => {
            tracing::debug!(error = %err, "viewer teams were not refreshed");
            return Ok(());
        }
    };
    store.replace_viewer_teams(account_id, &teams)
}

/// What one sync shares between its buckets.
#[derive(Default)]
struct RunState {
    /// Status answers so far: a pull request in both buckets is read once.
    statuses: HashMap<String, PrStatus>,
    /// Ids whose status was asked for, answered or not.
    checked: HashSet<String>,
    stored: HashSet<String>,
    updated: HashSet<String>,
}

#[allow(clippy::too_many_arguments)]
fn sync_bucket(
    store: &Store,
    provider: &dyn VcsProvider,
    account_id: AccountId,
    kind: SyncKind,
    now: DateTime<Utc>,
    scope: &TrackedScope,
    bucket_plan: &BucketPlan,
    run: &mut RunState,
    hint: &SyncHint,
    progress: &mut dyn FnMut(SyncProgress),
) -> Result<SyncReport, CoreError> {
    let bucket = bucket_plan.bucket;
    let flag = bucket_flag(bucket);
    let on_demand = bucket_plan.terms.is_some() || bucket_plan.filter.is_some();
    let narrowed;
    let scope = match &bucket_plan.filter {
        Some(filter) => match filter.narrow(scope) {
            Some(found) => {
                narrowed = found;
                &narrowed
            }
            None => {
                let mut report = SyncReport::idle(false, String::new());
                report.full = true;
                report.review_total = Some(0);
                return Ok(report);
            }
        },
        None => scope,
    };
    let key = scope_key(scope);
    let mark_name = mark_key(bucket);
    let mark = settings::sync_mark_at(store, mark_name)?;
    let plan = if on_demand {
        SyncPlan::Full(FullReason::Requested)
    } else {
        plan_sync(kind, mark.as_ref(), &key, now)
    };
    let full = matches!(plan, SyncPlan::Full(_));
    // A status read happened for every open row of this bucket lately: an
    // unchanged, settled row can keep its stored status. A full sync never
    // trusts that: it exists to reconcile, and it moves the mark's rollup time
    // to now, so skipping here would make a stale status look fresh.
    let statuses_fresh = !full
        && mark.as_ref().is_some_and(|mark| {
            mark.scope == key && now - mark.rollup_at < Duration::minutes(ROLLUP_EVERY_MINUTES)
        });

    // Rows as they are now (an earlier bucket of this sync may have written):
    // their status and involvement fill in for what a search page lacks.
    let existing = store.list_pull_requests_for_account(account_id)?;
    let app_closed = store.app_closed_at_by_node()?;
    let mut writer = Writer::new(store, account_id, now, &existing)?;
    let mut early = EarlyRows::default();
    let mut queries = match plan {
        SyncPlan::Full(_) if on_demand => on_demand_queries(
            bucket,
            scope,
            bucket_plan.filter.as_ref(),
            bucket_plan.terms.as_deref(),
        ),
        SyncPlan::Full(_) => search_queries(bucket, scope),
        SyncPlan::Incremental { since, .. } => incremental_queries(bucket, scope, since),
    };
    order_query_strings(&mut queries, hint);
    let query = PrQuery { bucket, queries };
    let mut failed: Option<CoreError> = None;
    let mut on_page = |rows: &[SyncedPullRequest]| {
        if failed.is_some() {
            return;
        }
        match early.store(&mut writer, rows, scope, &existing, &app_closed) {
            Ok(()) => progress(SyncProgress {
                full,
                bucket,
                stage: SyncStage::Searching,
                seen: early.involvement.len(),
                updated: writer.updated(),
            }),
            Err(err) => failed = Some(err),
        }
    };
    let (fetched, window_total) = match bucket_plan.limit {
        Some(limit) => {
            let window = provider
                .search_pull_requests_window(&query, limit, &mut on_page)
                .map_err(CoreError::from)?;
            (window.rows, Some(window.total))
        }
        None => (
            provider
                .search_pull_requests_paged(&query, &mut on_page)
                .map_err(CoreError::from)?,
            None,
        ),
    };
    if let Some(err) = failed {
        return Err(err);
    }
    let mut merged = Vec::new();
    merge_bucket(&mut merged, fetched);
    let fetched = merged;
    // A window that stopped short of every match: rows older than its
    // oldest hit may simply lie past it.
    let cutoff = match (bucket_plan.limit, window_total) {
        (Some(limit), Some(total))
            if fetched.len() >= limit || (total as usize) > fetched.len() =>
        {
            fetched
                .iter()
                .map(|item| item.pull_request.updated_at)
                .min()
        }
        _ => None,
    };
    let in_window = |pr: &PullRequest| cutoff.is_none_or(|cutoff| pr.updated_at >= cutoff);

    // Search is scoped on GitHub's side; this filter is the safety net.
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut seen_orgs = settings::seen_orgs(store)?;
    let mut kept: Vec<SyncedPullRequest> = Vec::new();
    let mut latest: Option<DateTime<Utc>> = None;
    for item in fetched.iter() {
        let owner = &item.pull_request.repo.owner;
        remember_org(&mut seen_orgs, owner, &scope.viewer_login);
        seen_ids.insert(item.pull_request.remote.id.clone());
        if in_scope(owner, scope) && keeps_hit(item, &existing, &app_closed) {
            latest = latest.max(Some(item.pull_request.updated_at));
            let mut item = item.clone();
            // This search decides only its own flag; the other bucket's
            // flag stays as stored.
            if let Some(before) = existing
                .iter()
                .find(|pr| pr.remote.id == item.pull_request.remote.id)
            {
                item.pull_request.involvement |= before.involvement - flag;
            }
            kept.push(item);
        }
    }
    settings::set_seen_orgs(store, &seen_orgs)?;

    // Incremental: open rows of this bucket the search did not return whose
    // status may have moved anyway: checks or mergeability still pending,
    // or every open row when the periodic rollup is due.
    let rollup = match plan {
        SyncPlan::Full(_) => false,
        SyncPlan::Incremental { rollup, .. } => rollup,
    };
    let volatile: Vec<&PullRequest> = if full {
        Vec::new()
    } else {
        existing
            .iter()
            .filter(|pr| {
                pr.state == PrState::Open
                    && !pr.hidden
                    && owned_by(pr, bucket)
                    && in_window(pr)
                    && in_scope(&pr.repo.owner, scope)
                    && !seen_ids.contains(&pr.remote.id)
                    && (rollup || status_is_moving(pr))
            })
            .collect()
    };

    // Status: what this sync has not read yet, and, when this bucket's
    // statuses are fresh, not the unchanged settled rows either.
    let mut ids: Vec<ProviderRef> = kept
        .iter()
        .filter(|item| {
            let id = &item.pull_request.remote.id;
            if run.checked.contains(id) {
                return false;
            }
            let unchanged = statuses_fresh
                && existing.iter().any(|pr| {
                    &pr.remote.id == id
                        && pr.updated_at == item.pull_request.updated_at
                        && pr.state == PrState::Open
                        && !status_is_moving(pr)
                });
            !unchanged
        })
        .map(|item| item.pull_request.remote.clone())
        .chain(
            volatile
                .iter()
                .filter(|pr| !run.checked.contains(&pr.remote.id))
                .map(|pr| pr.remote.clone()),
        )
        .collect();
    order_refs(&mut ids, &hint.remote_ids);
    let seen = early.involvement.len();
    run.checked.extend(ids.iter().map(|id| id.id.clone()));
    let mut done = 0usize;
    for batch in ids.chunks(STATUS_BATCH) {
        progress(SyncProgress {
            full,
            bucket,
            stage: SyncStage::Checking {
                done,
                total: ids.len(),
            },
            seen,
            updated: writer.updated(),
        });
        for status in provider
            .pull_request_status(batch)
            .map_err(CoreError::from)?
        {
            run.statuses.insert(status.remote_id.clone(), status);
        }
        done += batch.len();
    }
    let mut pending_ownership_cache: HashMap<String, OwnershipCacheEntry> = HashMap::new();
    let mut codeowners_added = 0usize;
    if bucket == SearchBucket::ReviewRequested {
        let viewer_teams = store.viewer_teams(account_id)?;
        if viewer_teams.known && !viewer_teams.teams.is_empty() {
            let mut co_queries = codeowners_review_queries(
                &plan,
                on_demand,
                scope,
                bucket_plan.filter.as_ref(),
                bucket_plan.terms.as_deref(),
            );
            if !co_queries.is_empty() {
                order_query_strings(&mut co_queries, hint);
                let co_query = PrQuery {
                    bucket: SearchBucket::ReviewRequested,
                    queries: co_queries,
                };
                let mut ignore = |_: &[SyncedPullRequest]| {};
                let co_fetched = match bucket_plan.limit {
                    Some(limit) => provider
                        .search_pull_requests_window(&co_query, limit, &mut ignore)
                        .map(|window| window.rows),
                    None => provider.search_pull_requests_paged(&co_query, &mut ignore),
                };
                match co_fetched {
                    Ok(rows) => {
                        let mut merged_co = Vec::new();
                        merge_bucket(&mut merged_co, rows);
                        let mut candidates: Vec<SyncedPullRequest> = Vec::new();
                        for item in merged_co {
                            let id = &item.pull_request.remote.id;
                            if seen_ids.contains(id) {
                                continue;
                            }
                            if item.pull_request.state != PrState::Open
                                || item.pull_request.is_draft
                            {
                                continue;
                            }
                            if !in_scope(&item.pull_request.repo.owner, scope)
                                || !keeps_hit(&item, &existing, &app_closed)
                            {
                                continue;
                            }
                            candidates.push(item);
                        }
                        let co_status_ids: Vec<ProviderRef> = candidates
                            .iter()
                            .filter(|item| !run.checked.contains(&item.pull_request.remote.id))
                            .map(|item| item.pull_request.remote.clone())
                            .collect();
                        run.checked
                            .extend(co_status_ids.iter().map(|id| id.id.clone()));
                        for batch in co_status_ids.chunks(STATUS_BATCH) {
                            match provider.pull_request_status(batch) {
                                Ok(statuses) => {
                                    for status in statuses {
                                        run.statuses.insert(status.remote_id.clone(), status);
                                    }
                                }
                                Err(err) => {
                                    tracing::debug!(error = %err, "codeowners candidate status failed");
                                    break;
                                }
                            }
                        }
                        let mut uncached_probes = 0usize;
                        for mut item in candidates {
                            let id = item.pull_request.remote.id.clone();
                            let before = existing.iter().find(|pr| pr.remote.id == id);
                            let status = run
                                .statuses
                                .get(&id)
                                .cloned()
                                .or_else(|| before.map(PrStatus::of));
                            if let Some(status) = status {
                                status.apply_to(&mut item.pull_request);
                                status.copy_caches_to(&mut item);
                            }
                            if item.pull_request.state != PrState::Open
                                || item.pull_request.is_draft
                                || item.pull_request.review_decision
                                    != Some(ReviewDecision::ReviewRequired)
                            {
                                continue;
                            }
                            let mut probe_pr = item.pull_request.clone();
                            if let Some(prev) = before {
                                probe_pr.id = prev.id;
                            }
                            if uncached_probes >= MAX_CODEOWNERS_PROBES_PER_SYNC {
                                let cached_hit = probe_pr.id.0 != 0
                                    && store
                                        .get_ownership_cache(probe_pr.id)
                                        .ok()
                                        .flatten()
                                        .and_then(|entry| {
                                            crate::ownership::CachedOwnership::for_pr(
                                                &entry, &probe_pr,
                                            )
                                        })
                                        .is_some_and(|cached| cached.probe.is_some());
                                if !cached_hit {
                                    continue;
                                }
                            }
                            match crate::ownership::check_viewer_team_codeowner(
                                store,
                                provider,
                                &probe_pr,
                                &viewer_teams.teams,
                                now,
                            ) {
                                Ok(check) => {
                                    if !check.from_cache {
                                        uncached_probes += 1;
                                    }
                                    if check.matched {
                                        if let Some(prev) = before {
                                            item.pull_request.involvement |=
                                                prev.involvement - flag;
                                        }
                                        item.pull_request.involvement |= flag;
                                        seen_ids.insert(id.clone());
                                        latest = latest.max(Some(item.pull_request.updated_at));
                                        if let Some(entry) = check.cache_entry {
                                            pending_ownership_cache.insert(id, entry);
                                        }
                                        kept.push(item);
                                        codeowners_added += 1;
                                    }
                                }
                                Err(CoreError::Provider(
                                    ProviderError::RateLimited { .. }
                                    | ProviderError::Unauthorized(_),
                                )) => break,
                                Err(err) => {
                                    tracing::debug!(error = %err, "codeowners team check skipped");
                                }
                            }
                        }
                    }
                    Err(err) => {
                        tracing::debug!(error = %err, "codeowners review search skipped");
                    }
                }
            }
        }
    }
    let window_total = window_total.map(|total| total + codeowners_added as u64);

    let statuses = &run.statuses;
    let mut stored_ids = Vec::new();
    for item in &mut kept {
        let id = item.pull_request.remote.id.clone();
        let status = statuses.get(&id).cloned().or_else(|| {
            existing
                .iter()
                .find(|pr| pr.remote.id == id)
                .map(PrStatus::of)
        });
        if let Some(status) = status {
            status.apply_to(&mut item.pull_request);
            status.copy_caches_to(item);
        }
        writer.write(item)?;
        if let Some(mut entry) = pending_ownership_cache.remove(&id)
            && let Some(saved) = writer.row(&id)
            && saved.id.0 != 0
        {
            entry.pr_id = saved.id;
            let _ = store.upsert_ownership_cache(entry);
        }
        stored_ids.push(id);
    }
    if let Ok(budget) = provider.rate_limit() {
        settings::set_rate_budget(store, &budget)?;
    }
    run.stored.extend(stored_ids);
    if on_demand {
        run.updated.extend(writer.changed.iter().cloned());
        return Ok(SyncReport {
            fetched: fetched.len(),
            stored: kept.len(),
            refreshed: 0,
            hidden: 0,
            updated: writer.updated(),
            full: false,
            paused: false,
            message: String::new(),
            review_total: window_total,
        });
    }

    // Open rows of this bucket to read again in full: in a full reconcile,
    // the ones the search no longer returns (inside the window); incrementally,
    // the volatile ones whose status answer says they finished or changed
    // beyond their status.
    let mut status_only: Vec<SyncedPullRequest> = Vec::new();
    let mut stale: Vec<ProviderRef> = if full {
        writer
            .rows()
            .filter(|pr| {
                pr.state == PrState::Open
                    && owned_by(pr, bucket)
                    && in_window(pr)
                    && in_scope(&pr.repo.owner, scope)
                    && !seen_ids.contains(&pr.remote.id)
            })
            .map(|pr| pr.remote.clone())
            .collect()
    } else {
        let mut stale = Vec::new();
        for pr in &volatile {
            let Some(status) = statuses.get(&pr.remote.id) else {
                continue;
            };
            let finished = status.state.is_some_and(|state| state != PrState::Open);
            let touched = status.updated_at.is_some_and(|at| at > pr.updated_at);
            if finished || touched {
                stale.push(pr.remote.clone());
            } else {
                let mut row = (*pr).clone();
                status.apply_to(&mut row);
                let mut item = writer.synced_from(row);
                status.copy_caches_to(&mut item);
                status_only.push(item);
            }
        }
        stale
    };
    order_refs(&mut stale, &hint.remote_ids);
    for item in &status_only {
        writer.write(item)?;
    }
    let mut refreshed_rows = if stale.is_empty() {
        Vec::new()
    } else {
        progress(SyncProgress {
            full,
            bucket,
            stage: SyncStage::Rechecking { total: stale.len() },
            seen,
            updated: writer.updated(),
        });
        provider
            .refresh_pull_requests(&stale)
            .map_err(CoreError::from)?
    };
    for item in &mut refreshed_rows {
        let id = item.pull_request.remote.id.clone();
        if let Some(prev) = existing.iter().find(|pr| pr.remote.id == id) {
            item.pull_request.involvement = prev.involvement;
        }
        if let Some(status) = statuses.get(&id) {
            status.apply_to(&mut item.pull_request);
            status.copy_caches_to(item);
        }
    }
    let refreshed = refreshed_rows.len();
    for item in &refreshed_rows {
        if in_scope(&item.pull_request.repo.owner, scope) {
            latest = latest.max(Some(item.pull_request.updated_at));
            writer.write(item)?;
        }
    }

    // Only this bucket's rows: a sync of authored pull requests never closes
    // or hides review requests it did not read, and the reverse.
    let keep_days = settings::keep_closed_days(store)?;
    let mut hidden = 0usize;
    let rows: Vec<PullRequest> = writer
        .rows()
        .filter(|pr| owned_by(pr, bucket))
        .cloned()
        .collect();
    let finished = rows
        .iter()
        .filter_map(|pr| finished_reason(pr.state).map(|reason| (pr.id, reason)))
        .collect();
    store.close_active_requests(finished, now)?;
    for pr in rows {
        let out_of_scope = !in_scope(&pr.repo.owner, scope);
        let expired = should_hide_closed(pr.state, pr.updated_at, now, keep_days);
        let next = out_of_scope || expired;
        if next != pr.hidden {
            writer.set_hidden(&pr, next)?;
            if next {
                hidden += 1;
            }
        }
    }

    // The pass succeeded: only now does this bucket's mark move.
    let previous = mark.filter(|mark| mark.scope == key);
    let updated_at = latest
        .into_iter()
        .chain(previous.as_ref().map(|mark| mark.updated_at))
        .max()
        .unwrap_or(now);
    settings::set_sync_mark_at(
        store,
        mark_name,
        &SyncMark {
            scope: key,
            updated_at,
            full_at: match (&previous, full) {
                (Some(previous), false) => previous.full_at,
                _ => now,
            },
            rollup_at: match (&previous, full || rollup) {
                (Some(previous), false) => previous.rollup_at,
                _ => now,
            },
        },
    )?;

    run.updated.extend(writer.changed.iter().cloned());
    Ok(SyncReport {
        fetched: fetched.len(),
        stored: kept.len(),
        refreshed,
        hidden,
        updated: writer.updated(),
        full,
        paused: false,
        message: String::new(),
        review_total: window_total,
    })
}

/// A search hit worth storing. A full search only returns open pull
/// requests. An incremental one also returns finished ones; those matter
/// only when the row is already stored, so an old closed pull request with a
/// fresh comment does not appear in the list.
///
/// A merge is final, so an open hit for a row already stored as merged (for
/// example one just merged from the app) is a stale search index entry and
/// is dropped rather than reopening the row.
///
/// A close started in the app is sticky the same way until a search document
/// newer than that close says the pull request is open again. A close that
/// sync merely observed can still reopen, because GitHub allows that.
fn keeps_hit(
    item: &SyncedPullRequest,
    existing: &[PullRequest],
    closed_at: &HashMap<String, DateTime<Utc>>,
) -> bool {
    let stored = existing
        .iter()
        .find(|pr| pr.remote.id == item.pull_request.remote.id);
    match stored {
        Some(pr) if pr.state == PrState::Merged && item.pull_request.state == PrState::Open => {
            false
        }
        Some(pr) if pr.state == PrState::Closed && item.pull_request.state == PrState::Open => {
            !matches!(
                closed_at.get(&pr.remote.id),
                Some(closed) if item.pull_request.updated_at <= *closed
            )
        }
        Some(_) => true,
        None => item.pull_request.state == PrState::Open,
    }
}

/// §7.4: once sync sees a PR merged or closed, its active review requests close
/// with that reason, so the list and the Slack panel stop offering a bump.
pub(crate) fn close_requests_of_finished(
    store: &Store,
    pr: &PullRequest,
    now: DateTime<Utc>,
) -> Result<(), CoreError> {
    if let Some(reason) = finished_reason(pr.state) {
        store.close_active_requests(vec![(pr.id, reason)], now)?;
    }
    Ok(())
}

fn finished_reason(state: PrState) -> Option<CloseReason> {
    match state {
        PrState::Open => None,
        PrState::Merged => Some(CloseReason::PrMerged),
        PrState::Closed => Some(CloseReason::PrClosed),
    }
}

fn remember_org(orgs: &mut Vec<String>, owner: &str, viewer: &str) {
    if owner.eq_ignore_ascii_case(viewer) {
        return;
    }
    if orgs.iter().any(|org| org.eq_ignore_ascii_case(owner)) {
        return;
    }
    orgs.push(owner.to_owned());
}

fn merge_bucket(into: &mut Vec<SyncedPullRequest>, page: Vec<SyncedPullRequest>) {
    for item in page {
        if let Some(existing) = into
            .iter_mut()
            .find(|current| current.pull_request.remote.id == item.pull_request.remote.id)
        {
            let involvement = existing.pull_request.involvement | item.pull_request.involvement;
            if item.pull_request.updated_at >= existing.pull_request.updated_at {
                *existing = item;
            }
            existing.pull_request.involvement = involvement;
        } else {
            into.push(item);
        }
    }
}

/// In-scope search rows stored while the search runs, so the list fills in
/// page by page. The status pass and the final write overwrite them.
#[derive(Default)]
struct EarlyRows {
    /// Involvement stored so far this sync, by node id.
    involvement: HashMap<String, Involvement>,
}

impl EarlyRows {
    /// Stores `rows` with the status they had before this sync and their
    /// involvement merged with what is known, so a page from one bucket
    /// never drops the other bucket's flag.
    fn store(
        &mut self,
        writer: &mut Writer<'_>,
        rows: &[SyncedPullRequest],
        scope: &TrackedScope,
        existing: &[PullRequest],
        closed_at: &HashMap<String, DateTime<Utc>>,
    ) -> Result<(), CoreError> {
        for item in rows {
            if !in_scope(&item.pull_request.repo.owner, scope)
                || !keeps_hit(item, existing, closed_at)
            {
                continue;
            }
            let id = item.pull_request.remote.id.clone();
            let mut row = item.clone();
            let before = existing.iter().find(|pr| pr.remote.id == id);
            if let Some(before) = before {
                PrStatus::of(before).apply_to(&mut row.pull_request);
                row.pull_request.involvement |= before.involvement;
            }
            let known = self.involvement.entry(id).or_insert(Involvement::empty());
            *known |= row.pull_request.involvement;
            row.pull_request.involvement = *known;
            writer.write(&row)?;
        }
        Ok(())
    }
}

/// Writes a pull request or its repository only when what would be stored
/// differs from what is stored, so an unchanged row costs no transaction
/// and no list refresh.
pub(crate) struct Writer<'a> {
    store: &'a Store,
    account_id: AccountId,
    now: DateTime<Utc>,
    /// Stored rows by node id, kept current as this sync writes.
    rows: HashMap<String, PullRequest>,
    /// Node ids in the order they were first known, for a stable walk.
    order: Vec<String>,
    repos: HashMap<(String, String), Repository>,
    changed: HashSet<String>,
}

impl<'a> Writer<'a> {
    pub(crate) fn new(
        store: &'a Store,
        account_id: AccountId,
        now: DateTime<Utc>,
        existing: &[PullRequest],
    ) -> Result<Self, CoreError> {
        let repos = store
            .list_repositories(account_id)?
            .into_iter()
            .map(|repo| ((repo.owner.clone(), repo.name.clone()), repo))
            .collect();
        Ok(Self {
            store,
            account_id,
            now,
            rows: existing
                .iter()
                .map(|pr| (pr.remote.id.clone(), pr.clone()))
                .collect(),
            order: existing.iter().map(|pr| pr.remote.id.clone()).collect(),
            repos,
            changed: HashSet::new(),
        })
    }

    pub(crate) fn updated(&self) -> usize {
        self.changed.len()
    }

    pub(crate) fn rows(&self) -> impl Iterator<Item = &PullRequest> {
        self.order.iter().filter_map(|id| self.rows.get(id))
    }

    pub(crate) fn row(&self, remote_id: &str) -> Option<&PullRequest> {
        self.rows.get(remote_id)
    }

    /// A stored row as a [`SyncedPullRequest`], with its repository's facts.
    pub(crate) fn synced_from(&self, pr: PullRequest) -> SyncedPullRequest {
        let repo = self
            .repos
            .get(&(pr.repo.owner.clone(), pr.repo.name.clone()));
        SyncedPullRequest {
            repo_node_id: repo.and_then(|repo| repo.node_id.clone()),
            default_branch: repo.and_then(|repo| repo.default_branch.clone()),
            repo_archived: repo.is_some_and(|repo| repo.archived),
            merge_queue: None,
            failing_checks: None,
            review_clock: None,
            pull_request: pr,
        }
    }

    pub(crate) fn write(&mut self, item: &SyncedPullRequest) -> Result<bool, CoreError> {
        let mut pr = item.pull_request.clone();
        pr.remote.account = self.account_id;
        pr.hidden = false;
        pr.body = crate::store::cap_body(&pr.body);
        let id = pr.remote.id.clone();
        let key = (pr.repo.owner.clone(), pr.repo.name.clone());
        let wanted = Repository {
            id: 0,
            account_id: self.account_id,
            owner: key.0.clone(),
            name: key.1.clone(),
            node_id: item.repo_node_id.clone(),
            default_branch: item.default_branch.clone(),
            archived: item.repo_archived,
        };
        let repo = match self.repos.get(&key) {
            Some(repo)
                if Repository {
                    id: 0,
                    ..repo.clone()
                } == wanted =>
            {
                repo.clone()
            }
            _ => {
                let repo = self.store.upsert_repository(wanted)?;
                self.repos.insert(key, repo.clone());
                repo
            }
        };
        let unchanged = self
            .rows
            .get(&id)
            .filter(|before| same_content(before, &pr))
            .map(|before| before.id);
        if let Some(pr_id) = unchanged {
            let queue = self.write_queue(pr_id, &id, item.merge_queue.as_ref())?;
            let checks = self.write_failing_checks(pr_id, &id, item.failing_checks.as_deref())?;
            let clock = self.write_review_clock(pr_id, &id, item.review_clock.as_ref())?;
            return Ok(queue || checks || clock);
        }
        pr.synced_at = self.now;
        let saved = self.store.upsert_pull_request(repo.id, pr)?;
        if !self.rows.contains_key(&id) {
            self.order.push(id.clone());
        }
        self.rows.insert(id.clone(), saved.clone());
        if let Some(queue) = &item.merge_queue {
            self.store.set_merge_queue(saved.id, queue)?;
        }
        if let Some(checks) = &item.failing_checks {
            self.store.set_failing_checks(saved.id, checks)?;
        }
        if let Some(clock) = &item.review_clock {
            self.store.set_review_clock(saved.id, clock)?;
        }
        self.changed.insert(id);
        Ok(true)
    }

    /// A queue position can move without any other pull request field changing.
    /// `None` means this payload did not ask, so the stored row stays.
    fn write_queue(
        &mut self,
        pr_id: crate::domain::PrId,
        remote_id: &str,
        queue: Option<&crate::merge_queue::MergeQueueSnapshot>,
    ) -> Result<bool, CoreError> {
        let Some(queue) = queue else {
            return Ok(false);
        };
        let changed = self.store.merge_queue(pr_id)?.as_ref() != Some(queue);
        if changed {
            self.store.set_merge_queue(pr_id, queue)?;
            self.changed.insert(remote_id.to_owned());
        }
        Ok(changed)
    }

    /// Failing check names can change without any other pull request field
    /// changing. `None` means this payload did not ask, so the stored list stays.
    fn write_failing_checks(
        &mut self,
        pr_id: crate::domain::PrId,
        remote_id: &str,
        checks: Option<&[crate::checks::FailingCheck]>,
    ) -> Result<bool, CoreError> {
        let Some(checks) = checks else {
            return Ok(false);
        };
        let stored = self.store.failing_checks(pr_id)?.unwrap_or_default();
        if stored == checks {
            return Ok(false);
        }
        self.store.set_failing_checks(pr_id, checks)?;
        self.changed.insert(remote_id.to_owned());
        Ok(true)
    }

    /// The review-request timeline can arrive without any other field changing.
    /// `None` means this payload did not ask, so the stored slice stays.
    fn write_review_clock(
        &mut self,
        pr_id: crate::domain::PrId,
        remote_id: &str,
        clock: Option<&crate::review_clock::ReviewClock>,
    ) -> Result<bool, CoreError> {
        let Some(clock) = clock else {
            return Ok(false);
        };
        if self.store.review_clock(pr_id)?.as_ref() == Some(clock) {
            return Ok(false);
        }
        self.store.set_review_clock(pr_id, clock)?;
        self.changed.insert(remote_id.to_owned());
        Ok(true)
    }

    /// `pr` may be a provider copy with no stored id, so the stored row's id
    /// is used when this writer knows it.
    pub(crate) fn set_hidden(&mut self, pr: &PullRequest, hidden: bool) -> Result<(), CoreError> {
        let row = self.rows.get_mut(&pr.remote.id);
        let id = row.as_ref().map_or(pr.id, |row| row.id);
        self.store.set_pull_request_hidden(id, hidden)?;
        if let Some(row) = row {
            row.hidden = hidden;
        }
        self.changed.insert(pr.remote.id.clone());
        Ok(())
    }
}

/// Equal apart from what sync stamps on every write.
fn same_content(stored: &PullRequest, next: &PullRequest) -> bool {
    let mut next = next.clone();
    next.id = stored.id;
    next.synced_at = stored.synced_at;
    next == *stored
}

/// Remember a secondary limit so the next scheduled poll waits.
pub fn note_rate_limit(
    store: &Store,
    reset_at: DateTime<Utc>,
    secondary: bool,
) -> Result<(), CoreError> {
    let mut budget = settings::rate_budget(store)?.unwrap_or(RateBudget {
        limit: 0,
        remaining: 0,
        reset_at,
        cost: 0,
        secondary_until: None,
    });
    if secondary {
        budget.secondary_until = Some(reset_at);
    } else {
        budget.reset_at = reset_at;
        budget.remaining = 0;
    }
    settings::set_rate_budget(store, &budget)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checks::{FailingCheck, FailingConclusion};
    use crate::domain::{
        Account, AuthMode, ChecksState, Involvement, MergeStateStatus, Mergeable, RepoRef,
        RequestStatus, RequestedReviewer, Reviewer,
    };
    use crate::error::ProviderError;
    use crate::notify::{NotifyKind, WatchedPr, Watcher};
    use chrono::TimeZone;

    fn ts(mins: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(1_700_000_000 + mins * 60, 0).unwrap()
    }

    fn pr(node: &str, owner: &str, number: u64, involvement: Involvement) -> SyncedPullRequest {
        SyncedPullRequest {
            pull_request: PullRequest {
                id: crate::domain::PrId(0),
                remote: ProviderRef {
                    account: AccountId(0),
                    id: node.into(),
                },
                repo: RepoRef {
                    host: "github.com".into(),
                    owner: owner.into(),
                    name: "widgets".into(),
                },
                number,
                title: format!("PR {number}"),
                url: format!("https://github.com/{owner}/widgets/pull/{number}"),
                author_login: "ada".into(),
                body: String::new(),
                state: PrState::Open,
                is_draft: false,
                head_ref: "feature".into(),
                base_ref: "main".into(),
                head_sha: "abc".into(),
                labels: Vec::new(),
                review_decision: None,
                checks: ChecksState::Success,
                mergeable: Mergeable::Mergeable,
                merge_state: MergeStateStatus::Clean,
                requested_reviewers: Vec::new(),
                assignees: Vec::new(),
                unresolved_threads: 0,
                total_threads: 0,
                involvement,
                created_at: ts(0),
                updated_at: ts(10),
                last_activity_at: ts(10),
                synced_at: ts(0),
                hidden: false,
            },
            repo_node_id: Some("R_1".into()),
            default_branch: Some("main".into()),
            repo_archived: false,
            merge_queue: None,
            failing_checks: None,
            review_clock: None,
        }
    }

    struct Fake {
        mine: Vec<SyncedPullRequest>,
        review: Vec<SyncedPullRequest>,
        refresh: Vec<SyncedPullRequest>,
        status: Vec<PrStatus>,
        budget: RateBudget,
        queries: std::sync::Mutex<Vec<PrQuery>>,
        status_asked: std::sync::Mutex<Vec<String>>,
        /// The status pass fails, as a network error mid-sync would.
        fail_status: bool,
        refresh_asked: std::sync::Mutex<Vec<String>>,
    }

    impl VcsProvider for Fake {
        fn kind(&self) -> crate::domain::VcsKind {
            crate::domain::VcsKind::GitHub
        }
        fn viewer(&self) -> Result<crate::providers::VcsUser, ProviderError> {
            Ok(crate::providers::VcsUser {
                id: "U_1".into(),
                login: "ada".into(),
                organizations: vec!["acme".into()],
                organizations_needing_sso: Vec::new(),
            })
        }
        fn search_pull_requests(
            &self,
            query: &PrQuery,
        ) -> Result<Vec<SyncedPullRequest>, ProviderError> {
            self.queries.lock().unwrap().push(query.clone());
            Ok(match query.bucket {
                SearchBucket::Mine => self.mine.clone(),
                SearchBucket::ReviewRequested => self.review.clone(),
            })
        }
        /// Hands rows over in pages of 10, like GitHub.
        fn search_pull_requests_paged(
            &self,
            query: &PrQuery,
            on_page: &mut dyn FnMut(&[SyncedPullRequest]),
        ) -> Result<Vec<SyncedPullRequest>, ProviderError> {
            let items = self.search_pull_requests(query)?;
            for page in items.chunks(10) {
                on_page(page);
            }
            Ok(items)
        }
        fn refresh_pull_requests(
            &self,
            ids: &[ProviderRef],
        ) -> Result<Vec<SyncedPullRequest>, ProviderError> {
            self.refresh_asked
                .lock()
                .unwrap()
                .extend(ids.iter().map(|id| id.id.clone()));
            Ok(self
                .refresh
                .iter()
                .filter(|item| ids.iter().any(|id| id.id == item.pull_request.remote.id))
                .cloned()
                .collect())
        }
        fn pull_request_status(&self, ids: &[ProviderRef]) -> Result<Vec<PrStatus>, ProviderError> {
            self.status_asked
                .lock()
                .unwrap()
                .extend(ids.iter().map(|id| id.id.clone()));
            if self.fail_status {
                return Err(ProviderError::Network("connection reset".into()));
            }
            Ok(self
                .status
                .iter()
                .filter(|status| ids.iter().any(|id| id.id == status.remote_id))
                .cloned()
                .collect())
        }
        fn ownership_probe(
            &self,
            _pr: &PullRequest,
        ) -> Result<crate::providers::OwnershipProbe, ProviderError> {
            Err(ProviderError::Unsupported(
                "sync never reads ownership".into(),
            ))
        }
        fn ownership_inputs(
            &self,
            _pr: &PullRequest,
            _probe: &crate::providers::OwnershipProbe,
        ) -> Result<crate::providers::OwnershipInputs, ProviderError> {
            Err(ProviderError::Unsupported(
                "sync never reads ownership".into(),
            ))
        }
        fn team_members(
            &self,
            _team: &crate::domain::TeamRef,
        ) -> Result<crate::providers::TeamMembers, ProviderError> {
            Err(ProviderError::Unsupported("sync never reads teams".into()))
        }
        fn rate_limit(&self) -> Result<RateBudget, ProviderError> {
            Ok(self.budget.clone())
        }
        fn request_team_review(
            &self,
            _pr: &PullRequest,
            _teams: &[crate::domain::TeamRef],
        ) -> Result<(), ProviderError> {
            Err(ProviderError::Unsupported("github writes are M10".into()))
        }
        /// Merges unless `fail_status` is set, which stands for GitHub
        /// rejecting the merge here.
        fn merge_pull_request(
            &self,
            _pr: &PullRequest,
            _method: crate::overview::MergeMethod,
        ) -> Result<(), ProviderError> {
            if self.fail_status {
                return Err(ProviderError::Network("base branch was modified".into()));
            }
            Ok(())
        }
        fn add_pull_request_comment(
            &self,
            _pr: &PullRequest,
            _body: &str,
        ) -> Result<(), ProviderError> {
            Ok(())
        }
        fn close_pull_request(&self, _pr: &PullRequest) -> Result<(), ProviderError> {
            Ok(())
        }
    }

    fn merge_fake(mine: Vec<SyncedPullRequest>, fail: bool) -> Fake {
        Fake {
            mine,
            review: Vec::new(),
            refresh: Vec::new(),
            status: Vec::new(),
            budget: sample_budget(5000, 4000),
            queries: Default::default(),
            status_asked: Default::default(),
            fail_status: fail,
            refresh_asked: Default::default(),
        }
    }

    fn open_numbers(store: &Store, account: AccountId) -> Vec<u64> {
        let mut open: Vec<u64> = store
            .list_pull_requests_for_account(account)
            .unwrap()
            .iter()
            .filter(|row| row.state == PrState::Open && !row.hidden)
            .map(|row| row.number)
            .collect();
        open.sort_unstable();
        open
    }

    #[test]
    fn a_pr_merged_from_the_app_leaves_the_open_list_and_a_lagging_search_keeps_it_out() {
        let (_dir, store, account) = open_store();
        let keep = pr("M1", "acme", 1, Involvement::AUTHOR);
        let target = pr("M2", "acme", 2, Involvement::AUTHOR);
        let fake = merge_fake(vec![keep.clone(), target.clone()], false);
        sync_account(&store, &fake, account, SyncKind::Manual, ts(20)).unwrap();
        assert_eq!(open_numbers(&store, account), vec![1, 2]);
        let stored = store.list_pull_requests_for_account(account).unwrap();
        let row = stored.iter().find(|row| row.number == 2).unwrap().clone();

        // This fake has no overview, so only the merge and the stored state
        // matter here; the follow-up read is best effort.
        let _ = crate::overview::merge(&store, &fake, &row, crate::overview::MergeMethod::Squash);
        assert_eq!(open_numbers(&store, account), vec![1]);

        // The search index still lists it as open right after the merge,
        // on both a full and an incremental pass.
        let mut stale = target;
        stale.pull_request.updated_at = ts(30);
        let lagging = merge_fake(vec![keep, stale], false);
        sync_account(&store, &lagging, account, SyncKind::Full, ts(40)).unwrap();
        assert_eq!(open_numbers(&store, account), vec![1]);
        sync_account(&store, &lagging, account, SyncKind::Manual, ts(50)).unwrap();
        assert_eq!(open_numbers(&store, account), vec![1]);
        let rows = store.list_pull_requests_for_account(account).unwrap();
        let merged = rows.iter().find(|row| row.number == 2).unwrap();
        assert_eq!(merged.state, PrState::Merged);
    }

    #[test]
    fn a_failed_merge_keeps_the_pr_open() {
        let (_dir, store, account) = open_store();
        let target = pr("F1", "acme", 1, Involvement::AUTHOR);
        let fake = merge_fake(vec![target], false);
        sync_account(&store, &fake, account, SyncKind::Manual, ts(20)).unwrap();
        let row = store.list_pull_requests_for_account(account).unwrap()[0].clone();
        let failing = merge_fake(Vec::new(), true);
        let err =
            crate::overview::merge(&store, &failing, &row, crate::overview::MergeMethod::Merge)
                .unwrap_err();
        assert!(
            err.to_string().contains("base branch was modified"),
            "{err}"
        );
        assert_eq!(open_numbers(&store, account), vec![1]);
    }

    #[test]
    fn a_pr_closed_from_the_app_leaves_the_open_list_and_a_lagging_search_keeps_it_out() {
        let (_dir, store, account) = open_store();
        let keep = pr("C1", "acme", 1, Involvement::AUTHOR);
        let target = pr("C2", "acme", 2, Involvement::AUTHOR);
        let fake = merge_fake(vec![keep.clone(), target.clone()], false);
        sync_account(&store, &fake, account, SyncKind::Manual, ts(20)).unwrap();
        assert_eq!(open_numbers(&store, account), vec![1, 2]);
        let row = store
            .list_pull_requests_for_account(account)
            .unwrap()
            .into_iter()
            .find(|row| row.number == 2)
            .unwrap();

        let reports =
            crate::close::close_pull_requests(&store, &fake, &[row.id], "No longer needed")
                .unwrap();
        assert_eq!(reports[0].outcome, crate::close::CloseOutcome::Closed);
        assert!(reports[0].comment_posted);
        assert_eq!(open_numbers(&store, account), vec![1]);

        let lagging = merge_fake(vec![keep.clone(), target.clone()], false);
        sync_account(&store, &lagging, account, SyncKind::Full, ts(40)).unwrap();
        assert_eq!(open_numbers(&store, account), vec![1]);
        sync_account(&store, &lagging, account, SyncKind::Manual, ts(50)).unwrap();
        assert_eq!(open_numbers(&store, account), vec![1]);

        // A search document newer than the close is a real reopen.
        let mut fresh = target;
        fresh.pull_request.updated_at = Utc::now() + Duration::hours(1);
        let reopened = merge_fake(vec![keep, fresh], false);
        sync_account(&store, &reopened, account, SyncKind::Full, ts(60)).unwrap();
        assert_eq!(open_numbers(&store, account), vec![1, 2]);
        assert!(store.app_closed_at_by_node().unwrap().is_empty());
    }

    #[test]
    fn closed_rows_can_still_reopen_from_search() {
        let (_dir, store, account) = open_store();
        let target = pr("R9", "acme", 9, Involvement::AUTHOR);
        let fake = merge_fake(vec![target.clone()], false);
        sync_account(&store, &fake, account, SyncKind::Manual, ts(20)).unwrap();
        let row = store.list_pull_requests_for_account(account).unwrap()[0].clone();
        store
            .set_pull_request_state(row.id, PrState::Closed)
            .unwrap();
        sync_account(&store, &fake, account, SyncKind::Full, ts(30)).unwrap();
        assert_eq!(open_numbers(&store, account), vec![9]);
    }

    fn open_store() -> (tempfile::TempDir, Store, AccountId) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("sync.db")).unwrap();
        let account = store
            .insert_account(Account {
                id: AccountId(0),
                kind: AccountKind::GitHub,
                display_name: "ada".into(),
                host: "github.com".into(),
                external_id: "U_1".into(),
                slack_workspace: None,
                login: "ada".into(),
                auth_mode: AuthMode::GhCli,
                keychain_key: None,
                created_at: ts(0),
            })
            .unwrap();
        settings::set_tracked_orgs(&store, &["acme".into()]).unwrap();
        (dir, store, account.id)
    }

    #[test]
    fn every_page_is_stored_as_it_arrives_with_a_running_count() {
        let (_dir, store, account) = open_store();
        let mine: Vec<_> = (1..=250)
            .map(|n| pr(&format!("N{n}"), "acme", n, Involvement::AUTHOR))
            .chain((1..=5).map(|n| pr(&format!("X{n}"), "elsewhere", n, Involvement::AUTHOR)))
            .collect();
        // Also review-requested: one page from each bucket must keep both flags.
        let review = vec![pr("N7", "acme", 7, Involvement::REVIEW_REQUESTED)];
        let fake = Fake {
            mine,
            review,
            refresh: Vec::new(),
            status: Vec::new(),
            budget: sample_budget(5000, 4000),
            queries: Default::default(),
            status_asked: Default::default(),
            fail_status: false,
            refresh_asked: Default::default(),
        };
        let mut counts = Vec::new();
        let report = sync_account_with_progress(
            &store,
            &fake,
            account,
            SyncKind::Manual,
            ts(30),
            &mut |progress| {
                // Rows are in the store before the search (and status pass) ends.
                // The count is per bucket: authored first, then review requests.
                if progress.bucket == SearchBucket::Mine {
                    let rows = store.list_pull_requests_for_account(account).unwrap();
                    assert_eq!(rows.len(), progress.seen);
                    assert_eq!(progress.updated, progress.seen);
                    counts.push(progress.seen);
                } else {
                    assert_eq!(progress.seen, 1);
                }
            },
        )
        .unwrap();
        assert!(fake.status_asked.lock().unwrap().len() == 250);
        assert_eq!(counts.first(), Some(&10));
        assert_eq!(counts.last(), Some(&250));
        assert!(counts.windows(2).all(|pair| pair[0] <= pair[1]));
        assert!(counts.len() >= 25);
        assert_eq!(report.stored, 250);
        let rows = store.list_pull_requests_for_account(account).unwrap();
        assert_eq!(rows.len(), 250);
        let both = rows.iter().find(|row| row.number == 7).unwrap();
        assert_eq!(
            both.involvement,
            Involvement::AUTHOR | Involvement::REVIEW_REQUESTED
        );
    }

    /// Regression: the status pass after the search reported nothing, so the
    /// header kept "Syncing… N so far" long after every page had arrived.
    #[test]
    fn the_status_pass_after_the_search_reports_its_own_progress() {
        let (_dir, store, account) = open_store();
        let mine: Vec<_> = (1..=95)
            .map(|n| pr(&format!("N{n}"), "acme", n, Involvement::AUTHOR))
            .collect();
        let fake = Fake {
            mine,
            review: Vec::new(),
            refresh: Vec::new(),
            status: Vec::new(),
            budget: sample_budget(5000, 4000),
            queries: Default::default(),
            status_asked: Default::default(),
            fail_status: false,
            refresh_asked: Default::default(),
        };
        let mut stages = Vec::new();
        sync_account_with_progress(&store, &fake, account, SyncKind::Manual, ts(30), &mut |p| {
            stages.push(p.stage)
        })
        .unwrap();
        let first_check = stages
            .iter()
            .position(|stage| matches!(stage, SyncStage::Checking { .. }))
            .expect("a checking stage after the search");
        assert!(
            stages[..first_check]
                .iter()
                .all(|stage| *stage == SyncStage::Searching)
        );
        let checks: Vec<_> = stages[first_check..].to_vec();
        assert_eq!(
            checks,
            vec![
                SyncStage::Checking { done: 0, total: 95 },
                SyncStage::Checking {
                    done: 40,
                    total: 95
                },
                SyncStage::Checking {
                    done: 80,
                    total: 95
                },
            ]
        );
        assert_eq!(fake.status_asked.lock().unwrap().len(), 95);
    }

    /// Authored pull requests are searched and fully checked before the
    /// review search starts, so My PRs is current first.
    #[test]
    fn authored_status_is_read_before_the_review_search_starts() {
        let (_dir, store, account) = open_store();
        let mine: Vec<_> = (1..=15)
            .map(|n| pr(&format!("M{n}"), "acme", n, Involvement::AUTHOR))
            .collect();
        let review: Vec<_> = (16..=30)
            .map(|n| pr(&format!("R{n}"), "acme", n, Involvement::REVIEW_REQUESTED))
            .collect();
        let fake = Fake {
            review,
            ..fake(mine, Vec::new())
        };
        let mut checked_at_review_start = None;
        let mut buckets = Vec::new();
        sync_account_with_progress(&store, &fake, account, SyncKind::Full, ts(30), &mut |p| {
            if p.bucket == SearchBucket::ReviewRequested && checked_at_review_start.is_none() {
                checked_at_review_start = Some(fake.status_asked.lock().unwrap().clone());
            }
            if buckets.last() != Some(&p.bucket) {
                buckets.push(p.bucket);
            }
        })
        .unwrap();
        let mut asked = checked_at_review_start.expect("a review stage");
        asked.sort();
        let mut want: Vec<String> = (1..=15).map(|n| format!("M{n}")).collect();
        want.sort();
        assert_eq!(asked, want);
        assert_eq!(
            buckets,
            vec![SearchBucket::Mine, SearchBucket::ReviewRequested]
        );
        assert_eq!(fake.status_asked.lock().unwrap().len(), 30);
    }

    /// Reviewing drops the viewer from GitHub's requested reviewers while the
    /// stored review flag stays on; a re-request is still announced.
    #[test]
    fn a_re_requested_review_is_announced_again() {
        let (_dir, store, account) = open_store();
        let snapshot = |store: &Store| -> Vec<WatchedPr> {
            store
                .list_pull_requests_for_account(account)
                .unwrap()
                .iter()
                .map(|pr| WatchedPr::from_pull_request(pr, "ada"))
                .collect()
        };
        let mut asked = pr("R1", "acme", 1, Involvement::REVIEW_REQUESTED);
        asked.pull_request.author_login = "grace".into();
        asked.pull_request.requested_reviewers = vec![RequestedReviewer::bare(Reviewer::User {
            login: "ada".into(),
        })];
        let requested = Fake {
            review: vec![asked],
            ..fake(Vec::new(), Vec::new())
        };
        let mut watcher = Watcher::default();
        sync_account(&store, &requested, account, SyncKind::Full, ts(30)).unwrap();
        assert!(watcher.observe(&snapshot(&store), true, 0).is_empty());
        // After the review the search no longer returns it; the recheck reads
        // no pending reviewers.
        let reviewed = Fake {
            refresh: vec![pr("R1", "acme", 1, Involvement::empty())],
            ..fake(Vec::new(), Vec::new())
        };
        sync_account(&store, &reviewed, account, SyncKind::Full, ts(40)).unwrap();
        assert!(
            row(&store, account, 1)
                .involvement
                .contains(Involvement::REVIEW_REQUESTED)
        );
        assert!(watcher.observe(&snapshot(&store), true, 600_000).is_empty());
        sync_account(&store, &requested, account, SyncKind::Full, ts(50)).unwrap();
        let events = watcher.observe(&snapshot(&store), true, 1_200_000);
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].kind, NotifyKind::ReviewRequested);
        // Still requested on the next sync: no repeat.
        sync_account(&store, &requested, account, SyncKind::Full, ts(60)).unwrap();
        assert!(
            watcher
                .observe(&snapshot(&store), true, 1_800_000)
                .is_empty()
        );
    }

    /// A sync of authored pull requests alone leaves review-only rows as
    /// they are: not rechecked, closed, hidden, nor their mark moved.
    #[test]
    fn an_authored_only_sync_never_touches_review_rows() {
        let (_dir, store, account) = open_store();
        let first = Fake {
            review: vec![pr("R1", "acme", 1, Involvement::REVIEW_REQUESTED)],
            ..fake(vec![pr("M2", "acme", 2, Involvement::AUTHOR)], Vec::new())
        };
        sync_account(&store, &first, account, SyncKind::Full, ts(30)).unwrap();
        let review_mark = settings::sync_mark_at(&store, settings::SYNC_MARK_REVIEWS).unwrap();
        let mut closed = pr("R1", "acme", 1, Involvement::empty());
        closed.pull_request.state = PrState::Closed;
        let second = Fake {
            refresh: vec![closed],
            ..fake(vec![pr("M2", "acme", 2, Involvement::AUTHOR)], Vec::new())
        };
        sync_buckets(
            &store,
            &second,
            account,
            SyncKind::Full,
            ts(40),
            &[BucketPlan::mine()],
            &SyncHint::default(),
            &mut |_| {},
        )
        .unwrap();
        assert!(second.refresh_asked.lock().unwrap().is_empty());
        let r1 = row(&store, account, 1);
        assert_eq!(r1.state, PrState::Open);
        assert!(!r1.hidden);
        assert!(r1.involvement.contains(Involvement::REVIEW_REQUESTED));
        assert_eq!(
            settings::sync_mark_at(&store, settings::SYNC_MARK_REVIEWS).unwrap(),
            review_mark
        );
        assert!(
            second
                .queries
                .lock()
                .unwrap()
                .iter()
                .all(|q| q.bucket == SearchBucket::Mine)
        );
    }

    /// The review window reads the newest hits only; stored rows older than
    /// the window are not taken for vanished, newer ones are.
    #[test]
    fn the_review_window_only_rechecks_rows_inside_it() {
        let (_dir, store, account) = open_store();
        let at = |node: &str, n: u64, mins: i64| {
            let mut item = pr(node, "acme", n, Involvement::REVIEW_REQUESTED);
            item.pull_request.updated_at = ts(mins);
            item
        };
        // Stored earlier: an old one (past the window) and a recent one.
        let first = Fake {
            review: vec![at("OLD", 1, 1), at("GONE", 2, 25)],
            ..fake(Vec::new(), Vec::new())
        };
        sync_account(&store, &first, account, SyncKind::Full, ts(30)).unwrap();
        // Now three matches; the window keeps the two newest. GONE vanished.
        let second = Fake {
            review: vec![at("A", 3, 28), at("B", 4, 20), at("C", 5, 5)],
            ..fake(Vec::new(), Vec::new())
        };
        let report = sync_buckets(
            &store,
            &second,
            account,
            SyncKind::Full,
            ts(40),
            &[BucketPlan::mine(), BucketPlan::reviews(Some(2))],
            &SyncHint::default(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(report.review_total, Some(3));
        assert_eq!(
            *second.refresh_asked.lock().unwrap(),
            vec!["GONE".to_owned()]
        );
        let numbers: Vec<u64> = store
            .list_pull_requests_for_account(account)
            .unwrap()
            .iter()
            .map(|pr| pr.number)
            .collect();
        assert!(numbers.contains(&3) && numbers.contains(&4) && !numbers.contains(&5));
        assert!(!row(&store, account, 1).hidden);
    }

    /// A full sync reconciles: it reads every open row's status again, even
    /// right after a status read and with `updatedAt` unchanged. Otherwise a
    /// status cached by an older build would stay, and the mark would still
    /// move its rollup time to now.
    #[test]
    fn a_full_sync_reads_every_open_row_again() {
        let (_dir, store, account) = open_store();
        let rows = vec![
            pr("M1", "acme", 1, Involvement::AUTHOR),
            pr("M2", "acme", 2, Involvement::AUTHOR),
        ];
        let first = fake(rows.clone(), Vec::new());
        sync_account(&store, &first, account, SyncKind::Full, ts(30)).unwrap();
        let second = fake(rows.clone(), Vec::new());
        sync_account(&store, &second, account, SyncKind::Full, ts(40)).unwrap();
        let mut asked = second.status_asked.lock().unwrap().clone();
        asked.sort();
        assert_eq!(asked, vec!["M1".to_owned(), "M2".to_owned()]);
    }

    /// An incremental pass soon after a status read still skips an unchanged,
    /// settled row; a changed one is read again.
    #[test]
    fn a_fresh_incremental_sync_skips_unchanged_settled_rows() {
        let (_dir, store, account) = open_store();
        let rows = vec![
            pr("M1", "acme", 1, Involvement::AUTHOR),
            pr("M2", "acme", 2, Involvement::AUTHOR),
        ];
        let first = fake(rows.clone(), Vec::new());
        sync_account(&store, &first, account, SyncKind::Full, ts(30)).unwrap();
        let mut moved = rows;
        moved[1].pull_request.updated_at = ts(35);
        let second = fake(moved, Vec::new());
        sync_account(&store, &second, account, SyncKind::Scheduled, ts(40)).unwrap();
        assert_eq!(*second.status_asked.lock().unwrap(), vec!["M2".to_owned()]);
        // Past the rollup interval every open row is read again, search hit or not.
        let third = fake(vec![pr("M1", "acme", 1, Involvement::AUTHOR)], Vec::new());
        sync_account(
            &store,
            &third,
            account,
            SyncKind::Scheduled,
            ts(40 + ROLLUP_EVERY_MINUTES),
        )
        .unwrap();
        let mut asked = third.status_asked.lock().unwrap().clone();
        asked.sort();
        assert_eq!(asked, vec!["M1".to_owned(), "M2".to_owned()]);
    }

    fn red_then_green_rows() -> (Vec<SyncedPullRequest>, FailingCheck) {
        let lint = FailingCheck {
            name: "lint".into(),
            conclusion: FailingConclusion::Cancelled,
            url: Some("https://github.com/acme/widgets/actions/runs/7".into()),
        };
        (vec![pr("M1", "acme", 1, Involvement::AUTHOR)], lint)
    }

    /// A check re-run does not bump the pull request's `updatedAt`. A row that
    /// an older build cached as failing must turn green on the next full sync
    /// even though the last status read was minutes ago.
    #[test]
    fn a_cached_failure_turns_green_on_a_full_sync_with_unchanged_updated_at() {
        let (_dir, store, account) = open_store();
        let (rows, lint) = red_then_green_rows();
        let red = PrStatus {
            failing_checks: Some(vec![lint]),
            ..status("M1", ChecksState::Failure)
        };
        let first = Fake {
            status: vec![red],
            ..fake(rows.clone(), Vec::new())
        };
        sync_account(&store, &first, account, SyncKind::Full, ts(30)).unwrap();
        let id = row(&store, account, 1).id;
        assert_eq!(row(&store, account, 1).checks, ChecksState::Failure);
        assert!(store.failing_checks(id).unwrap().is_some());

        let green = PrStatus {
            failing_checks: Some(Vec::new()),
            ..status("M1", ChecksState::Success)
        };
        let second = Fake {
            status: vec![green],
            ..fake(rows, Vec::new())
        };
        sync_account(&store, &second, account, SyncKind::Full, ts(40)).unwrap();
        assert_eq!(*second.status_asked.lock().unwrap(), vec!["M1".to_owned()]);
        assert_eq!(row(&store, account, 1).checks, ChecksState::Success);
        assert_eq!(store.failing_checks(id).unwrap(), None);
    }

    /// A mark written before [`STATUS_REV`] moved does not vouch for the
    /// statuses it cached: the next ordinary sync reads them all again, with
    /// no manual reset.
    #[test]
    fn a_mark_from_an_older_status_revision_forces_a_status_read() {
        let (_dir, store, account) = open_store();
        let (rows, lint) = red_then_green_rows();
        let red = PrStatus {
            failing_checks: Some(vec![lint]),
            ..status("M1", ChecksState::Failure)
        };
        let first = Fake {
            status: vec![red],
            ..fake(rows.clone(), Vec::new())
        };
        sync_account(&store, &first, account, SyncKind::Full, ts(30)).unwrap();
        let id = row(&store, account, 1).id;

        // What an older build left behind: the same mark, minus the revision.
        let mut mark = settings::sync_mark(&store).unwrap().unwrap();
        mark.scope = mark
            .scope
            .rsplit_once("|status")
            .map(|(old, _)| old.to_owned())
            .unwrap();
        settings::set_sync_mark(&store, &mark).unwrap();

        let green = PrStatus {
            failing_checks: Some(Vec::new()),
            ..status("M1", ChecksState::Success)
        };
        let second = Fake {
            status: vec![green],
            ..fake(rows, Vec::new())
        };
        sync_account(&store, &second, account, SyncKind::Scheduled, ts(40)).unwrap();
        assert_eq!(*second.status_asked.lock().unwrap(), vec!["M1".to_owned()]);
        assert_eq!(row(&store, account, 1).checks, ChecksState::Success);
        assert_eq!(store.failing_checks(id).unwrap(), None);
    }

    /// An on-demand review search adds its terms, stores and checks what it
    /// finds, and changes no mark.
    #[test]
    fn an_on_demand_review_search_stores_hits_without_moving_the_mark() {
        let (_dir, store, account) = open_store();
        let found = Fake {
            review: vec![pr("R9", "acme", 9, Involvement::REVIEW_REQUESTED)],
            ..fake(Vec::new(), Vec::new())
        };
        sync_buckets(
            &store,
            &found,
            account,
            SyncKind::Manual,
            ts(30),
            &[BucketPlan::review_search("widget fix")],
            &SyncHint::default(),
            &mut |_| {},
        )
        .unwrap();
        let queries = found.queries.lock().unwrap().clone();
        assert!(
            queries[0]
                .queries
                .iter()
                .all(|q| q.contains(" widget fix "))
        );
        assert_eq!(*found.status_asked.lock().unwrap(), vec!["R9".to_owned()]);
        assert!(
            row(&store, account, 9)
                .involvement
                .contains(Involvement::REVIEW_REQUESTED)
        );
        assert!(
            settings::sync_mark_at(&store, settings::SYNC_MARK_REVIEWS)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_review_filter_searches_its_qualifiers_and_reports_its_own_total() {
        let (_dir, store, account) = open_store();
        let found = Fake {
            review: vec![pr("R7", "acme", 7, Involvement::REVIEW_REQUESTED)],
            ..fake(Vec::new(), Vec::new())
        };
        let filter = RemoteReviewFilter {
            orgs: vec!["ACME".into()],
            ci: Some(crate::review_filter::CiQualifier::Failure),
            ..Default::default()
        };
        let report = sync_buckets(
            &store,
            &found,
            account,
            SyncKind::Manual,
            ts(30),
            &[BucketPlan::review_filter(filter, 100)],
            &SyncHint::default(),
            &mut |_| {},
        )
        .unwrap();
        let queries = found.queries.lock().unwrap().clone();
        assert!(
            queries[0]
                .queries
                .iter()
                .all(|q| q.contains(" status:failure")
                    && q.contains(" org:acme")
                    && q.contains("review-requested:@me"))
        );
        assert_eq!(report.fetched, 1);
        assert_eq!(report.review_total, Some(1));
        assert!(
            row(&store, account, 7)
                .involvement
                .contains(Involvement::REVIEW_REQUESTED)
        );
        assert!(
            settings::sync_mark_at(&store, settings::SYNC_MARK_REVIEWS)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_review_filter_on_an_untracked_owner_searches_nothing() {
        let (_dir, store, account) = open_store();
        let found = fake(Vec::new(), Vec::new());
        let filter = RemoteReviewFilter {
            orgs: vec!["elsewhere".into()],
            ..Default::default()
        };
        let report = sync_buckets(
            &store,
            &found,
            account,
            SyncKind::Manual,
            ts(30),
            &[BucketPlan::review_filter(filter, 100)],
            &SyncHint::default(),
            &mut |_| {},
        )
        .unwrap();
        assert!(found.queries.lock().unwrap().is_empty());
        assert_eq!(report.review_total, Some(0));
    }

    #[test]
    fn throttle_lets_one_update_through_per_interval() {
        let start = std::time::Instant::now();
        let every = std::time::Duration::from_millis(500);
        let mut throttle = Throttle::new(every);
        assert!(throttle.ready(start));
        assert!(!throttle.ready(start + std::time::Duration::from_millis(10)));
        assert!(!throttle.ready(start + std::time::Duration::from_millis(499)));
        assert!(throttle.ready(start + every));
        assert!(!throttle.ready(start + every + std::time::Duration::from_millis(100)));
        assert!(throttle.ready(start + every * 2));
    }

    #[test]
    fn empty_scope_does_not_fetch() {
        let (_dir, store, account) = open_store();
        settings::set_tracked_orgs(&store, &[]).unwrap();
        let fake = Fake {
            mine: vec![pr("N1", "acme", 1, Involvement::AUTHOR)],
            review: Vec::new(),
            refresh: Vec::new(),
            status: Vec::new(),
            budget: sample_budget(5000, 4000),
            queries: Default::default(),
            status_asked: Default::default(),
            fail_status: false,
            refresh_asked: Default::default(),
        };
        let report = sync_account(&store, &fake, account, SyncKind::Manual, ts(20)).unwrap();
        assert_eq!(report.message, "Choose orgs to track");
        assert!(
            store
                .list_pull_requests_for_account(account)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn client_side_org_filter_keeps_tracked_orgs_and_merges_involvement() {
        let (_dir, store, account) = open_store();
        let mut authored = pr("N1", "acme", 1, Involvement::AUTHOR);
        let mut requested = pr("N1", "acme", 1, Involvement::REVIEW_REQUESTED);
        requested.pull_request.updated_at = ts(12);
        authored.pull_request.updated_at = ts(11);
        let other = pr("N2", "elsewhere", 2, Involvement::AUTHOR);
        let fake = Fake {
            mine: vec![authored, other],
            review: vec![requested],
            refresh: Vec::new(),
            status: Vec::new(),
            budget: sample_budget(5000, 4000),
            queries: Default::default(),
            status_asked: Default::default(),
            fail_status: false,
            refresh_asked: Default::default(),
        };
        let report = sync_account(&store, &fake, account, SyncKind::Manual, ts(30)).unwrap();
        assert_eq!(report.stored, 1);
        let rows = store.list_pull_requests_for_account(account).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].number, 1);
        assert!(rows[0].involvement.contains(Involvement::AUTHOR));
        assert!(rows[0].involvement.contains(Involvement::REVIEW_REQUESTED));
        assert!(
            settings::seen_orgs(&store)
                .unwrap()
                .iter()
                .any(|org| org == "acme")
        );
        assert!(
            settings::seen_orgs(&store)
                .unwrap()
                .iter()
                .any(|org| org == "elsewhere")
        );
    }

    #[test]
    fn disappeared_open_prs_are_refreshed_and_old_closed_prs_hide() {
        let (_dir, store, account) = open_store();
        let live = pr("N1", "acme", 1, Involvement::AUTHOR);
        let mut gone = pr("N9", "acme", 9, Involvement::AUTHOR);
        gone.pull_request.state = PrState::Merged;
        gone.pull_request.updated_at = ts(-(8 * 24 * 60));
        let fake = Fake {
            mine: vec![live.clone()],
            review: Vec::new(),
            refresh: vec![gone],
            status: Vec::new(),
            budget: sample_budget(5000, 4000),
            queries: Default::default(),
            status_asked: Default::default(),
            fail_status: false,
            refresh_asked: Default::default(),
        };
        sync_account(&store, &fake, account, SyncKind::Manual, ts(30)).unwrap();
        // Seed an open row that search no longer returns, then sync again.
        let repo_id = store.list_repositories(account).unwrap()[0].id;
        let mut missing = live.pull_request.clone();
        missing.remote.id = "N9".into();
        missing.number = 9;
        missing.remote.account = account;
        store.upsert_pull_request(repo_id, missing).unwrap();

        let report = sync_account(&store, &fake, account, SyncKind::Full, ts(30)).unwrap();
        assert_eq!(report.refreshed, 1);
        let rows = store.list_pull_requests_for_account(account).unwrap();
        let closed = rows.iter().find(|row| row.number == 9).unwrap();
        assert_eq!(closed.state, PrState::Merged);
        assert!(closed.hidden);
        let open = rows.iter().find(|row| row.number == 1).unwrap();
        assert!(!open.hidden);
    }

    #[test]
    fn a_pr_merged_since_the_last_sync_leaves_the_open_list_and_closes_its_request() {
        let (_dir, store, account) = open_store();
        let live = pr("N1", "acme", 1, Involvement::AUTHOR);
        let merged_pr = pr("N2", "acme", 2, Involvement::AUTHOR);
        let first = Fake {
            mine: vec![live.clone(), merged_pr.clone()],
            review: Vec::new(),
            refresh: Vec::new(),
            status: Vec::new(),
            budget: sample_budget(5000, 4000),
            queries: Default::default(),
            status_asked: Default::default(),
            fail_status: false,
            refresh_asked: Default::default(),
        };
        sync_account(&store, &first, account, SyncKind::Manual, ts(20)).unwrap();
        let stored = store.list_pull_requests_for_account(account).unwrap();
        let tracked = stored.iter().find(|row| row.number == 2).unwrap();
        assert_eq!(tracked.state, PrState::Open);
        let request = store
            .insert_review_request(crate::domain::ReviewRequest {
                team_id: None,
                id: crate::domain::ReviewRequestId(0),
                pr: tracked.id,
                root: ProviderRef {
                    account,
                    id: "1700000001.000100".into(),
                },
                workspace: "acme".into(),
                channel_id: "C0123456789".into(),
                channel_name: "reviews".into(),
                root_ts: "1700000001.000100".into(),
                permalink: None,
                requested_at: ts(20),
                last_bumped_at: None,
                bump_count: 0,
                status: RequestStatus::Active,
                closed_at: None,
                source: crate::domain::RequestSource::App,
            })
            .unwrap();

        // Merged an hour later: `is:open` search drops it, the nodes refresh
        // returns its final state.
        let mut done = merged_pr;
        done.pull_request.state = PrState::Merged;
        done.pull_request.updated_at = ts(60);
        let second = Fake {
            mine: vec![live],
            review: Vec::new(),
            refresh: vec![done],
            status: Vec::new(),
            budget: sample_budget(5000, 4000),
            queries: Default::default(),
            status_asked: Default::default(),
            fail_status: false,
            refresh_asked: Default::default(),
        };
        let report = sync_account(&store, &second, account, SyncKind::Full, ts(70)).unwrap();
        assert_eq!(report.refreshed, 1);
        let rows = store.list_pull_requests_for_account(account).unwrap();
        let gone = rows.iter().find(|row| row.number == 2).unwrap();
        assert_eq!(gone.state, PrState::Merged);
        // Within keep_closed_days the row is kept (the Archived filter shows it),
        // but it is no longer open.
        assert!(!gone.hidden);
        let open: Vec<u64> = rows
            .iter()
            .filter(|row| row.state == PrState::Open && !row.hidden)
            .map(|row| row.number)
            .collect();
        assert_eq!(open, vec![1]);
        let closed = store.get_review_request(request.id).unwrap().unwrap();
        assert_eq!(closed.status, RequestStatus::Closed(CloseReason::PrMerged));
    }

    #[test]
    fn scheduled_poll_pauses_under_ten_percent_and_manual_does_not() {
        let budget = sample_budget(1000, 50);
        assert!(scheduled_poll_paused(&budget, ts(1)));
        assert!(!scheduled_poll_paused(&sample_budget(1000, 100), ts(1)));
        // Past the reset the low reading is stale; only a sync can refresh it.
        assert_eq!(resume_at(&budget, ts(1)), Some(ts(90)));
        assert!(!scheduled_poll_paused(&budget, ts(91)));
        let (_dir, store, account) = open_store();
        settings::set_rate_budget(&store, &budget).unwrap();
        let fake = Fake {
            mine: vec![pr("N1", "acme", 1, Involvement::AUTHOR)],
            review: Vec::new(),
            refresh: Vec::new(),
            status: Vec::new(),
            budget: budget.clone(),
            queries: Default::default(),
            status_asked: Default::default(),
            fail_status: false,
            refresh_asked: Default::default(),
        };
        let paused = sync_account(&store, &fake, account, SyncKind::Scheduled, ts(30)).unwrap();
        assert!(paused.paused);
        assert!(
            store
                .list_pull_requests_for_account(account)
                .unwrap()
                .is_empty()
        );
        let manual = sync_account(&store, &fake, account, SyncKind::Manual, ts(30)).unwrap();
        assert!(!manual.paused);
        assert_eq!(manual.stored, 1);
        // The stored reading is still the low one, but its window is over.
        let resumed = sync_account(&store, &fake, account, SyncKind::Scheduled, ts(120)).unwrap();
        assert!(!resumed.paused);
    }

    #[test]
    fn personal_repos_are_opt_in() {
        let scope = TrackedScope {
            orgs: vec!["acme".into()],
            include_personal: false,
            viewer_login: "ada".into(),
        };
        assert!(in_scope("acme", &scope));
        assert!(!in_scope("ada", &scope));
        let mut personal = scope.clone();
        personal.include_personal = true;
        assert!(in_scope("Ada", &personal));
        assert!(scope_is_empty(&TrackedScope {
            orgs: Vec::new(),
            include_personal: false,
            viewer_login: "ada".into(),
        }));
    }

    fn scope(orgs: &[&str], personal: bool) -> TrackedScope {
        TrackedScope {
            orgs: orgs.iter().map(|org| (*org).to_owned()).collect(),
            include_personal: personal,
            viewer_login: "ada".into(),
        }
    }

    #[test]
    fn searches_are_scoped_to_the_tracked_orgs() {
        assert_eq!(
            search_queries(SearchBucket::Mine, &scope(&["acme", "acme-labs"], false)),
            vec![format!("{MINE_QUERY} org:acme org:acme-labs")]
        );
        assert_eq!(
            search_queries(SearchBucket::ReviewRequested, &scope(&["acme"], true)),
            vec![format!("{REVIEW_QUERY} org:acme user:ada")]
        );
        assert_eq!(
            search_queries(SearchBucket::Mine, &scope(&[], true)),
            vec![format!("{MINE_QUERY} user:ada")]
        );
        assert!(search_queries(SearchBucket::Mine, &scope(&[], false)).is_empty());
    }

    #[test]
    fn long_org_lists_spill_into_more_searches_under_the_length_cap() {
        let orgs: Vec<String> = (0..40).map(|n| format!("acme-team-{n:02}")).collect();
        let names: Vec<&str> = orgs.iter().map(String::as_str).collect();
        let queries = search_queries(SearchBucket::ReviewRequested, &scope(&names, true));
        assert!(queries.len() > 1, "{queries:?}");
        for query in &queries {
            assert!(query.len() <= SEARCH_QUERY_MAX, "{} chars", query.len());
            assert!(query.starts_with(REVIEW_QUERY));
        }
        let joined = queries.join(" ");
        for org in &orgs {
            assert_eq!(
                joined.matches(&format!(" org:{org} ")).count()
                    + usize::from(joined.ends_with(&format!(" org:{org}"))),
                1,
                "{org}"
            );
        }
        assert_eq!(joined.matches(" user:ada").count(), 1);
    }

    #[test]
    fn odd_or_repeated_org_names_never_reach_the_search_string() {
        let queries = search_queries(
            SearchBucket::Mine,
            &scope(&["acme", "ACME", "bad name", "x\"y", ""], false),
        );
        assert_eq!(queries, vec![format!("{MINE_QUERY} org:acme")]);
    }

    #[test]
    fn repository_filters_are_repeated_on_every_owner_query() {
        let filter = RemoteReviewFilter {
            repos: vec![
                "acme-labs/Widgets".into(),
                "acme/widgets".into(),
                "not a repo".into(),
            ],
            ..Default::default()
        };
        let queries = on_demand_queries(
            SearchBucket::ReviewRequested,
            &scope(&["acme", "acme-labs"], false),
            Some(&filter),
            None,
        );
        assert_eq!(queries.len(), 1);
        let query = &queries[0];
        assert!(query.contains(" org:acme "));
        assert!(query.contains(" org:acme-labs"));
        assert!(query.contains(" repo:acme/widgets"));
        assert!(query.contains(" repo:acme-labs/widgets"));
        assert!(!query.contains("not a repo"));
        assert!(query.len() <= SEARCH_QUERY_MAX);
    }

    #[test]
    fn repository_terms_split_beside_a_long_stem_and_a_term_that_cannot_fit_is_dropped() {
        let stem = "x".repeat(240);
        let packed = pack_repo_terms(
            std::slice::from_ref(&stem),
            &["repo:acme/one".into(), "repo:acme/two".into()],
        );
        assert!(packed.len() >= 2);
        assert!(packed.iter().all(|query| query.len() <= SEARCH_QUERY_MAX));
        assert!(packed.iter().all(|query| query.starts_with(&stem)));
        assert!(packed.iter().any(|query| query.contains("repo:acme/one")));
        assert!(packed.iter().any(|query| query.contains("repo:acme/two")));

        let tight = "y".repeat(245);
        let long = format!("repo:{}", "a".repeat(20));
        let kept = pack_repo_terms(std::slice::from_ref(&tight), &[long, "repo:a/b".into()]);
        assert_eq!(kept.len(), 1);
        assert!(kept[0].contains("repo:a/b"));
        assert!(!kept[0].contains(&"a".repeat(20)));

        let full = "z".repeat(250);
        assert_eq!(
            pack_repo_terms(
                std::slice::from_ref(&full),
                &["repo:acme/widgets-extra".into()]
            ),
            vec![full]
        );
    }

    fn status(id: &str, checks: ChecksState) -> PrStatus {
        PrStatus {
            remote_id: id.into(),
            state: None,
            updated_at: None,
            review_decision: Some(crate::domain::ReviewDecision::Approved),
            checks,
            mergeable: Mergeable::Conflicting,
            merge_state: MergeStateStatus::Dirty,
            unresolved_threads: 2,
            total_threads: 5,
            last_commit_at: Some(ts(15)),
            merge_queue: None,
            failing_checks: None,
            review_clock: None,
        }
    }

    #[test]
    fn sync_sends_scoped_searches_and_reads_status_only_for_kept_prs() {
        let (_dir, store, account) = open_store();
        let fake = Fake {
            mine: vec![
                pr("N1", "acme", 1, Involvement::AUTHOR),
                pr("N2", "elsewhere", 2, Involvement::AUTHOR),
            ],
            review: Vec::new(),
            refresh: Vec::new(),
            status: vec![status("N1", ChecksState::Failure)],
            budget: sample_budget(5000, 4000),
            queries: Default::default(),
            status_asked: Default::default(),
            fail_status: false,
            refresh_asked: Default::default(),
        };
        sync_account(&store, &fake, account, SyncKind::Manual, ts(30)).unwrap();
        let sent: Vec<Vec<String>> = fake
            .queries
            .lock()
            .unwrap()
            .iter()
            .map(|query| query.queries.clone())
            .collect();
        assert_eq!(
            sent,
            vec![
                vec![format!("{MINE_QUERY} org:acme")],
                vec![format!("{REVIEW_QUERY} org:acme")],
            ]
        );
        assert_eq!(*fake.status_asked.lock().unwrap(), vec!["N1".to_owned()]);
        let rows = store.list_pull_requests_for_account(account).unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.checks, ChecksState::Failure);
        assert_eq!(row.mergeable, Mergeable::Conflicting);
        assert_eq!(row.merge_state, MergeStateStatus::Dirty);
        assert_eq!((row.unresolved_threads, row.total_threads), (2, 5));
        assert_eq!(row.last_activity_at, ts(15));
    }

    #[test]
    fn a_pr_without_a_status_answer_keeps_its_stored_status() {
        let (_dir, store, account) = open_store();
        let mut first = Fake {
            mine: vec![pr("N1", "acme", 1, Involvement::AUTHOR)],
            review: Vec::new(),
            refresh: Vec::new(),
            status: vec![status("N1", ChecksState::Pending)],
            budget: sample_budget(5000, 4000),
            queries: Default::default(),
            status_asked: Default::default(),
            fail_status: false,
            refresh_asked: Default::default(),
        };
        sync_account(&store, &first, account, SyncKind::Manual, ts(30)).unwrap();
        first.status.clear();
        sync_account(&store, &first, account, SyncKind::Manual, ts(40)).unwrap();
        let row = &store.list_pull_requests_for_account(account).unwrap()[0];
        assert_eq!(row.checks, ChecksState::Pending);
        assert_eq!(row.merge_state, MergeStateStatus::Dirty);
        assert_eq!(row.unresolved_threads, 2);
    }

    #[test]
    fn status_caches_failing_check_names_and_a_green_rollup_clears_them() {
        let lint = FailingCheck {
            name: "lint".into(),
            conclusion: FailingConclusion::TimedOut,
            url: Some("https://github.com/acme/widgets/actions/runs/7".into()),
        };
        let (_dir, store, account) = open_store();
        let mut red = status("N1", ChecksState::Failure);
        red.failing_checks = Some(vec![lint.clone()]);
        sync_account(
            &store,
            &fake(vec![pr("N1", "acme", 1, Involvement::AUTHOR)], vec![red]),
            account,
            SyncKind::Manual,
            ts(30),
        )
        .unwrap();
        let id = row(&store, account, 1).id;
        assert_eq!(
            store.failing_checks(id).unwrap().as_deref(),
            Some(std::slice::from_ref(&lint))
        );

        // A newer document whose rollup is green clears the names.
        let mut green_pr = pr("N1", "acme", 1, Involvement::AUTHOR);
        green_pr.pull_request.updated_at = ts(20);
        let mut green = status("N1", ChecksState::Success);
        green.updated_at = Some(ts(20));
        green.failing_checks = Some(Vec::new());
        sync_account(
            &store,
            &fake(vec![green_pr], vec![green]),
            account,
            SyncKind::Full,
            ts(40),
        )
        .unwrap();
        assert_eq!(store.failing_checks(id).unwrap(), None);

        // A failing rollup that did not include contexts leaves the cache alone.
        store
            .set_failing_checks(id, std::slice::from_ref(&lint))
            .unwrap();
        let mut again = pr("N1", "acme", 1, Involvement::AUTHOR);
        again.pull_request.updated_at = ts(25);
        let mut bare = status("N1", ChecksState::Failure);
        bare.updated_at = Some(ts(25));
        assert!(bare.failing_checks.is_none());
        sync_account(
            &store,
            &fake(vec![again], vec![bare]),
            account,
            SyncKind::Full,
            ts(50),
        )
        .unwrap();
        assert_eq!(
            store.failing_checks(id).unwrap().as_deref(),
            Some(std::slice::from_ref(&lint))
        );
    }

    #[test]
    fn a_later_status_read_replaces_failing_names_when_nothing_else_changed() {
        let lint = FailingCheck {
            name: "lint".into(),
            conclusion: FailingConclusion::Failure,
            url: Some("https://github.com/acme/widgets/actions/runs/8".into()),
        };
        let typecheck = FailingCheck {
            name: "typecheck".into(),
            conclusion: FailingConclusion::Cancelled,
            url: None,
        };
        let (_dir, store, account) = open_store();
        let mut first = status("N1", ChecksState::Pending);
        first.failing_checks = Some(vec![lint]);
        sync_account(
            &store,
            &fake(vec![pr("N1", "acme", 1, Involvement::AUTHOR)], vec![first]),
            account,
            SyncKind::Manual,
            ts(30),
        )
        .unwrap();
        let mut second = status("N1", ChecksState::Pending);
        second.failing_checks = Some(vec![typecheck.clone()]);
        sync_account(
            &store,
            &fake(vec![pr("N1", "acme", 1, Involvement::AUTHOR)], vec![second]),
            account,
            SyncKind::Manual,
            ts(40),
        )
        .unwrap();
        let id = row(&store, account, 1).id;
        assert_eq!(
            store.failing_checks(id).unwrap().as_deref(),
            Some(std::slice::from_ref(&typecheck))
        );
    }

    #[test]
    fn untracked_open_rows_are_not_refreshed() {
        let (_dir, store, account) = open_store();
        let live = pr("N1", "acme", 1, Involvement::AUTHOR);
        let fake = Fake {
            mine: vec![live.clone()],
            review: Vec::new(),
            refresh: Vec::new(),
            status: Vec::new(),
            budget: sample_budget(5000, 4000),
            queries: Default::default(),
            status_asked: Default::default(),
            fail_status: false,
            refresh_asked: Default::default(),
        };
        sync_account(&store, &fake, account, SyncKind::Manual, ts(30)).unwrap();
        let repo = store
            .upsert_repository(Repository {
                id: 0,
                account_id: account,
                owner: "elsewhere".into(),
                name: "widgets".into(),
                node_id: None,
                default_branch: None,
                archived: false,
            })
            .unwrap();
        let mut stale = live.pull_request.clone();
        stale.remote.id = "N7".into();
        stale.remote.account = account;
        stale.number = 7;
        stale.repo.owner = "elsewhere".into();
        store.upsert_pull_request(repo.id, stale).unwrap();
        let report = sync_account(&store, &fake, account, SyncKind::Manual, ts(40)).unwrap();
        assert_eq!(report.refreshed, 0);
        let rows = store.list_pull_requests_for_account(account).unwrap();
        assert!(rows.iter().find(|row| row.number == 7).unwrap().hidden);
    }

    fn fake(mine: Vec<SyncedPullRequest>, status: Vec<PrStatus>) -> Fake {
        Fake {
            mine,
            review: Vec::new(),
            refresh: Vec::new(),
            status,
            budget: sample_budget(5000, 4000),
            queries: Default::default(),
            status_asked: Default::default(),
            fail_status: false,
            refresh_asked: Default::default(),
        }
    }

    fn live_status(id: &str, checks: ChecksState, updated_at: DateTime<Utc>) -> PrStatus {
        PrStatus {
            state: Some(PrState::Open),
            updated_at: Some(updated_at),
            mergeable: Mergeable::Mergeable,
            merge_state: MergeStateStatus::Clean,
            review_decision: None,
            unresolved_threads: 0,
            total_threads: 0,
            last_commit_at: None,
            ..status(id, checks)
        }
    }

    fn row(store: &Store, account: AccountId, number: u64) -> PullRequest {
        store
            .list_pull_requests_for_account(account)
            .unwrap()
            .into_iter()
            .find(|pr| pr.number == number)
            .unwrap()
    }

    #[test]
    fn plan_picks_full_for_each_trigger_and_incremental_otherwise() {
        let key = "ada|false|acme";
        let mark = SyncMark {
            scope: key.into(),
            updated_at: ts(10),
            full_at: ts(0),
            rollup_at: ts(0),
        };
        assert_eq!(
            plan_sync(SyncKind::Full, Some(&mark), key, ts(1)),
            SyncPlan::Full(FullReason::Requested)
        );
        assert_eq!(
            plan_sync(SyncKind::Manual, None, key, ts(1)),
            SyncPlan::Full(FullReason::NoMark)
        );
        assert_eq!(
            plan_sync(
                SyncKind::Scheduled,
                Some(&mark),
                "ada|false|acme,beta",
                ts(1)
            ),
            SyncPlan::Full(FullReason::ScopeChanged)
        );
        assert_eq!(
            plan_sync(
                SyncKind::Scheduled,
                Some(&mark),
                key,
                ts(FULL_EVERY_HOURS * 60)
            ),
            SyncPlan::Full(FullReason::StaleMark)
        );
        assert_eq!(
            plan_sync(SyncKind::Manual, Some(&mark), key, ts(1)),
            SyncPlan::Incremental {
                since: ts(10 - MARK_OVERLAP_MINUTES),
                rollup: false
            }
        );
        assert_eq!(
            plan_sync(
                SyncKind::Scheduled,
                Some(&mark),
                key,
                ts(ROLLUP_EVERY_MINUTES)
            ),
            SyncPlan::Incremental {
                since: ts(10 - MARK_OVERLAP_MINUTES),
                rollup: true
            }
        );
    }

    #[test]
    fn scope_key_ignores_org_order_and_case() {
        let a = scope(&["Acme", "beta"], false);
        let b = scope(&["beta", "acme", "ACME"], false);
        assert_eq!(scope_key(&a), scope_key(&b));
        assert_ne!(scope_key(&a), scope_key(&scope(&["acme", "beta"], true)));
    }

    #[test]
    fn incremental_search_drops_is_open_and_carries_the_overlap() {
        let (_dir, store, account) = open_store();
        let mut newest = pr("N2", "acme", 2, Involvement::AUTHOR);
        newest.pull_request.updated_at = ts(25);
        let first = fake(
            vec![pr("N1", "acme", 1, Involvement::AUTHOR), newest],
            Vec::new(),
        );
        let report = sync_account(&store, &first, account, SyncKind::Full, ts(30)).unwrap();
        assert!(report.full);
        let mark = settings::sync_mark(&store).unwrap().unwrap();
        assert_eq!(mark.updated_at, ts(25));
        assert_eq!(mark.full_at, ts(30));

        let second = fake(Vec::new(), Vec::new());
        let report = sync_account(&store, &second, account, SyncKind::Scheduled, ts(40)).unwrap();
        assert!(!report.full);
        assert_eq!(report.message, "0 updated");
        let queries: Vec<String> = second
            .queries
            .lock()
            .unwrap()
            .iter()
            .flat_map(|query| query.queries.clone())
            .collect();
        assert_eq!(
            queries,
            vec![
                "is:pr author:@me archived:false sort:updated-desc \
                 updated:>=2023-11-14T22:33:20Z org:acme"
                    .to_owned(),
                "is:pr review-requested:@me archived:false sort:updated-desc \
                 updated:>=2023-11-14T22:38:20Z org:acme"
                    .to_owned(),
            ]
        );
        // ts(25) minus the 5-minute overlap.
        assert_eq!(
            ts(25 - MARK_OVERLAP_MINUTES)
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string(),
            "2023-11-14T22:33:20Z"
        );
        // Nothing moving, no rollup due: no status read at all.
        assert!(second.status_asked.lock().unwrap().is_empty());
    }

    #[test]
    fn incremental_queries_respect_the_length_cap() {
        let orgs: Vec<String> = (0..40).map(|n| format!("org-number-{n}")).collect();
        let names: Vec<&str> = orgs.iter().map(String::as_str).collect();
        let queries = incremental_queries(SearchBucket::Mine, &scope(&names, false), ts(0));
        assert!(queries.len() > 1);
        assert!(queries.iter().all(|query| query.len() <= SEARCH_QUERY_MAX));
        assert!(queries.iter().all(|query| query.contains(" updated:>=")));
        assert!(queries.iter().all(|query| !query.contains("is:open")));
    }

    #[test]
    fn an_incremental_hit_that_merged_moves_to_closed_without_a_refresh() {
        let (_dir, store, account) = open_store();
        let first = fake(
            vec![
                pr("N1", "acme", 1, Involvement::AUTHOR),
                pr("N2", "acme", 2, Involvement::AUTHOR),
            ],
            Vec::new(),
        );
        sync_account(&store, &first, account, SyncKind::Full, ts(30)).unwrap();

        let mut merged = pr("N2", "acme", 2, Involvement::AUTHOR);
        merged.pull_request.state = PrState::Merged;
        merged.pull_request.updated_at = ts(35);
        // An old closed pull request with a fresh comment: never stored, so
        // the incremental search must not add it.
        let mut stranger = pr("N3", "acme", 3, Involvement::AUTHOR);
        stranger.pull_request.state = PrState::Closed;
        stranger.pull_request.updated_at = ts(36);
        let second = fake(vec![merged, stranger], Vec::new());
        let report = sync_account(&store, &second, account, SyncKind::Manual, ts(40)).unwrap();
        assert!(!report.full);
        assert_eq!(report.updated, 1);
        assert_eq!(report.refreshed, 0);
        assert!(second.refresh_asked.lock().unwrap().is_empty());
        assert_eq!(row(&store, account, 2).state, PrState::Merged);
        assert_eq!(row(&store, account, 1).state, PrState::Open);
        assert!(
            store
                .list_pull_requests_for_account(account)
                .unwrap()
                .iter()
                .all(|pr| pr.number != 3)
        );
        assert_eq!(
            settings::sync_mark(&store).unwrap().unwrap().updated_at,
            ts(35)
        );
    }

    #[test]
    fn a_rollup_only_change_lands_without_a_search_hit() {
        let (_dir, store, account) = open_store();
        let mut pending = pr("N1", "acme", 1, Involvement::AUTHOR);
        pending.pull_request.checks = ChecksState::Pending;
        let settled = pr("N2", "acme", 2, Involvement::AUTHOR);
        let first = fake(vec![pending, settled], Vec::new());
        sync_account(&store, &first, account, SyncKind::Full, ts(30)).unwrap();

        // CI finished: updatedAt does not move, so search returns nothing.
        let second = fake(
            Vec::new(),
            vec![live_status("N1", ChecksState::Success, ts(10))],
        );
        let report = sync_account(&store, &second, account, SyncKind::Scheduled, ts(40)).unwrap();
        assert_eq!(report.updated, 1);
        assert_eq!(report.refreshed, 0);
        // Only the moving row is read; the settled one waits for the rollup.
        assert_eq!(*second.status_asked.lock().unwrap(), vec!["N1".to_owned()]);
        assert_eq!(row(&store, account, 1).checks, ChecksState::Success);
        assert_eq!(row(&store, account, 1).synced_at, ts(40));
        assert_eq!(row(&store, account, 2).synced_at, ts(30));

        // The periodic rollup reads every open row.
        let third = fake(
            Vec::new(),
            vec![
                live_status("N1", ChecksState::Success, ts(10)),
                live_status("N2", ChecksState::Failure, ts(10)),
            ],
        );
        let report = sync_account(
            &store,
            &third,
            account,
            SyncKind::Scheduled,
            ts(30 + ROLLUP_EVERY_MINUTES),
        )
        .unwrap();
        assert_eq!(report.updated, 1);
        let mut asked = third.status_asked.lock().unwrap().clone();
        asked.sort();
        assert_eq!(asked, vec!["N1".to_owned(), "N2".to_owned()]);
        assert_eq!(row(&store, account, 2).checks, ChecksState::Failure);
        assert_eq!(
            settings::sync_mark(&store).unwrap().unwrap().rollup_at,
            ts(30 + ROLLUP_EVERY_MINUTES)
        );
    }

    #[test]
    fn a_volatile_row_that_finished_or_changed_is_refreshed_in_full() {
        let (_dir, store, account) = open_store();
        let mut pending = pr("N1", "acme", 1, Involvement::AUTHOR);
        pending.pull_request.checks = ChecksState::Pending;
        let mut unknown = pr("N2", "acme", 2, Involvement::REVIEW_REQUESTED);
        unknown.pull_request.mergeable = Mergeable::Unknown;
        let first = fake(vec![pending], Vec::new());
        let first = Fake {
            review: vec![unknown],
            ..first
        };
        sync_account(&store, &first, account, SyncKind::Full, ts(30)).unwrap();

        // N1 merged; N2 left the review-requested view after a review, so no
        // search finds it, but its updatedAt moved.
        let mut merged = pr("N1", "acme", 1, Involvement::empty());
        merged.pull_request.state = PrState::Merged;
        merged.pull_request.updated_at = ts(12);
        let mut reviewed = pr("N2", "acme", 2, Involvement::empty());
        reviewed.pull_request.title = "PR 2, reworked".into();
        reviewed.pull_request.updated_at = ts(14);
        let second = Fake {
            refresh: vec![merged, reviewed],
            ..fake(
                Vec::new(),
                vec![
                    PrStatus {
                        state: Some(PrState::Merged),
                        ..live_status("N1", ChecksState::Success, ts(12))
                    },
                    live_status("N2", ChecksState::Success, ts(14)),
                ],
            )
        };
        let report = sync_account(&store, &second, account, SyncKind::Scheduled, ts(40)).unwrap();
        assert_eq!(report.refreshed, 2);
        assert_eq!(report.updated, 2);
        assert_eq!(row(&store, account, 1).state, PrState::Merged);
        let n2 = row(&store, account, 2);
        assert_eq!(n2.title, "PR 2, reworked");
        // Involvement is kept from the stored row, like a full refresh.
        assert!(n2.involvement.contains(Involvement::REVIEW_REQUESTED));
        // Each bucket moves its own mark.
        assert_eq!(
            settings::sync_mark(&store).unwrap().unwrap().updated_at,
            ts(12)
        );
        assert_eq!(
            settings::sync_mark_at(&store, settings::SYNC_MARK_REVIEWS)
                .unwrap()
                .unwrap()
                .updated_at,
            ts(14)
        );
    }

    #[test]
    fn unchanged_rows_are_not_rewritten_or_reported() {
        let (_dir, store, account) = open_store();
        let rows: Vec<_> = (1..=100)
            .map(|n| pr(&format!("N{n}"), "acme", n, Involvement::AUTHOR))
            .collect();
        let first = fake(rows.clone(), Vec::new());
        let report = sync_account(&store, &first, account, SyncKind::Full, ts(30)).unwrap();
        assert_eq!(report.updated, 100);

        // A full reconcile that finds the same 100 rows writes none of them.
        let again = fake(rows.clone(), Vec::new());
        let report = sync_account(&store, &again, account, SyncKind::Full, ts(40)).unwrap();
        assert_eq!(report.updated, 0);
        assert!(
            store
                .list_pull_requests_for_account(account)
                .unwrap()
                .iter()
                .all(|pr| pr.synced_at == ts(30))
        );

        // The overlap returns the newest rows again; still nothing written.
        let overlap = fake(rows[..3].to_vec(), Vec::new());
        let mut updates = Vec::new();
        let report = sync_account_with_progress(
            &store,
            &overlap,
            account,
            SyncKind::Manual,
            ts(50),
            &mut |progress| updates.push(progress.updated),
        )
        .unwrap();
        assert!(!report.full);
        assert_eq!(report.updated, 0);
        assert!(updates.iter().all(|&count| count == 0));
        assert!(
            store
                .list_pull_requests_for_account(account)
                .unwrap()
                .iter()
                .all(|pr| pr.synced_at == ts(30))
        );
    }

    #[test]
    fn changing_the_tracked_orgs_forces_a_full_reconcile() {
        let (_dir, store, account) = open_store();
        let first = fake(vec![pr("N1", "acme", 1, Involvement::AUTHOR)], Vec::new());
        sync_account(&store, &first, account, SyncKind::Full, ts(30)).unwrap();
        settings::set_tracked_orgs(&store, &["acme".into(), "beta".into()]).unwrap();
        let second = fake(vec![pr("N1", "acme", 1, Involvement::AUTHOR)], Vec::new());
        let report = sync_account(&store, &second, account, SyncKind::Scheduled, ts(40)).unwrap();
        assert!(report.full);
        assert!(
            second
                .queries
                .lock()
                .unwrap()
                .iter()
                .all(|query| query.queries.iter().all(|q| q.contains("is:open")))
        );
        // The next pass is incremental again.
        let third = fake(Vec::new(), Vec::new());
        assert!(
            !sync_account(&store, &third, account, SyncKind::Scheduled, ts(50))
                .unwrap()
                .full
        );
    }

    #[test]
    fn a_stale_mark_forces_a_full_reconcile() {
        let (_dir, store, account) = open_store();
        let first = fake(vec![pr("N1", "acme", 1, Involvement::AUTHOR)], Vec::new());
        sync_account(&store, &first, account, SyncKind::Full, ts(30)).unwrap();
        let later = ts(30 + FULL_EVERY_HOURS * 60);
        let second = fake(vec![pr("N1", "acme", 1, Involvement::AUTHOR)], Vec::new());
        let report = sync_account(&store, &second, account, SyncKind::Scheduled, later).unwrap();
        assert!(report.full);
        assert_eq!(settings::sync_mark(&store).unwrap().unwrap().full_at, later);
    }

    #[test]
    fn a_missing_mark_forces_a_full_reconcile() {
        let (_dir, store, account) = open_store();
        let first = fake(vec![pr("N1", "acme", 1, Involvement::AUTHOR)], Vec::new());
        let report = sync_account(&store, &first, account, SyncKind::Manual, ts(30)).unwrap();
        assert!(report.full);
        assert_eq!(report.message, "1 pull requests");
    }

    #[test]
    fn the_mark_moves_only_after_a_pass_that_succeeded() {
        let (_dir, store, account) = open_store();
        // A first pass that fails leaves no mark.
        let failing = Fake {
            fail_status: true,
            ..fake(vec![pr("N1", "acme", 1, Involvement::AUTHOR)], Vec::new())
        };
        assert!(sync_account(&store, &failing, account, SyncKind::Full, ts(20)).is_err());
        assert_eq!(settings::sync_mark(&store).unwrap(), None);

        let first = fake(vec![pr("N1", "acme", 1, Involvement::AUTHOR)], Vec::new());
        sync_account(&store, &first, account, SyncKind::Full, ts(30)).unwrap();
        let before = settings::sync_mark(&store).unwrap().unwrap();

        let mut newer = pr("N2", "acme", 2, Involvement::AUTHOR);
        newer.pull_request.updated_at = ts(38);
        let failing = Fake {
            fail_status: true,
            ..fake(vec![newer.clone()], Vec::new())
        };
        assert!(sync_account(&store, &failing, account, SyncKind::Manual, ts(40)).is_err());
        assert_eq!(settings::sync_mark(&store).unwrap().unwrap(), before);

        // The retry searches from the old mark and finds the same row.
        let retry = fake(vec![newer], Vec::new());
        sync_account(&store, &retry, account, SyncKind::Manual, ts(41)).unwrap();
        assert!(
            retry.queries.lock().unwrap()[0].queries[0].contains(&format!(
                "updated:>={}",
                (before.updated_at - Duration::minutes(MARK_OVERLAP_MINUTES))
                    .format("%Y-%m-%dT%H:%M:%SZ")
            ))
        );
        let after = settings::sync_mark(&store).unwrap().unwrap();
        assert_eq!(after.updated_at, ts(38));
        assert_eq!(after.full_at, before.full_at);
    }

    #[test]
    fn the_view_on_screen_is_fetched_and_checked_first() {
        let (_dir, store, account) = open_store();
        let orgs: Vec<String> = (0..40).map(|n| format!("acme-team-{n:02}")).collect();
        settings::set_tracked_orgs(&store, &orgs).unwrap();
        let names: Vec<&str> = orgs.iter().map(String::as_str).collect();
        let plain = search_queries(SearchBucket::Mine, &scope(&names, false));
        assert!(plain.len() > 1, "{plain:?}");
        assert!(
            !plain[0].contains("org:acme-team-39"),
            "the last org is not already first: {}",
            plain[0]
        );
        let mine = vec![
            pr("COLD", "acme-team-00", 1, Involvement::AUTHOR),
            pr("HOT", "acme-team-39", 2, Involvement::AUTHOR),
        ];
        let fake = fake(mine, Vec::new());
        let hint = SyncHint {
            view_key: "project:1".into(),
            query: String::new(),
            remote_ids: vec!["HOT".into()],
            repos: vec!["acme-team-39/widgets".into()],
            lead: Some(SearchBucket::Mine),
        };
        sync_buckets(
            &store,
            &fake,
            account,
            SyncKind::Full,
            ts(30),
            &[BucketPlan::mine()],
            &hint,
            &mut |_| {},
        )
        .unwrap();
        let queries = fake.queries.lock().unwrap();
        assert_eq!(queries.len(), 1, "a hint adds no search");
        assert!(
            queries[0].queries[0].contains("org:acme-team-39"),
            "visible org first: {:?}",
            queries[0].queries
        );
        assert!(
            !queries[0].queries[0].contains("org:acme-team-00"),
            "the cold chunk stays later: {}",
            queries[0].queries[0]
        );
        let asked = fake.status_asked.lock().unwrap();
        assert_eq!(asked.first().map(String::as_str), Some("HOT"));
        assert_eq!(asked.get(1).map(String::as_str), Some("COLD"));
    }

    #[test]
    fn a_review_view_runs_that_bucket_before_authored_pull_requests() {
        let (_dir, store, account) = open_store();
        let fake = Fake {
            review: vec![pr("R1", "acme", 1, Involvement::REVIEW_REQUESTED)],
            ..fake(vec![pr("M1", "acme", 2, Involvement::AUTHOR)], Vec::new())
        };
        let hint = SyncHint {
            view_key: "to_review".into(),
            query: String::new(),
            remote_ids: vec!["R1".into()],
            repos: vec!["acme/widgets".into()],
            lead: Some(SearchBucket::ReviewRequested),
        };
        let mut buckets = Vec::new();
        sync_buckets(
            &store,
            &fake,
            account,
            SyncKind::Full,
            ts(30),
            &[BucketPlan::mine(), BucketPlan::reviews(None)],
            &hint,
            &mut |progress| {
                if buckets.last() != Some(&progress.bucket) {
                    buckets.push(progress.bucket);
                }
            },
        )
        .unwrap();
        assert_eq!(
            buckets.first().copied(),
            Some(SearchBucket::ReviewRequested)
        );
        assert_eq!(fake.queries.lock().unwrap().len(), 2);
        assert_eq!(
            fake.queries.lock().unwrap()[0].bucket,
            SearchBucket::ReviewRequested
        );
        assert_eq!(
            fake.status_asked
                .lock()
                .unwrap()
                .first()
                .map(String::as_str),
            Some("R1")
        );
    }

    #[test]
    fn an_older_sync_does_not_overwrite_a_newer_detail() {
        let (_dir, store, account) = open_store();
        let first = fake(vec![pr("M1", "acme", 1, Involvement::AUTHOR)], Vec::new());
        sync_account(&store, &first, account, SyncKind::Full, ts(15)).unwrap();
        let mut stored = row(&store, account, 1);
        stored.review_decision = Some(crate::domain::ReviewDecision::Approved);
        stored.checks = ChecksState::Success;
        stored.mergeable = Mergeable::Mergeable;
        stored.merge_state = MergeStateStatus::Clean;
        stored.updated_at = ts(20);
        stored.last_activity_at = ts(20);
        stored.requested_reviewers = vec![crate::domain::RequestedReviewer::bare(
            crate::domain::Reviewer::User {
                login: "sam".into(),
            },
        )];
        store.update_pull_request_detail(&stored).unwrap();
        store.set_detail_fetched_at(stored.id, ts(40)).unwrap();

        let mut stale_status = status("M1", ChecksState::Failure);
        stale_status.review_decision = Some(crate::domain::ReviewDecision::ReviewRequired);
        stale_status.mergeable = Mergeable::Conflicting;
        stale_status.merge_state = MergeStateStatus::Dirty;
        let stale = fake(
            vec![pr("M1", "acme", 1, Involvement::AUTHOR)],
            vec![stale_status],
        );
        // This sync started before the detail was stored.
        sync_account(&store, &stale, account, SyncKind::Manual, ts(35)).unwrap();
        let kept = row(&store, account, 1);
        assert_eq!(
            kept.review_decision,
            Some(crate::domain::ReviewDecision::Approved)
        );
        assert_eq!(kept.checks, ChecksState::Success);
        assert_eq!(kept.mergeable, Mergeable::Mergeable);
        assert_eq!(kept.requested_reviewers.len(), 1);
        assert_eq!(kept.updated_at, ts(20));
        assert!(store.detail_fetched_at(kept.id).unwrap().is_some());

        let mut newer = pr("M1", "acme", 1, Involvement::AUTHOR);
        newer.pull_request.updated_at = ts(60);
        newer.pull_request.last_activity_at = ts(60);
        let mut moved = status("M1", ChecksState::Failure);
        moved.review_decision = Some(crate::domain::ReviewDecision::ReviewRequired);
        let fresh = fake(vec![newer], vec![moved]);
        sync_account(&store, &fresh, account, SyncKind::Manual, ts(70)).unwrap();
        let replaced = row(&store, account, 1);
        assert_eq!(
            replaced.review_decision,
            Some(crate::domain::ReviewDecision::ReviewRequired)
        );
        assert_eq!(replaced.checks, ChecksState::Failure);
        assert!(replaced.requested_reviewers.is_empty());
        assert_eq!(replaced.updated_at, ts(60));
        assert!(store.detail_fetched_at(replaced.id).unwrap().is_none());
    }

    #[test]
    fn a_status_read_after_the_detail_replaces_its_status_fields() {
        let (_dir, store, account) = open_store();
        let first = fake(vec![pr("M1", "acme", 1, Involvement::AUTHOR)], Vec::new());
        sync_account(&store, &first, account, SyncKind::Full, ts(15)).unwrap();
        let mut stored = row(&store, account, 1);
        stored.checks = ChecksState::Pending;
        stored.requested_reviewers = vec![crate::domain::RequestedReviewer::bare(
            crate::domain::Reviewer::User {
                login: "sam".into(),
            },
        )];
        store.update_pull_request_detail(&stored).unwrap();
        store.set_detail_fetched_at(stored.id, ts(40)).unwrap();

        // CI finished after the detail; GitHub's updatedAt did not move.
        let later = fake(
            vec![pr("M1", "acme", 1, Involvement::AUTHOR)],
            vec![status("M1", ChecksState::Success)],
        );
        let report = sync_account(&store, &later, account, SyncKind::Manual, ts(50)).unwrap();
        assert_eq!(report.updated, 1);
        let after = row(&store, account, 1);
        assert_eq!(after.checks, ChecksState::Success);
        assert_eq!(after.requested_reviewers.len(), 1);
        assert_eq!(after.updated_at, stored.updated_at);
    }

    #[test]
    fn review_sync_includes_ready_review_required_team_codeowners_prs_and_caches() {
        use crate::domain::TeamRef;
        use crate::providers::{
            ClassicProtection, CodeownersBlob, OwnershipInputs, OwnershipProbe, TeamMembers,
            VcsUser,
        };
        use crate::review::owners::ReviewBundle;
        use std::sync::atomic::{AtomicU32, Ordering};

        struct CodeownersFake {
            review: Vec<SyncedPullRequest>,
            codeowners_hits: Vec<SyncedPullRequest>,
            statuses: Vec<PrStatus>,
            teams: Vec<TeamRef>,
            codeowners_by_repo: HashMap<String, String>,
            files_by_pr: HashMap<u64, Vec<String>>,
            probe_calls: AtomicU32,
            input_calls: AtomicU32,
        }

        impl VcsProvider for CodeownersFake {
            fn kind(&self) -> crate::domain::VcsKind {
                crate::domain::VcsKind::GitHub
            }
            fn viewer(&self) -> Result<VcsUser, ProviderError> {
                Ok(VcsUser {
                    id: "U_1".into(),
                    login: "ada".into(),
                    organizations: vec!["acme".into()],
                    organizations_needing_sso: Vec::new(),
                })
            }
            fn request_team_review(
                &self,
                _pr: &PullRequest,
                _teams: &[TeamRef],
            ) -> Result<(), ProviderError> {
                Ok(())
            }
            fn viewer_teams(&self, _login: &str) -> Result<Option<Vec<TeamRef>>, ProviderError> {
                Ok(Some(self.teams.clone()))
            }
            fn search_pull_requests(
                &self,
                query: &PrQuery,
            ) -> Result<Vec<SyncedPullRequest>, ProviderError> {
                if query.bucket == SearchBucket::Mine {
                    return Ok(Vec::new());
                }
                if query.queries.iter().any(|q| q.contains("involves:@me")) {
                    Ok(self.codeowners_hits.clone())
                } else {
                    Ok(self.review.clone())
                }
            }
            fn pull_request_status(
                &self,
                ids: &[ProviderRef],
            ) -> Result<Vec<PrStatus>, ProviderError> {
                let wanted: HashSet<&str> = ids.iter().map(|id| id.id.as_str()).collect();
                Ok(self
                    .statuses
                    .iter()
                    .filter(|s| wanted.contains(s.remote_id.as_str()))
                    .cloned()
                    .collect())
            }
            fn refresh_pull_requests(
                &self,
                _ids: &[ProviderRef],
            ) -> Result<Vec<SyncedPullRequest>, ProviderError> {
                Ok(Vec::new())
            }
            fn ownership_probe(&self, pr: &PullRequest) -> Result<OwnershipProbe, ProviderError> {
                self.probe_calls.fetch_add(1, Ordering::SeqCst);
                let key = format!("{}/{}", pr.repo.owner, pr.repo.name);
                Ok(OwnershipProbe {
                    head_sha: pr.head_sha.clone(),
                    base_ref: pr.base_ref.clone(),
                    codeowners: self
                        .codeowners_by_repo
                        .get(&key)
                        .map(|text| CodeownersBlob {
                            path: ".github/CODEOWNERS".into(),
                            oid: "oid-1".into(),
                            text: text.clone(),
                        }),
                    reviews: ReviewBundle {
                        fetched: true,
                        complete: true,
                        reviews: Vec::new(),
                    },
                    viewer_is_admin: false,
                    base_requires_code_owner_reviews: None,
                })
            }
            fn ownership_inputs(
                &self,
                pr: &PullRequest,
                _probe: &OwnershipProbe,
            ) -> Result<OwnershipInputs, ProviderError> {
                self.input_calls.fetch_add(1, Ordering::SeqCst);
                Ok(OwnershipInputs {
                    files: self
                        .files_by_pr
                        .get(&pr.number)
                        .cloned()
                        .unwrap_or_else(|| vec!["src/lib.rs".into()]),
                    files_truncated: false,
                    rules_require_code_owner: Some(true),
                    rules_error: None,
                    protection: ClassicProtection::Unknown {
                        reason: "n/a".into(),
                    },
                })
            }
            fn team_members(&self, _team: &TeamRef) -> Result<TeamMembers, ProviderError> {
                Ok(TeamMembers {
                    complete: true,
                    logins: Vec::new(),
                })
            }
            fn rate_limit(&self) -> Result<RateBudget, ProviderError> {
                Ok(sample_budget(5000, 4900))
            }
        }

        let (_dir, store, account) = open_store();
        let pending = pr("R1", "acme", 1, Involvement::REVIEW_REQUESTED);
        let co_match = pr("C2", "acme", 2, Involvement::empty());
        let mut co_draft = pr("C3", "acme", 3, Involvement::empty());
        co_draft.pull_request.is_draft = true;
        let co_approved = pr("C4", "acme", 4, Involvement::empty());
        let mut co_other_team = pr("C5", "acme", 5, Involvement::empty());
        co_other_team.pull_request.repo.name = "other".into();

        let status_with = |id: &str, decision: ReviewDecision| {
            let mut st = status(id, ChecksState::Success);
            st.review_decision = Some(decision);
            st
        };

        let provider = CodeownersFake {
            review: vec![pending],
            codeowners_hits: vec![co_match, co_draft, co_approved, co_other_team],
            statuses: vec![
                status_with("R1", ReviewDecision::ReviewRequired),
                status_with("C2", ReviewDecision::ReviewRequired),
                status_with("C3", ReviewDecision::ReviewRequired),
                status_with("C4", ReviewDecision::Approved),
                status_with("C5", ReviewDecision::ReviewRequired),
            ],
            teams: vec![TeamRef {
                org: "acme".into(),
                slug: "platform".into(),
            }],
            codeowners_by_repo: HashMap::from([
                ("acme/widgets".into(), "* @acme/platform\n".into()),
                ("acme/other".into(), "* @acme/billing\n".into()),
            ]),
            files_by_pr: HashMap::from([(2, vec!["src/main.rs".into()])]),
            probe_calls: AtomicU32::new(0),
            input_calls: AtomicU32::new(0),
        };

        sync_account(&store, &provider, account, SyncKind::Full, ts(30)).unwrap();

        let prs = store.list_pull_requests_for_account(account).unwrap();
        let mut numbers: Vec<u64> = prs
            .iter()
            .filter(|pr| pr.involvement.contains(Involvement::REVIEW_REQUESTED))
            .map(|pr| pr.number)
            .collect();
        numbers.sort();
        // R1 (pending request) + C2 (ready, REVIEW_REQUIRED, owned by @acme/platform).
        // C3 (draft), C4 (approved), C5 (other team) are excluded.
        assert_eq!(numbers, vec![1, 2]);
        // C5 short-circuited after probe (billing != platform), so only C2 called ownership_inputs.
        assert_eq!(provider.probe_calls.load(Ordering::SeqCst), 2);
        assert_eq!(provider.input_calls.load(Ordering::SeqCst), 1);
        // C2's ownership was persisted in ownership_cache.
        let c2 = row(&store, account, 2);
        assert!(store.get_ownership_cache(c2.id).unwrap().is_some());

        // Second full sync reuses ownership_cache for C2 with zero extra inputs/probe for C2.
        sync_account(&store, &provider, account, SyncKind::Full, ts(60)).unwrap();
        // Only C5 (not cached) probes again; C2 is a 0-call cache hit!
        assert_eq!(provider.probe_calls.load(Ordering::SeqCst), 3);
        assert_eq!(provider.input_calls.load(Ordering::SeqCst), 1);
    }

    fn sample_budget(limit: u32, remaining: u32) -> RateBudget {
        RateBudget {
            limit,
            remaining,
            reset_at: ts(90),
            cost: 1,
            secondary_until: None,
        }
    }
}
