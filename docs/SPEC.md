# PR Nexus — Technical Specification (v1)

Status: v1 spec, 2026-10-25 (open questions answered; see §14) · Owner: Christophe Oudar · Audience: coding agents bootstrapping this repo, and human reviewers.

This file is the source of truth for product behavior. When code and spec disagree, fix one of them in the same PR. Sections marked **MUST** are acceptance-relevant. Everything marked *Future* is out of scope for v1. Do not build it, but do not design it out either.

---

## 1. Vision & non-goals

**Vision.** A desktop app for one developer who has many open pull requests across one or more GitHub orgs that they choose. It answers two questions in one place: *"what state are my PRs in, grouped by the project they belong to?"* and *"who do I ping on Slack to get them reviewed?"* It also performs that ping (request, or bump an earlier request) in one click, with a preview before anything is sent.

PR Nexus reimplements, natively in Rust, the workflow of the existing Claude skill `request-slack-review` (§7). That skill is the behavioral reference. Deviations from it are listed explicitly.

**Non-goals (v1)**
- Not a code review tool. No diff viewer, no commenting, no approving.
- Not a Slack client. It never syncs whole channels. It reads only messages tied to a PR (§7.9).
- Not a team dashboard. It serves one user, holds local state, and has no server.
- No webhooks. Closing the window leaves this process in the menu bar (§8.5); Quit exits it. There is no separate daemon, and nothing runs after Quit.
- The app does not call a language model. Bot comments are separated in the detail panel (§8.2). MCP prompts (§10.1.6) only return text for the client's own model. A sidecar MCP server remains *Future* (§10.1); the in-app server is §10.1.1.

## 2. Scope: v1 vs later

| Area | v1 | Later |
|---|---|---|
| Platforms | Desktop. **macOS first** (Apple Silicon). Linux and Windows **must build in CI** but are not shipped or tested by hand. | Android/iOS (Tauri mobile) |
| VCS | GitHub.com: read (PRs, checks, reviews, CODEOWNERS, rules). One optional write (see note). | GitLab, Gitea, GHES |
| Chat | Slack, **N workspaces in v1**, chosen by the user: read (threads tied to PRs, optional mention search) and write (post request, post bump) | Discord, Mattermost |
| Views | Grouped list (by project) with multi-select and bulk actions; PR detail; projects mgmt; settings (accounts, mappings, rules) | Kanban, stats |
| Automation | Polling sync while the app runs. A Bumps due queue prepares Slack bumps after a quiet wait; nothing is posted until the user sends (§7.14). | MCP server |

Note on "GitHub write": the user asked for read and write. No GitHub mutation is needed by the v1 features. The only one that fits naturally is **"also request the owning team as reviewer on GitHub"** (`requestReviews` with `teamIds`). It is an opt-in checkbox in the request preview (default off), in milestone M10. Without it, v1 performs no GitHub writes.

Traits for VCS and chat providers stay generic (§5), so other providers can be added later. Only GitHub and Slack are implemented.

## 3. Architecture & workspace layout

```
pr-nexus/
├─ Cargo.toml                    # [workspace] members = crates/*, app/src-tauri; [workspace.package] version
├─ crates/
│  ├─ pr-nexus-core/             # domain types, errors, provider traits, SQLite store + migrations,
│  │                             # sync engine, ownership/CODEOWNERS, mapping, message builder,
│  │                             # review-request planner, project auto-link rules. NO network deps.
│  └─ pr-nexus-providers/        # GitHub (blocking reqwest + GraphQL) and Slack (rmcp MCP client)
│                                # implementations of core traits; auth helpers (keyring, gh CLI).
├─ app/
│  ├─ package.json, vite.config.ts, src/ (React + TS + Tailwind)
│  └─ src-tauri/                 # bin crate `pr-nexus`: Tauri commands, app state, poll scheduler
├─ assets/slack-app-manifest.json # template for "Create your Slack app" (§7.11)
├─ docs/SPEC.md, AGENTS.md, CONTRIBUTING.md
├─ .changes/ (Changie), .changie.yaml, CHANGELOG.md
└─ .github/workflows/ ci.yml, nightly.yml, tag-release.yml, release.yml
```

**Why 2 library crates plus the app (and not the original 3–4):**
- `core` contains all logic that can be tested without the network: ownership rules, mapping precedence, message text, planner, SQL. It compiles fast and has no TLS stack. That keeps the edit-test loop for agents short.
- `providers` isolates heavy dependencies (reqwest, rustls, keyring, and later rmcp) and HTTP fixtures. It implements the traits from `core`.
- `app/src-tauri` stays a thin layer: it wires state and maps commands to services. It is a workspace member, so `cargo test --workspace` covers it.
- There is no `pr-nexus-mcp` crate in v1 (YAGNI). §10.1 describes where it will go.
- Splitting `adapters` into `vcs` and `chat` crates is rejected: 2 implementations do not justify 2 crates.

**Runtime model**
- A single Tauri process. Closing the window hides it and leaves that process in the menu bar (§8.5); Quit exits it. There is no second process. Commands that touch the store or GitHub block on OS threads. The store does not use an async runtime, and neither does the GitHub client.
- Store: one SQLite file at the Tauri app-data dir `pr-nexus.db` (override with `PR_NEXUS_DB_PATH`), in WAL mode, `synchronous=NORMAL`, `foreign_keys=ON`, `busy_timeout=5000`. Access goes through a `Store` that owns one write connection on a dedicated thread plus a small read pool. There is no `tokio` runtime and no `tokio-rusqlite` actor (§4). WAL already prepares for a second process, the *Future* MCP server.
- The frontend never runs SQL. Everything goes through typed Tauri commands. TS types are generated with `tauri-specta`. If the specta crates are unstable at bootstrap time, hand-write `app/src/bindings.ts` and add a test that keeps it in sync. Push events (`sync://updated`, `review://progress`) use Tauri events.
- `tauri-plugin-sql` is rejected, because it exposes raw SQL to the webview.

**Library choices (versions checked on crates.io, 2026-10-25)**

| Need | Choice | Version | Rationale |
|---|---|---|---|
| Desktop shell | `tauri` v2 | 2.12.x (CLI 2.12.4) | Stable v2. Capabilities-based permissions. |
| SQLite | `rusqlite` (`bundled`) | 0.41 | Sync API with simple ownership. sqlx 0.9 adds compile-time query checking (needs `DATABASE_URL`/offline prepare) and async-over-threadpool for SQLite, which buys nothing here. `rusqlite_migration` 2.6 pins rusqlite 0.40, and Cargo cannot link two `libsqlite3-sys` versions, so migrations are applied in-tree: `migrations/NNNN_*.sql`, one transaction, `PRAGMA user_version`. |
| GitHub | blocking `reqwest` (rustls) | 0.12 | GraphQL and the few REST calls are synchronous, on the same threading model as the store (§4). Queries are hand-written `.graphql` files with serde response structs. `octocrab` is async-first, so it is not used. `graphql_client` codegen is rejected to avoid vendoring the schema. Fixture tests guard the shapes. |
| Slack | `rmcp` client (`client`, `auth`, `transport-streamable-http-client-reqwest`) | 3.7 | Talks to the official Slack MCP server over Streamable HTTP, with client-side OAuth 2.1 + PKCE built in (§7.11). The same crate backs the *Future* MCP server (§10.1). Direct Web API (`slack-morphism` 2.31 or a thin `reqwest` client) is only the documented fallback. |
| Secrets | `keyring` | 4.2 | Service `dev.pr-nexus`, one entry `vault` (a JSON map). Calls run on one background thread and share the call already in flight. A successful read stays in memory for the process lifetime; a wake does not read it again. Background calls do not show a prompt. A locked or refused keychain waits for Retry or for the window to open (§9). The vault falls back to memory when the secret service is missing, so Linux CI and a desktop without a keyring daemon still launch. |
| Errors | `thiserror` | 2.x | §4.3 |
| CSV | `csv` | 1.4 | mapping import/export |
| Frontend | React + TypeScript + Vite + Tailwind + TanStack Table + TanStack Query | — | Multi-select tables are the core UI. TanStack Table handles grouping and row selection. |
| JS tooling | Bun 1.3 (as in `harnesstap`) | — | Same toolchain as the user's other repo |
| *Future* MCP | `rmcp` (official Rust SDK) | 3.7 | §10.1 |

## 4. Domain model & SQLite schema

**Store threading.** `Store::open` applies migrations, then starts one writer thread named `pr-nexus-store`. That thread owns the only write connection. Reads borrow from a pool of four connections (`query_only`). A caller blocks until the writer replies. No async runtime, no task spawn, and no connection is shared across threads. `busy_timeout` covers the short lock a reader hits while the writer is in a transaction.

### 4.1 Rust types (pr-nexus-core::domain)

```rust
// ---- identity -----------------------------------------------------------
pub enum VcsKind { GitHub, GitLab, Gitea }        // only GitHub is implemented in v1 (§5.1)
pub enum ChatKind { Slack, Discord, Mattermost }  // only Slack is implemented in v1 (§5.1)

pub struct AccountId(pub i64);          // row in `accounts`
pub struct PrId(pub i64);               // local surrogate key
pub struct ProjectId(pub i64);

pub struct RepoRef { pub host: String, pub owner: String, pub name: String } // host = "github.com"
pub struct TeamRef { pub org: String, pub slug: String } // org kept: CODEOWNERS may name another org's team

/// Opaque provider handle. Core never parses `id`.
/// GitHub: GraphQL node id. Slack message: "C123:1700000000.000100".
pub struct ProviderRef { pub account: AccountId, pub id: String }

// ---- pull requests --------------------------------------------------------
pub enum PrState { Open, Closed, Merged }                 // isDraft is a separate bool
pub enum ReviewDecision { Approved, ChangesRequested, ReviewRequired }
pub enum ChecksState { Success, Failure, Pending, Error, Expected, None } // statusCheckRollup.state; None = no checks
pub enum Mergeable { Mergeable, Conflicting, Unknown }
pub enum MergeStateStatus { Clean, Behind, Blocked, Dirty, Draft, HasHooks, Unstable, Unknown }
pub enum Reviewer { User { login: String }, Team(TeamRef) }
bitflags! { pub struct Involvement: u8 { const AUTHOR = 1; const REVIEW_REQUESTED = 2; } }

pub struct PullRequest {
    pub id: PrId, pub remote: ProviderRef, pub repo: RepoRef, pub number: u64,
    pub title: String, pub url: String, pub author_login: String,
    pub body: String,                         // bodyText, capped at 8 KB; used only by the search bar (§8.2)
    pub state: PrState, pub is_draft: bool,
    pub head_ref: String, pub base_ref: String, pub head_sha: String,
    pub labels: Vec<String>,
    pub review_decision: Option<ReviewDecision>,
    pub checks: ChecksState, pub mergeable: Mergeable, pub merge_state: MergeStateStatus,
    pub requested_reviewers: Vec<Reviewer>,   // informational only, NEVER ownership (§7.2)
    pub unresolved_threads: u32, pub total_threads: u32,
    pub involvement: Involvement,
    pub created_at: DateTime<Utc>, pub updated_at: DateTime<Utc>,
    pub last_activity_at: DateTime<Utc>,      // max(updatedAt, last commit, last review)
    pub synced_at: DateTime<Utc>,
    pub hidden: bool,                         // closed PRs past sync.keep_closed_days
}

// ---- ownership (computed, cached per head_sha) ----------------------------
pub enum Tri { True, False, Unknown }
pub enum Readiness {
    Ready { notes: Vec<String> },             // does not block; e.g. waiting for reviews
    Blocked { reasons: Vec<String> },
    Unknown { reasons: Vec<String> },
}
pub struct OwnerDecision { /* fields and rules in §7.2 */ }

// ---- chat -----------------------------------------------------------------
pub struct ChatMessage {
    pub remote: ProviderRef, pub channel_id: String,
    pub thread_root: Option<ProviderRef>,     // None = top-level
    pub author: String, pub text: String, pub posted_at: DateTime<Utc>,
    pub reply_count: u32, pub permalink: Option<String>,
}

// ---- review requests (source of truth for "is this PR already requested?", §7.4) ----
pub struct ReviewRequestId(pub i64);
pub enum RequestSource { App, DiscoveredViaSearch }
pub enum RequestStatus { Active, Closed(CloseReason) }
pub enum CloseReason { PrMerged, PrClosed, Dismissed, Superseded, ChannelArchived }
pub struct ReviewRequest {
    pub id: ReviewRequestId, pub pr: PrId,
    pub workspace: String, pub channel_id: String, pub channel_name: String,
    pub root: ProviderRef,                    // the top-level request message (bumps reply in its thread)
    pub permalink: Option<String>,
    pub requested_at: DateTime<Utc>, pub last_bumped_at: Option<DateTime<Utc>>, pub bump_count: u32,
    pub status: RequestStatus, pub source: RequestSource,
}
/// The single contextual Slack action for a PR (§7.7). Derived, never stored.
pub enum SlackAction {
    Request,                                   // no active request for this PR
    Bump { requested_at: DateTime<Utc>, last_bumped_at: Option<DateTime<Utc>> },
    Disabled { reason: String },               // blocked, all owners approved, not your PR, …
}

// ---- projects -------------------------------------------------------------
pub struct Project { pub id: ProjectId, pub name: String, pub description: String,
                     pub color: String, pub archived: bool, pub sort_order: i32 }
pub enum RuleKind { TicketKeyInBranch, BranchRegex, Label, Repo, TitleRegex }
pub struct ProjectRule { pub id: i64, pub project: ProjectId, pub kind: RuleKind, pub pattern: String, pub priority: i32 }
pub enum LinkSource { Manual, Rule(i64), Excluded } // Excluded = user removed an auto-link; rules must not re-add it
```

These changes fix the original design doc:
- `provider_type: String` and `review_status: String` become enums.
- `thread_ts` leaves the generic model; the Slack handle lives inside `ProviderRef.id`.
- PR↔project links have a single source of truth: the `pr_projects` join table. `GenericPR.linked_project_id` and `ProjectFeatureMapping.pr_ids` are both removed.
- `chat_channel_ids` on projects is dropped. Channels come from team ownership, not from projects.
- Review requests become a first-class entity (`ReviewRequest`, `review_requests` table), so the app always knows whether a PR has already been requested. The original doc only had a `thread_ts` on the PR.
- New PR fields: body (for search), CI rollup, requested reviewers/teams, head/base, labels, `is_draft` separate from state, mergeability, last activity, and owning teams (via the ownership cache).

**PR ↔ project cardinality: many-to-many.** A PR can belong to several projects (e.g. a shared-lib PR for two initiatives). In the grouped list it shows in each section, with a `+1` badge. Selection is keyed by `PrId`: checking it in one section checks it in every section, and bulk actions dedupe automatically (§8.2).

### 4.2 SQLite schema (migration 0001)

```sql
CREATE TABLE accounts (
  id INTEGER PRIMARY KEY, kind TEXT NOT NULL CHECK (kind IN ('github','slack')),
  display_name TEXT NOT NULL, host TEXT NOT NULL,          -- github.com | <workspace>.slack.com
  external_id TEXT NOT NULL,                               -- GitHub user node id | Slack "T…:U…"
  slack_workspace TEXT UNIQUE,                             -- Slack accounts only: workspace domain (one account per workspace)
  login TEXT NOT NULL,
  auth_mode TEXT NOT NULL CHECK (auth_mode IN ('gh_cli','pat','oauth_device','slack_mcp_oauth','slack_user_token')),  -- slack_user_token: Web API fallback only (§7.11)
  keychain_key TEXT,                                       -- NULL for gh_cli (token read from `gh` each time)
  created_at TEXT NOT NULL, UNIQUE (kind, external_id));

CREATE TABLE repositories (
  id INTEGER PRIMARY KEY, account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  owner TEXT NOT NULL, name TEXT NOT NULL, node_id TEXT, default_branch TEXT,
  archived INTEGER NOT NULL DEFAULT 0, UNIQUE (account_id, owner, name));

CREATE TABLE pull_requests (
  id INTEGER PRIMARY KEY, repo_id INTEGER NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
  number INTEGER NOT NULL, node_id TEXT NOT NULL UNIQUE, title TEXT NOT NULL, url TEXT NOT NULL,
  author_login TEXT NOT NULL, body TEXT NOT NULL DEFAULT '', state TEXT NOT NULL, is_draft INTEGER NOT NULL,
  head_ref TEXT NOT NULL, base_ref TEXT NOT NULL, head_sha TEXT NOT NULL,
  review_decision TEXT, checks_state TEXT NOT NULL, mergeable TEXT NOT NULL, merge_state TEXT NOT NULL,
  unresolved_threads INTEGER NOT NULL, total_threads INTEGER NOT NULL, involvement INTEGER NOT NULL,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL, last_activity_at TEXT NOT NULL, synced_at TEXT NOT NULL,
  hidden INTEGER NOT NULL DEFAULT 0, UNIQUE (repo_id, number));
CREATE TABLE pr_labels (pr_id INTEGER NOT NULL REFERENCES pull_requests(id) ON DELETE CASCADE,
  name TEXT NOT NULL, PRIMARY KEY (pr_id, name));
CREATE TABLE pr_requested_reviewers (pr_id INTEGER NOT NULL REFERENCES pull_requests(id) ON DELETE CASCADE,
  kind TEXT NOT NULL CHECK (kind IN ('user','team')), org TEXT, login_or_slug TEXT NOT NULL,
  PRIMARY KEY (pr_id, kind, login_or_slug));
CREATE TABLE pr_assignees (pr_id INTEGER NOT NULL REFERENCES pull_requests(id) ON DELETE CASCADE,
  login TEXT NOT NULL, name TEXT, PRIMARY KEY (pr_id, login));

CREATE TABLE projects (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, description TEXT NOT NULL DEFAULT '',
  color TEXT NOT NULL DEFAULT '#64748b', archived INTEGER NOT NULL DEFAULT 0, sort_order INTEGER NOT NULL DEFAULT 0);
CREATE TABLE project_rules (id INTEGER PRIMARY KEY,
  project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  kind TEXT NOT NULL, pattern TEXT NOT NULL, priority INTEGER NOT NULL DEFAULT 0);
CREATE TABLE pr_projects (
  pr_id INTEGER NOT NULL REFERENCES pull_requests(id) ON DELETE CASCADE,
  project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  source TEXT NOT NULL CHECK (source IN ('manual','rule','excluded')),
  rule_id INTEGER REFERENCES project_rules(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL, PRIMARY KEY (pr_id, project_id));

-- team → channel mapping, layered (§7.5). Starts empty. Imported rows are never edited in place.
CREATE TABLE team_channel_mappings (
  id INTEGER PRIMARY KEY, layer TEXT NOT NULL CHECK (layer IN ('imported','user')),
  github_org TEXT NOT NULL, team_slug TEXT NOT NULL, team_name TEXT NOT NULL DEFAULT '',
  slack_workspace TEXT NOT NULL,                           -- Slack workspace domain, e.g. 'acme' (from acme.slack.com)
  slack_channel_id TEXT NOT NULL DEFAULT '', slack_channel_name TEXT NOT NULL DEFAULT '',
  disabled INTEGER NOT NULL DEFAULT 0,                     -- user tombstone: "never post for this team"
  note TEXT NOT NULL DEFAULT '', updated_at TEXT NOT NULL,
  UNIQUE (layer, github_org, team_slug));
CREATE UNIQUE INDEX tcm_name ON team_channel_mappings(layer, github_org, team_name) WHERE team_name <> '';

-- channel picker cache, scoped per workspace (refreshed daily or on demand)
CREATE TABLE slack_channels_cache (slack_workspace TEXT NOT NULL, channel_id TEXT NOT NULL,
  name TEXT NOT NULL, is_private INTEGER NOT NULL, is_archived INTEGER NOT NULL, is_member INTEGER NOT NULL,
  fetched_at TEXT NOT NULL, PRIMARY KEY (slack_workspace, channel_id));

CREATE TABLE ownership_cache (pr_id INTEGER PRIMARY KEY REFERENCES pull_requests(id) ON DELETE CASCADE,
  head_sha TEXT NOT NULL, base_ref TEXT NOT NULL, codeowners_oid TEXT,
  decision_json TEXT NOT NULL, computed_at TEXT NOT NULL);
CREATE TABLE team_members_cache (github_org TEXT NOT NULL, team_slug TEXT NOT NULL,
  members_json TEXT NOT NULL, complete INTEGER NOT NULL, fetched_at TEXT NOT NULL,
  PRIMARY KEY (github_org, team_slug));

-- Message log: every Slack message PR Nexus posted or discovered. One message can cover several PRs (batch).
-- It feeds the context panel and auditing. Request state lives in review_requests, not here.
CREATE TABLE review_messages (
  id INTEGER PRIMARY KEY, slack_account_id INTEGER NOT NULL REFERENCES accounts(id),
  channel_id TEXT NOT NULL, channel_name TEXT NOT NULL, ts TEXT NOT NULL,
  thread_root_ts TEXT,                                     -- NULL = top-level request; set for bumps
  kind TEXT NOT NULL CHECK (kind IN ('request','bump')),
  origin TEXT NOT NULL CHECK (origin IN ('posted','imported')),
  permalink TEXT, text TEXT NOT NULL, batch_id TEXT, posted_at TEXT NOT NULL,
  UNIQUE (slack_account_id, channel_id, ts));
CREATE TABLE review_message_prs (
  message_id INTEGER NOT NULL REFERENCES review_messages(id) ON DELETE CASCADE,
  pr_id INTEGER NOT NULL REFERENCES pull_requests(id) ON DELETE CASCADE,
  head_sha TEXT, teams_json TEXT NOT NULL DEFAULT '[]', PRIMARY KEY (message_id, pr_id));

-- Source of truth: does this PR have a review request, where, and how old is it (§7.4).
-- One row per (PR, workspace, channel, root message). A batch message creates one row per PR.
CREATE TABLE review_requests (
  id INTEGER PRIMARY KEY,
  pr_id INTEGER NOT NULL REFERENCES pull_requests(id) ON DELETE CASCADE,
  slack_workspace TEXT NOT NULL, channel_id TEXT NOT NULL, channel_name TEXT NOT NULL,
  root_ts TEXT NOT NULL, permalink TEXT,
  requested_at TEXT NOT NULL, last_bumped_at TEXT, bump_count INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL CHECK (status IN ('active','closed')),
  close_reason TEXT CHECK (close_reason IN ('pr_merged','pr_closed','dismissed','superseded','channel_archived')),
  closed_at TEXT,
  source TEXT NOT NULL CHECK (source IN ('app','discovered_via_search')),
  CHECK ((status = 'active') = (close_reason IS NULL)),
  UNIQUE (pr_id, slack_workspace, channel_id, root_ts));
CREATE UNIQUE INDEX rr_one_active ON review_requests(pr_id, slack_workspace, channel_id) WHERE status = 'active';
CREATE TABLE discovery_runs (pr_id INTEGER NOT NULL REFERENCES pull_requests(id) ON DELETE CASCADE,
  slack_workspace TEXT NOT NULL, ran_at TEXT NOT NULL, outcome TEXT NOT NULL,   -- found | none | skipped_no_scope | error
  PRIMARY KEY (pr_id, slack_workspace));
CREATE TABLE send_attempts (id INTEGER PRIMARY KEY, batch_id TEXT NOT NULL, pr_id INTEGER, channel_id TEXT,
  origin TEXT NOT NULL DEFAULT 'ui', outcome TEXT NOT NULL CHECK (outcome IN ('sent','skipped','failed')),
  detail TEXT NOT NULL, at TEXT NOT NULL);

CREATE TABLE chat_thread_cache (slack_account_id INTEGER NOT NULL, channel_id TEXT NOT NULL,
  thread_root_ts TEXT NOT NULL, messages_json TEXT NOT NULL, fetched_at TEXT NOT NULL,
  PRIMARY KEY (slack_account_id, channel_id, thread_root_ts));

CREATE TABLE sync_state (key TEXT PRIMARY KEY, value_json TEXT NOT NULL, updated_at TEXT NOT NULL); -- watermarks, rate limits
CREATE TABLE settings (key TEXT PRIMARY KEY, value_json TEXT NOT NULL);                            -- §7.12
-- Per-view grouping, ordering, visible columns, filters (§8.2). view_key: 'mine' | 'to_review' | 'bumps_due' | 'custom:<n>' | 'project:<id>'
CREATE TABLE view_state (view_key TEXT PRIMARY KEY, state_json TEXT NOT NULL, updated_at TEXT NOT NULL);
```

Rules:
- Timestamps are RFC 3339 UTC text.
- Enums are stored as lowercase snake_case text and mapped with `FromStr`/`Display`. Unknown values fail loudly.
- Migration 0002 adds `pull_requests.search_text` (folded search text, §8.2, filled for older rows at startup) and the index `pr_projects_by_project` on `pr_projects(project_id)`. Migration 0004 clears it so startup rebuilds it with the current fold. Migration 0011 adds `pr_attention`, keyed by the GitHub node id (the same idea as `pr_stars`): last-seen activity, mute, and snooze. It has no foreign key, so the row survives a replaced pull request. Migration 0012 adds `pr_merge_queue`, keyed by the local pull request id: whether the base branch requires a queue, and the latest phase, position, estimate, and reason. Migration 0014 adds `pr_assignees` (login and display name) for the list filter.
- Migrations live in `crates/pr-nexus-core/migrations/NNNN_*.sql` and run at startup in one transaction. The runner tracks `PRAGMA user_version` (same contract as `rusqlite_migration`; that crate is not a dependency, see §3).
- **No secrets in SQLite** (§9). A test asserts that no column name matches `token|secret|password`.

### 4.3 Errors

```rust
#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("rate limited until {reset_at}")] RateLimited { reset_at: DateTime<Utc>, secondary: bool },
    #[error("unauthorized: {0}")]  Unauthorized(String),  // 401, Slack invalid_auth / token_revoked
    #[error("forbidden: {0}")]     Forbidden(String),     // 403 non-rate-limit, SSO not authorized, missing_scope
    #[error("not found: {0}")]     NotFound(String),
    #[error("network: {0}")]       Network(String),       // timeouts, DNS, TLS
    #[error("api error {code}: {message}")] Api { code: String, message: String },
    #[error("decode: {0}")]        Decode(String),
    #[error("provider not supported: {0}")] Unsupported(String), // provider kinds without a v1 descriptor (§5.1)
}
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error(transparent)] Provider(#[from] ProviderError),
    #[error("store: {0}")] Store(String),
    #[error("validation: {0}")] Validation(String),
    #[error("gate: {0}")] Gate(String),
}
```

Tauri commands return `Result<T, AppError>`, where `AppError` serializes to `{kind, message, retry_at?}`. The UI shows:
- a reauth banner (**Reconnect GitHub**, which reruns setup) on `Unauthorized`, and on GraphQL access errors that arrive as HTTP 200 with `errors`: SAML enforcement, an org forbidding the token type or lifetime, OAuth app access restrictions, missing scopes;
- a countdown on `RateLimited`;
- an SSO authorization link on `Forbidden` when GitHub sends `X-GitHub-SSO`.

## 5. Provider traits (pr-nexus-core::providers)

```rust
pub trait VcsProvider: Send + Sync {
    fn kind(&self) -> VcsKind;
    fn viewer(&self) -> Result<VcsUser, ProviderError>;
    /// Open PRs the viewer authored or is requested on. Replaces org → repo → PR enumeration.
    fn search_pull_requests(&self, q: &PrQuery) -> Result<Vec<SyncedPullRequest>, ProviderError>;
    /// Refresh known PRs by provider id (catches merged/closed PRs that left the search results).
    fn refresh_pull_requests(&self, ids: &[ProviderRef]) -> Result<Vec<SyncedPullRequest>, ProviderError>;
    /// The slow status fields (review decision, mergeability, checks, threads) by provider id.
    /// Search leaves them out (§6); sync asks only for the PRs it keeps.
    fn pull_request_status(&self, ids: &[ProviderRef]) -> Result<Vec<PrStatus>, ProviderError>;
    /// Everything ownership resolution needs, for one PR (§6, §7.2). M9.
    fn ownership_inputs(&self, pr: &PullRequest) -> Result<OwnershipInputs, ProviderError>;
    fn team_members(&self, team: &TeamRef) -> Result<TeamMembers, ProviderError>;
    fn rate_limit(&self) -> Result<RateBudget, ProviderError>;
    /// Optional write (M10): request team reviewers on the PR.
    fn request_team_review(&self, pr: &PullRequest, teams: &[TeamRef]) -> Result<(), ProviderError>;
}

pub trait ChatProvider: Send + Sync {
    fn kind(&self) -> ChatKind;
    fn whoami(&self) -> Result<ChatUser, ProviderError>;
    fn list_channels(&self, cursor: Option<String>) -> Result<Page<ChatChannel>, ProviderError>; // picker
    fn channel_info(&self, channel_id: &str) -> Result<ChatChannel, ProviderError>;              // archived? name?
    fn post(&self, msg: &OutgoingMessage) -> Result<ChatMessage, ProviderError>;
    fn thread(&self, channel_id: &str, root: &ProviderRef) -> Result<Vec<ChatMessage>, ProviderError>;
    fn search(&self, query: &str) -> Result<Vec<ChatMessage>, ProviderError>; // Forbidden if unsupported
    fn permalink(&self, msg: &ProviderRef) -> Result<String, ProviderError>;
}

pub struct OutgoingMessage {
    pub channel_id: String, pub text: String,
    pub thread_root: Option<ProviderRef>,
    pub also_to_channel: bool,   // Slack: reply_broadcast. Ignored when thread_root is None.
    pub unfurl_links: bool,
}
```

All methods return typed errors (no `String`) and are synchronous, matching the store (§4). `SyncedPullRequest` is the search/refresh row: a `PullRequest` plus the repository node id, default branch, and archived flag the store needs. The original `list_repositories` is dropped: navigation is project-first (§8), and repos are discovered from PR search results. `list_organizations` is kept only to fill the org picker in onboarding/Settings, not for sync. It is the union of GraphQL `viewer.organizations`, REST `GET /user/orgs` (paginated, 100 per page), and orgs seen in search results. GraphQL silently omits orgs that enforce SAML SSO when the token is not authorized for them; REST still lists those memberships, so orgs found only through REST are stored in `github.sso_orgs` and shown with an “SSO authorization needed” hint and links to the org's SSO sign-in (`https://github.com/orgs/<org>/sso`) and GitHub token settings (their PRs do not sync until the token is authorized). Settings → GitHub has a **Reconnect GitHub** button that reruns setup, so the token is read again after it is authorized. A REST failure keeps the GraphQL list. Test doubles (`FakeVcs`, `FakeChat`) live in `pr-nexus-core::testing` behind a `testing` feature.

### 5.1 Provider registry and setup steps

The registry is the single place that knows which providers exist and what setting each one up takes. The setup wizard (§8.3), Settings → GitHub, and the sync scheduler all read it; nothing else matches on provider names.

```rust
pub enum SetupStep {                       // one wizard screen each (§8.3)
    ChooseVcs, ChooseChat,                 // always first
    ConnectVcs, ChooseVcsScope,            // from the VCS descriptor
    ConnectChat, ChatMapping,              // from the chat descriptor
    Done,                                  // always last
}

pub struct VcsDescriptor  { pub kind: VcsKind,  pub label: &'static str,
                            pub setup: &'static [SetupStep] }   // GitHub: [ConnectVcs, ChooseVcsScope]
pub struct ChatDescriptor { pub kind: ChatKind, pub label: &'static str,
                            pub setup: &'static [SetupStep],    // Slack: [ConnectChat, ChatMapping]
                            pub multi_account: bool }           // Slack: true (N workspaces)

pub struct ProviderRegistry { pub vcs: &'static [VcsDescriptor], pub chat: &'static [ChatDescriptor] }
impl ProviderRegistry {
    /// [ChooseVcs, ChooseChat] + vcs.setup + chat.setup + [Done]. Pure; unit-tested.
    pub fn setup_steps(&self, vcs: VcsKind, chat: ChatKind) -> Vec<SetupStep>;
}
// pr-nexus-providers (network code stays out of core): one factory per registered kind.
pub fn build_vcs(kind: VcsKind, account: AccountId, token: SecretString) -> Result<Box<dyn VcsProvider>, ProviderError>;
pub fn build_chat(kind: ChatKind, account: AccountId, token: SecretString) -> Result<Box<dyn ChatProvider>, ProviderError>;
```

- The descriptors and `setup_steps` live in `pr-nexus-core` (pure data, no network). The factories live in `pr-nexus-providers`, and the app wires them together.

- v1 registers only GitHub and Slack. The other `VcsKind` / `ChatKind` values stay in the domain so the store and traits remain extensible, but they have no descriptor (nothing reaches the UI, nothing is promised there) and their factories return `ProviderError::Unsupported`. Future providers are internal roadmap only (§10.2).
- `ChatMapping` and `ConnectChat` are the skippable steps (`SetupStep::is_skippable`). Connect Slack stays skippable after M10 so PR Nexus is usable before a workspace admin approves the Slack app (§7.13 R7); Skip records `slack_skipped` and never pretends a workspace is connected.
- Adding a provider later means adding a descriptor, its factory, and any new `SetupStep` screens; the wizard and Settings pick it up without other changes.
- The chosen providers are stored in `settings` (`providers.vcs`, `providers.chat`, §7.12). v1 allows exactly one of each.

## 6. GitHub sync

**Discovery uses GraphQL search, not org→repo enumeration.** The original design walked orgs, then repos, then PRs. That costs O(repos) calls and misses PRs in repos the user forgot to configure. Instead, each GitHub account runs two search buckets:

| Bucket | Query | Notes |
|---|---|---|
| `mine` | `is:pr is:open author:@me archived:false sort:updated-desc` + scope | primary |
| `review_requested` | `is:pr is:open review-requested:@me archived:false sort:updated-desc` + scope | "To review" filter, shipped in v1 (default D4) |

- **Team CODEOWNERS fallback in To review and its child views.** GitHub drops a pending team review request when a team member comments on a pull request even though the pull request still requires a code-owner review (`REVIEW_REQUIRED`). When the viewer's GitHub teams are known, the `review_requested` bucket also runs a companion search (`is:pr is:open draft:false review:required archived:false involves:@me -author:@me sort:updated-desc` + scope), confirms `REVIEW_REQUIRED`, and keeps open non-draft pull requests where a viewer team owns at least one changed file in `CODEOWNERS` (reusing `ownership_cache`, short-circuiting after the probe when no rule mentions a viewer team, and capping uncached probes per sync). Any GitHub search query containing a positive `review-requested:@me` (including child views of To review such as `author:…`) runs the matching `is:open draft:false review:required` companion search when no qualifier conflicts with open, ready, or `review:required`, hydrates candidates via `nodes`, and keeps those owned by a viewer team.

- **Order and lazy reviews.** A sync handles `mine` completely (search, status, CODEOWNERS, close/vanished handling) before it touches `review_requested`, and no PR is asked for twice in one sync, unless the view on screen is a review view. To review, a custom view whose rule is only `review-requested:@me`, or a project whose visible rows are mostly review requests, runs the review bucket first — and only when reviews are already active for this session. A child view sends the parent rule and its own rule together, so a child of To review still leads with reviews. A hint never starts that pass and never adds a search or a status read. Within a bucket, the search string that covers a repository on screen runs first, and the status and refresh passes read on-screen pull requests first, in the order they are shown. Review requests stay lazy: startup and periodic syncs read only `mine` until the user opens To review in this session (or an MCP client lists review requests). That starts a background review sync; the list stays usable, keeps its scroll position and fills in as rows land, with its own indicator under the To review header. From then on each periodic sync reads reviews too, after `mine` unless the view on screen is that review view. The activation is not persisted. Each bucket has its own incremental mark, and close/vanished handling only runs for the buckets a sync traversed.
- **Review window.** The review bucket reads only the `REVIEW_WINDOW` (100) most recently updated requests, and only those get the status pass. GitHub's `issueCount` gives the total, shown as "100 of 412 loaded"; "Load more review requests" (button, or scrolling past the end) widens the window by 100. Typing in the To review search (debounced 200 ms) also runs the review query with the typed terms on GitHub and stores up to 50 hits without moving the mark. Rows outside the window are neither closed nor treated as vanished, so they may be stale until the window reaches them. MCP `list_prs` returns the loaded window plus `reviews {state, loaded, total, partial, hint}`; `more_reviews: true` and `review_search: "terms"` widen or search it.
- **GitHub-side review filters.** In To review, menu and quick filters that have a GitHub search qualifier also run the review query on GitHub (`filter_reviews`, debounced 400 ms), so the window and "N of total loaded" are for the filtered query, not the first 100 requests filtered locally. Every qualifier matches a superset of what the local filter keeps, so the local pass (which always runs) only narrows:
  - Org: the chosen orgs narrow the tracked `org:`/`user:` scope (GitHub ORs several `org:` qualifiers). Personal repos stay only when the viewer's login is chosen.
  - Repository: each chosen `owner/name` adds `repo:owner/name` (GitHub ORs them). Those terms are packed onto every owner query, splitting when a query would pass 256 characters, so the union is still every chosen owner and every chosen repository. A name that is not `owner/name` of plain logins is left out of the query and still applied locally. When no repository term fits beside the query, the query is kept without it.
  - Status / draft: only Draft → `draft:true`; no Draft among the choices → `draft:false`.
  - Review decision: one choice of Approved, Changes requested, Review required → `review:approved|changes_requested|required`.
  - CI: one choice of Passing, Failing, Pending → `status:success|failure|pending`.
  - Quick Draft, Review declined and Ready to merge add `draft:true`, `review:changes_requested`, and `draft:false review:approved status:success` when the menu has not set that qualifier.
  - Local only: projects and grouping, Slack request, archived/closed, starred, unread, snoozed, two or more choices in one submenu, the None choices, readiness Ready/Unknown/Blocked, and the quick filters No review requested and CI errors or conflicts.
  Each filtered query (key: lowercased sorted orgs, lowercased sorted repositories, then qualifiers) keeps its own window, starting at 100, widened by 100 by "Load more review requests", plus GitHub's `issueCount`. Results are stored like any review pass without moving the sync mark and cached for 120 s per key. Passes go through the sync gate; a request whose key is no longer current is dropped by the backend, and the UI ignores responses for an older filter. While a query runs the header shows `Searching GitHub…`. A rate limit switches the filters to local-only until the reset (`retry_at`, or one minute) and the header says so; other GitHub errors show as a message and the local filter still applies. Clearing the filters returns to the bucket's own window. MCP `list_prs` is unchanged.
- **Progress per stage.** The header and sidebar footer show `Syncing my PRs… N`, `Checking my PRs… d/t`, `Rechecking stale PRs… N`, and in To review `Syncing reviews… N` / `Checking reviews… d/t`. A full sync skips the status of settled rows whose `updatedAt` did not change.
- Use `search(type: ISSUE, query:…, first: $first)` with cursor pagination and follow every page for `mine`; review requests stop at the window below. GitHub returns at most 1000 results per query string, so when the first page's `issueCount` is above 1000 the query is split into two `created:` ranges (to the second), each checked again, until every range fits. Up to 2 ranges are paged at once. Each page goes to sync as it arrives. `ISSUE_ADVANCED` was removed on 2025-09-04, so do not use it.
- **Searches are scoped on the server.** The scope is ` org:NAME` for each tracked org (`github.tracked_orgs`, picked in onboarding and Settings → GitHub; §8), plus ` user:LOGIN` (the viewer) when personal repos are on. Several `org:`/`user:` qualifiers are ORed, so `org:acme org:acme-labs` matches PRs in either org. GitHub caps the query string at 256 characters, so `sync::search_queries` packs the qualifiers into as few strings as fit and the bucket runs one search per string; a PR found by two strings is kept once. Org names that are not plain logins (letters, digits, `-`, `_`, `.`) are dropped, and repeats are dropped case-insensitively. With no tracked org and personal repos off, nothing is searched. Nothing is hardcoded and there is no default org. Until the user picks orgs, the PR list shows an empty state with a "Choose orgs to track" button. In the UI the org list is also a filter chip, not a navigation level.
- **The client-side org filter stays as a safety net.** Results are still kept only for tracked orgs (and the viewer's own repos when personal repos are on), so a qualifier GitHub ignores cannot leak other orgs into the list.
- **Search is slim; status is a second query.** Mergeability (`mergeable`, `mergeStateStatus`) is by far the slowest part of a search page: on a busy public repo a page of 20 took about 7 s with it and 3 s without, and GitHub stops at about 10 s. Checks and review decision add more. So the search fragment (`ListFields` below) carries only the cheap fields, and sync then asks `nodes(ids:[…])` with `status.graphql` for review decision, mergeability, merge state, last commit (date and check rollup), review threads, and the merge queue, **only for the PRs it keeps** after the org filter. A PR the status query does not answer keeps the status already stored for it. A deleted, transferred or SAML-blocked PR comes back as a null node with a `NOT_FOUND` or `FORBIDDEN` error at `["nodes", i]`; that does not fail the chunk, and the other nodes still count. Any other GraphQL error, or null `data`, fails the chunk. Status chunks of 10 go out **4 at a time** (the per-host limit below), so status for a busy repo takes about a quarter as long as one chunk after another; progress moves per chunk. The readiness rules (§7) and the thread counts in the list need these fields, so they are not lazy.
- **Page sizes and GitHub timeouts.** Search pages, status chunks and refresh chunks start at **10** (`PAGE_SIZES` = 10, 5, 3); mergeability costs about 0.3 s per PR, so 10 stays well under GitHub's limit. When a page fails with 502/503/504, a GraphQL error that reports a timeout ("Something went wrong while executing your query…"), or a client timeout, the client waits (1 s, then 2 s), drops to the next smaller size for that page and the rest of the query, and tries again: at most 3 tries per page (10 → 5 → 3). Each GitHub request has a 15 s client timeout, so one page gives up after at most 3 × 15 s + 1 s + 2 s = 48 s. Other errors are not retried. When every try times out, the sync fails with a message that names the query and says GitHub timed out, for example `502: GitHub timed out on the search for review requests (3 tries, down to 3 per page). Try again in a minute.`
- **PRs that disappear** from a bucket (merged, closed, or no longer requested) are refreshed once via `nodes(ids:[…])` with the full fragment so their final state is stored. Only rows in a tracked org (or a personal repo with the toggle on) are refreshed. Merged/closed PRs leave the open list at that sync. The list's **Archived and closed** filter still shows them, with a Merged/Closed badge, for `settings.sync.keep_closed_days` (default 7); then they become `hidden`. The same sync closes their active review requests (`pr_merged` / `pr_closed`, §7.4).
- **Closed or merged from the app.** A merge stores `merged` immediately. A close stores `closed` and the time of that close (`pr_close_notes`). The open list drops the row at once. A later search that still says open does not bring a merged row back, and does not bring an app-closed row back unless that search document is newer than the close. A close that sync only observed can still reopen, because GitHub allows that. A real reopen clears the close note.
- `scripts/prn-search-timing.sh` runs the same search and status queries with `gh api graphql` and prints only timings, for checking a heavy account (`--org NAME` once per tracked org, `--user LOGIN` for personal repos, `--sizes "10 5 3"`).

**Fragments** (one GraphQL file per query under `crates/pr-nexus-providers/src/github/graphql/`):

```graphql
# search.graphql
fragment PrListFields on PullRequest {
  id number title url bodyText isDraft state createdAt updatedAt
  author { login } headRefName baseRefName headRefOid
  repository { id owner { login } name isArchived defaultBranchRef { name } }
  labels(first: 20) { nodes { name } }
  reviewRequests(first: 20) { nodes { requestedReviewer {
    ... on User { login name avatarUrl(size: 64) }
    ... on Team { slug name avatarUrl(size: 64) organization { login } } } } }
  assignees(first: 20) { nodes { login name } }
}

# status.graphql: nodes(ids: $ids) { ... on PullRequest { … } }
  id state updatedAt reviewDecision mergeable mergeStateStatus
  commits(last: 1) { nodes { commit { committedDate statusCheckRollup {
    state
    contexts(first: 100) { nodes { … on CheckRun { name status conclusion detailsUrl }
      … on StatusContext { context state targetUrl } } } } } }
  reviewThreads(first: 100) { totalCount nodes { isResolved } }

# refresh.graphql: PrFields = PrListFields + the status fields
```

Unresolved threads come from counting `reviewThreads.nodes[].isResolved == false`. With more than 100 threads, show "100+".

**Polling** (no webhooks: a desktop app has no public endpoint):
- every 3 min while the window is focused, every 15 min while it is unfocused, minimised or hidden in the menu bar, and never after Quit. The next sync is due one interval after the last one ended, with the interval that applies now: focusing the window or saving new intervals takes effect at once, without a sync of its own when the new due time has not passed;
- immediately when a PR detail view opens (that one PR, plus its ownership inputs if `head_sha` changed). The fresh overview is written onto the stored list row — review decision, pending reviewers, checks, mergeability, draft, head, assignees, and thread counts — and the list revision bumps, so the row matches the panel. A later sync or live pass whose document is not newer (`updated_at`) leaves draft, head, base, pending reviewers and assignees in place. It also leaves the status fields (review decision, checks, mergeability, thread counts) in place, unless it started after the detail was stored: CI finishing does not move `updated_at`, so a later status read replaces them. A strictly newer `updated_at` replaces all of them.
- **always** right before any Slack write for the affected PRs (§7.8);
- the manual refresh button in the sidebar footer (§8.2), which also shows sync status: `Synced · 2m ago`, `Syncing my PRs… 42`, `Checking my PRs… 40/132`, or an error such as `Rate limited · resets 14:32` (time from `resetAt`, shown in local time) or `Sync failed · <reason>`.
- One sync at a time. A request that arrives while one runs (the startup sync, the scheduler, the refresh button, setup's Done step) waits for it and returns its status instead of starting a second one.
- After sleep, missed ticks coalesce into one run. The scheduler and the live thread each take one pass when their wait returns, however many intervals the wall clock jumped. The window arms the next poll only after the current one, so a catch-up burst cannot stack.
- Sync and every other app command run off the main thread (Tauri `async` commands that hand blocking work to the blocking pool), so a slow GitHub or Slack call never freezes the window.

**Incremental sync.** A sync is either *full* (a reconcile) or *incremental*.
- **High-water mark.** `settings["sync.mark"]` keeps, per scope (viewer login, personal repos, tracked orgs; lowercased, orgs sorted and deduplicated), the newest `updatedAt` seen, the last full pass, and the last all-open status refresh. It is written only after a pass succeeds, so a failed pass retries the same window. It moves to the newest `updatedAt` stored, never backwards.
- **Full** runs at app start, when there is no mark, when the last full pass is older than 6 h, when the scope changes (viewer or orgs), and on **Full resync** (sync details in the sidebar footer, with a tooltip). It runs the open-PR searches and refreshes local open rows that no search returned, as before.
- **Incremental** runs the same searches with `is:open` dropped and `updated:>=<mark − 5 min>` added (UTC, the overlap covers clock skew and search index lag), split by date buckets exactly like the full search. A hit that is now merged or closed moves its stored row; a closed hit with no local row is ignored.
- **Volatile fields.** `reviewDecision`, `mergeable`, the check rollup, and the merge queue can change without `updatedAt` moving. Every incremental pass re-reads them with `status.graphql` (`nodes(ids:)`, chunks of 10, since mergeability costs about 0.3 s per PR) for open rows whose checks are pending or expected or whose mergeability is unknown. Every 30 min it re-reads all open rows. A status answer whose `state` is final or whose `updatedAt` is newer than the stored row triggers a full `refresh.graphql` for that row. The queue fields ride on that same status query; there is no separate poll. That query also reads the rollup's check contexts (name, conclusion, details URL). The failing ones are cached in `pr_failing_checks` (migration 0016) so the list chip can name them. A payload without contexts leaves the cache as it is. A rollup that is not `failure` or `error` clears it. `refresh.graphql` carries the same contexts, so a full re-read does too.
- **Changed rows only.** A row or repository that matches what is stored is not written. The merge queue is stored beside the row and is updated when its position or phase changes even if the rest of the row matches. A payload that did not ask about the queue leaves the stored queue alone. The sync status carries a `revision` that bumps when stored rows changed and when a live detail or a panel action writes the list row; the list re-reads on a revision change (polled every 500 ms while syncing and every 15 s otherwise, and at once on `pr-nexus://data-changed`). The footer shows `Synced · 3 updated · 2m ago` after an incremental pass that changed rows.
- **Cost.** For about 100 open PRs with nothing changed, a full pass costs about 20 requests and 200 row writes. An incremental pass costs 2–3 requests and no writes (plus 10 status requests on the 30-min refresh).

**Live updates.** Between syncs, a background thread watches the notifications inbox so a pull request is refreshed within about a minute of a change. It is on by default (`live.enabled`, Settings → Schedule) and only ever reads: threads are never marked as read and no PATCH or PUT is sent.

- **Inbox poll.** `GET /notifications?all=true&participating=false` with `If-Modified-Since` set to the last `Last-Modified`. An unchanged inbox answers 304, which does not count against the rate limit. `all=true` includes threads the user already read on the web, since those pull requests changed too. The next poll waits for `X-Poll-Interval`, never less than 60 s. Up to 3 pages are followed while every thread on a page is new.
- **Targeted refresh.** Threads newer than the stored watermark whose subject is a `PullRequest` (`…/repos/{owner}/{repo}/pulls/{n}`) are coalesced by pull request and each one is read with one GraphQL `repository.pullRequest` query, one at a time. Other subjects are ignored. A row already stored keeps its involvement plus anything the thread's reason adds (`review_requested`, `author`). A pull request not stored yet is added only when it is open, in a tracked org (or personal and opted in), and the viewer is involved. Only changed rows are written, and a change bumps the list revision.
- **Watermark.** `live.mark` stores `Last-Modified` and the newest thread `updated_at` handled. It is saved only after every targeted refresh succeeds, so a failure re-reads rather than skips. The first run starts at the current time: the start-up full sync covers the backlog.
- **Pending checks.** Open pull requests whose checks are pending or expected have their status re-read with the batched status query (10 per request) every 90 s while the window is focused and every 5 minutes otherwise. A status that finished or moved beyond its checks triggers a targeted refresh.
- **Focus.** Coming back to the window after more than 60 s away runs an incremental sync, at most once per 30 s.
- **gh CLI.** `gh auth token --hostname github.com` runs with stdin closed and a 90 s timeout, so a macOS keychain prompt can be answered. The binary is looked up on PATH, then via the login shell (`$SHELL -l -c 'command -v gh'`, 3 s, once per run; apps started from Finder or the Dock get a minimal PATH), then in install places: `/opt/homebrew/bin`, `/usr/local/bin`, `/home/linuxbrew/.linuxbrew/bin`, `~/.local/bin`, `/usr/bin`, `/snap/bin`; on Windows `%ProgramFiles%\GitHub CLI`, `%LOCALAPPDATA%\Programs\GitHub CLI`, WinGet links and scoop shims. The wizard says "GitHub CLI (gh) not found…" or "gh found at <path> but not logged in. Run `gh auth login`…" rather than an OS error.
- **Tokens.** gh CLI and OAuth tokens and classic PATs with `notifications` or `repo` work. Fine-grained PATs and GitHub App tokens are recognised by prefix and never polled; a 403 or 404 from the inbox, or a classic token without the scope (`X-OAuth-Scopes`), disables the inbox poll once with "Live updates unavailable with this token type: falls back to periodic sync" (or a scope note) in the sync details panel, without toasts or retries. Pending checks still refresh. Signing in with another token re-enables it.
- **Failures.** Errors back off from 60 s to 15 minutes; a rate limit waits for its reset. Live work pauses with scheduled polls under 10% of the budget and skips a pass while a sync is running.
- The sync details panel shows "Live updates on · checked 2m ago", "Live updates off", or the reason it is unavailable.

**Rate limits.**
- Read `rateLimit { remaining resetAt cost }` in every GraphQL query and the REST `x-ratelimit-*` headers.
- Store them in `sync_state`.
- When remaining is below 10% of the limit, skip scheduled polls until `resetAt`; manual and pre-send refreshes still run.
- On a secondary limit (403/429 with `retry-after`), back off exponentially starting at `retry-after` (each wait at most 2 min) and retry the page, up to 3 times; then return `RateLimited{secondary:true}`.
- A spent primary limit (403/429 with `x-ratelimit-remaining: 0` and no `retry-after`, or a GraphQL `RATE_LIMITED` error) is not retried: it returns `RateLimited{secondary:false}` with `reset_at` from `x-ratelimit-reset` (for GraphQL without the header, the last known `resetAt`).
- Send at most 4 concurrent requests per host. A secondary rate limit (403/429 with `retry-after`) is waited out before the request is retried.

**Ownership inputs.** These are fetched lazily: for PRs the user opens or selects for a request, plus a capped post-sync pass for BLOCKED PRs with no review decision (below). They are cached in `ownership_cache` keyed by `(head_sha, base_ref, codeowners_oid)`.

| Input | Source | Failure → |
|---|---|---|
| Changed files | GraphQL `files(first:100)` paginated; cap 3000 (GitHub's own limit) | `truncated=true` → confirmation (§7.1) |
| CODEOWNERS | `repository.object(expression: "<base>:.github/CODEOWNERS")`, then `CODEOWNERS`, then `docs/CODEOWNERS`, aliased into one query. The first hit wins (GitHub order). | not found → no CODEOWNERS (user must pick teams) |
| Code-owner requirement | REST `GET /repos/{o}/{r}/rules/branches/{base}`: `pull_request.parameters.require_code_owner_review`. This returns the rules that **actually apply** to the branch, including org rulesets, and replaces the skill's hand-written ruleset matching. | error → `Unknown` |
| Classic branch protection | REST `GET /repos/{o}/{r}/branches/{base}/protection/required_pull_request_reviews` | **403/404 for non-admins is normal** → treat as `Unknown`, not `False` |
| Classic protection without admin | GraphQL `baseRef.refUpdateRule.requiresCodeOwnerReviews`, readable with write access | Only `true` is evidence. `false`, null, or an error proves nothing |
| Effective approvals | `latestOpinionatedReviews` (fragment) | — |
| Team membership | REST `GET /orgs/{org}/teams/{slug}/members` (paginated), cached 24 h | 403 → attribution unknown for that team |

`codeowners_required` = `True` if any source says true. It is `False` if `rules/branches` says false **and** protection is known to be false or absent (404 when the caller is an admin). Otherwise it is `Unknown`.

**Probe, inputs, and cache (M9).**
- Each resolve starts with one GraphQL **probe**: `headRefOid`, `baseRefName`, the three aliased CODEOWNERS blobs (`oid`, `text`, `isTruncated`), `latestOpinionatedReviews(writersOnly:true)` with `onBehalfOf`, `viewerPermission`, and `baseRef.refUpdateRule.requiresCodeOwnerReviews`. A truncated CODEOWNERS blob is a load error, not a partial file.
- The probe gives the cache key `(head_sha, base_ref, codeowners_oid)`. Files, `rules/branches`, and protection are fetched only on a cache miss, and those three reads run together (still under the 4-request gate). Team membership lookups for one resolve also run together, at most 4 at a time. A cached PR whose inputs match costs one probe.
- The probe is stored with the inputs. Opening a PR whose head and base still match, and whose teams that need a membership check have a fresh 24 h member cache, rebuilds the report without a probe. The single-PR review dialog paints from that row, or the 2-minute session copy filled by the detail panel, without waiting on a probe. When neither is stored it paints from the pull request's requested reviewer teams already in the database. A background resolve updates the suggested channel only when the teams change, and never after the user has picked a channel. Send, sync, and an explicit resolve still probe, because reviews change without a new head.
- Team membership is fetched only for candidate teams whose approvals lack `onBehalfOf`, at most 20 teams per resolve, and cached 24 h in `team_members_cache`. 403/404, more than 10 pages, or a transient error give attribution unknown for that team. Only complete lists are cached. Rate-limit and auth errors stop the resolve.
- Classic protection that the caller cannot read stays `Unknown` and never turns the requirement into `False`. A 404 means "absent" only when `viewerPermission = ADMIN`.
- **Null review decision.** When `mergeStateStatus = BLOCKED`, `reviewDecision` is null, and nothing else blocks, readiness depends on the code-owner status from the cache. A code-owner review known to be pending gives Ready with the BLOCKED note. An unknown status gives Unknown (§7.1). A known non-pending status gives the generic BLOCKED Unknown.
- The list reads cached facts only. Opening the PR detail resolves that PR off the UI thread. After each sync, PRs whose list readiness is the null-decision Unknown are resolved too, at most 10 per sync. A PR already resolved for its current head and base is not resolved again until either changes, even when its status stayed unknown. A rate-limit or auth error stops the pass. This keeps the null-decision rule from leaving the list Unknown until each PR is opened.

## 7. Slack review-request workflow (reimplementation of `request-slack-review`)

This is the core feature. It ports the skill's scripts (`resolve-pr.py`, `resolve-owners.py`, `resolve-codeowners.py`, `lookup-channel.py`, `upsert-mapping.py`, `build-review-message.py`) to `pr-nexus-core::review`. **Port the skill's unit tests (`test_helpers.py`) as Rust golden tests first** (M3/M4), then apply the Δ fixes marked below, each with its own test.

### 7.1 Readiness gate

Computed from synced fields. Re-computed in the pre-send refresh.

| Condition | Result | Reason text (shown verbatim) |
|---|---|---|
| state Closed/Merged | Blocked | `PR is closed` / `PR is merged` |
| isDraft | Blocked | `PR is a draft` |
| mergeStateStatus DIRTY or mergeable CONFLICTING | Blocked | `PR has merge conflicts` |
| mergeStateStatus BEHIND | Blocked | `PR branch is behind the base branch` |
| any check fail/cancel/timeout/action_required | Blocked | `check <name> is <bucket>` |
| any check pending/queued/in_progress | Blocked | `check <name> is pending` |
| a human's latest opinionated review is CHANGES_REQUESTED | Blocked | `human reviewer <login> requested changes` |
| mergeable UNKNOWN, merge state UNKNOWN/HAS_HOOKS/UNSTABLE | Unknown | `GitHub mergeability is unknown` … |
| mergeStateStatus BLOCKED and only reviews are missing (definition below) | **Ready** (intentional deviation, see below) | note: `GitHub reports BLOCKED: waiting for reviews` |
| mergeStateStatus BLOCKED, `reviewDecision` null, otherwise clean, code-owner review status not known yet | Unknown | `GitHub reports BLOCKED with no review decision; code-owner review status is unknown` |
| mergeStateStatus BLOCKED otherwise | Unknown | `GitHub reports BLOCKED for a reason other than missing reviews` |
| file list truncated (≥3000) | Unknown | `PR file list may be truncated (≥3000 files); confirm additional owners` |
| evidence fetch failed | Unknown | the provider error |

- **Blocked** PRs: the Slack action button (§7.7) is disabled and the tooltip lists the reasons. Blocked PRs cannot be overridden in v1. The skill says "never override".
- **Slack requests and failing checks.** The list table above is unchanged: a failing, cancelled, timed-out, or action-required check still makes the row Blocked. A Slack request treats that same check as a note (`#N has failing checks.`) and still includes the PR. A branch behind its base (`PR branch is behind the base branch`) is a note too (`#N is behind <base>.`): the list row stays Blocked, but the request, the bulk request or bump, and the agents' `request_reviews` still send it. A pending check, a draft's other blockers, conflicts, requested changes, and a closed or merged PR still leave it out of the send. A draft stays a warning and is still sent.
- **Send anyway for running checks.** A pending check is the only blocker the user can send past, one click at a time, and only in the app. The single dialog (and its per-CODEOWNERS-line form) sends as usual; when the PR is held only by pending checks, the backend refuses with kind `checks_pending` and `Check ci is still running. Nothing was sent.` (`Checks ci, lint are still running. …` for several). Nothing is marked ready and nothing is posted. The dialog keeps the preview and the channel, shows that text in an amber note with `Click “Send anyway” to request the review now.`, and the primary button reads **Send anyway** (**Bump anyway** for a bump, **Mark ready & send anyway** for a draft, **Send N messages anyway** for several cards). The next click sends again with `allow_pending: true`; that lets pending checks through and nothing else, so conflicts or requested changes still refuse as before. Picking another channel starts over with the normal button. The bulk dialog includes such a PR by default (opt-out): it sends `include_pending: true`, the PR joins its channel's message, and its number on the card carries a small `Checks running` badge and a **Leave out** link. **Leave out** plans again with that PR id in `BulkRequest.exclude_pending`; the PR moves to the Skipped list as `#N title: check ci still running`, with a `Checks running` tag, a `Left out` tag and an **Add to message** button that clears it from `exclude_pending`. The send repeats the same flags. The Send count follows the messages that remain. Mark ready still happens first, as in §7.7. Controls that bring a skipped PR into a message say **Add to message**, not "Send anyway", since nothing is sent until Send. MCP `request_reviews` and the other agent tools never set `allow_pending` or `include_pending`: a PR with running checks stays in `skipped`, as before.
- **Unknown** PRs: the preview shows the reasons and requires an explicit "I confirm only reviews are missing" checkbox. The confirmation is scoped to `(head_sha, reasons)`. If either changes, the confirmation is invalidated.
- **Δ BLOCKED: intentional deviation from the skill (decided by the owner).** The skill marks every `BLOCKED` PR as Unknown. Nearly every PR that waits for review reports `BLOCKED`, so the skill asks for confirmation on almost every request. PR Nexus treats a `BLOCKED` PR as **Ready** when only reviews are missing:
  - `reviewDecision = REVIEW_REQUIRED` (or null with code-owner review pending);
  - `mergeable = MERGEABLE`;
  - the check rollup is SUCCESS, with every check passing, neutral, or skipped;
  - no blocking row above applies (not a draft, not behind, no changes requested).

  The PR detail and preview show a note: "GitHub BLOCKED: waiting for reviews". Any other `BLOCKED` stays Unknown. Other GitHub requirements (e.g. signed commits, deployments) can still hide behind `BLOCKED`. The owner accepted that risk: the worst case is a review request that arrives slightly early. Golden tests must cover both branches.
- **`review.blocked_review_required_is_ready`** (default `true`, §7.12) gates the deviation above. `decide_readiness_with(snapshot, flag)` keeps the Ready note when the flag is true. When the flag is false, that same PR is Unknown and the note is a reason, which is the skill's behavior. Callers read the setting from the store; the function stays pure.
- **Check buckets:** SUCCESS, NEUTRAL, and SKIPPED pass. Only a check rollup with real items counts. "No checks at all" is Unknown (`no CI checks reported`).

### 7.2 Ownership: CODEOWNERS + branch rules, never requested reviewers

`requested_reviewers` are shown in the UI and **never** used as owners. Owners come only from CODEOWNERS matched against changed files, plus the code-owner requirement from rules/protection.

**CODEOWNERS parsing** follows GitHub semantics. The **last matching line wins**.

Δ fixes vs the skill (each one gets a test):
1. **Keep the team org.** `@acme/team-a` → `TeamRef{org:"acme", slug:"team-a"}`. The skill drops the org, which breaks cross-org teams and the mapping key.
2. **Anchoring.** A pattern with a slash at the start or in the middle is anchored at the repo root. A pattern without a slash matches at any depth. `docs/*` matches `docs/a.md` but **not** `docs/sub/a.md`. The skill matched nested files. `**` follows gitignore rules. A trailing `/` matches the whole directory.
3. **Empty owner list resets.** A line with a pattern and no owners un-owns the matching paths. The skill ignored such lines.
4. **Inline comments.** Text after ` #` is a comment. Escaped `\#` stays literal.
5. User owners (`@login`) and emails are parsed and kept in `users_ignored_for_slack`. They are never mapped to channels. A user owner still satisfies the CODEOWNERS line when that login approved.

**Slack requests cover each CODEOWNERS line.** The partition above still drives the detail panel. A Slack request uses a separate set: one group per distinct owner set of a last-match line on the changed files. Identical owner sets, in any order or case, are one group. An empty owner line adds no group. A group drops out when any of its teams or user owners already approved, or when a team selected for another group is also an owner of this one. Each remaining group proposes one team. The default is the first team on the line that has a Slack channel id. The preview lets the user pick another team from that line; the button names the team, and the card header is the channel that Send posts to. Two lines with two teams each propose two sends. Sends for the same pull request and the same channel are one message. A group whose teams have no channel id is still a send card: the grey sentence (`No Slack channel is saved for @acme/team-a or @acme/team-b.`) sits on the card, and the card's channel picker is the same one as the review destination (search by name, or enter an ID). The card is left out of the send until a channel is picked, the button counts only the cards that will be posted, and the user can remove the card. A checkbox on that card, on by default, saves the picked channel as that team's user mapping. Every send card's header is the channel that will be posted to; clicking it opens the same picker and the send follows the new channel. An active request in one channel makes that channel a bump and does not drop the other groups. When CODEOWNERS did not load, the request keeps the coverage teams (or the candidates when coverage is empty).

**Partition** (same as the skill):
- `exclusive` = teams that are the *sole team owner* of at least one changed path.
- `coverage` = exclusive teams, plus every team owning a path that no exclusive team covers.
- `optional` = all other team owners. They co-own paths that are already covered.

**Approval attribution** (removes teams that have already approved).
- Count only the current effective `APPROVED` reviews from `latestOpinionatedReviews`, where the author is a `User` (not a Bot) and not the PR author.
- An approval is attributed to a team when the review carries `onBehalfOf` for that team (positive evidence), **or** the reviewer is a verified member of the team (via `team_members_cache`).
- A verified member of several candidate teams satisfies each of them.
- With required code owners, GitHub wants one approval per CODEOWNERS line, from any owner on it. A code-owner review is pending while one of those lines has no approval, not while one of its teams has none.
- If membership cannot be fetched, that team goes into `attribution_unknown`. That means confirmation is needed, not that the team has not approved.

**`decide_owners`.** This is a pure function: `(PullRequest, Readiness, Ownership, Tri, approvals, membership, user_team: Option<TeamRef>) -> OwnerDecision`. It is a straight port of `resolve-owners.py::decide_owners`:
1. `candidates` = `[user_team]` if the user picked a team. Otherwise `coverage ∪ optional`.
2. `approved` = candidates with an attributed approval. `remaining = candidates − approved`.
3. If `codeowners_required ∈ {True, False}` and CODEOWNERS loaded: `mandatory = coverage` and `optional = optional`. Optional teams, or no team at all, set `needs_user_choice`. (False still routes to coverage teams, with a rationale note.)
4. If CODEOWNERS failed to load: `needs_user_choice`, and the user picks teams.
5. If `codeowners_required = Unknown`: coverage becomes `routing_hints` (pre-checked in the picker, but the user must confirm).
6. File list truncated: `needs_user_choice`, readiness is Unknown, and the user is asked about other owners.
7. Remove approved and uncertain teams from mandatory, optional, and routing hints.
8. `no_op` = ready ∧ candidates ≠ ∅ ∧ remaining = ∅ ∧ no attribution unknowns ∧ not truncated. The UI shows "All owning teams approved ✓", and Request is disabled.
9. Blocked → no targets. Unknown readiness or attribution → `confirmation_required`, and targets = remaining after confirmation. Otherwise `post_to = mandatory`.

`OwnerDecision` stores all of these lists plus a `rationale: Vec<String>`. The preview shows the rationale in a collapsible "Why these teams?" block.

### 7.3 Channel lookup

For each target team:
1. Effective mapping (§7.5): match `(org, slug)`. The row carries its `slack_workspace`, which selects the Slack account and token used for every later call for this team.
2. Otherwise match `(org, team_name)` exactly. This covers rows that are filled in only by name.
3. A row with `slack_channel_id`: use it. Check it once per session with `slack_search_channels`, which returns the archive status. If the channel is **archived**, refuse to post and open the picker with a banner: "#x is archived — pick its replacement. It will be saved as your correction." (The skill followed redirect messages by hand. The app does not parse "moved to" messages; the saved correction replaces the old channel.)
4. A row with only `slack_channel_name`: resolve it through the cached channel list (`slack_list_user_channels`, public+private, archived hidden; `slack_search_channels` for channels the user is not in). The user confirms the match once, and it is saved as a user row with an ID.
5. No row, an empty row, or `disabled=1` → the **channel picker**. It is **scoped per workspace**: a workspace switcher (one tab per connected workspace) defaults to the row's workspace, else the last workspace used. It shows a searchable list from `slack_channels_cache` for that workspace only, plus a "paste channel link/ID" fallback (the workspace is detected from the link's domain). The choice is saved as a user correction unless "just this once" is ticked.
6. Never invent a channel ID. Never post to `@channel`/`@here`.

Channel IDs are only unique within a workspace. Every lookup, dedup, post, and cache key is therefore `(workspace, channel_id)`, never `channel_id` alone.

The mapping **starts empty**: no company data ships with the app or the repo. Most teams get a channel on first use through the picker, or in bulk through CSV import (§7.5). The picker and correction flow is therefore the main path, not an edge case.

### 7.4 Review-request state: source of truth, discovery, lifecycle

The app must always know whether a PR already has a review request. **`review_requests` is the source of truth.** `review_messages` is only the message log.

**How rows get created**
- **`source='app'`.** A successful top-level request post inserts one `active` row per (PR, workspace, channel), pointing to the posted message's `ts` (`root_ts`) and permalink.
  - A bump updates the matching active rows: `last_bumped_at = now`, `bump_count += 1`. It never creates a row.
  - If the bump fell back to a new top-level message (§7.9, >3 roots), the old rows are closed as `superseded` and new active rows point to the new message.
- **`source='discovered_via_search'`.** Requests posted outside the app (by hand, or by the skill) are found with the Slack MCP search tools (`slack_search_public`, then `slack_search_public_and_private` when the channel may be private; always `include_bots=true`, sorted by timestamp) and stored the same way.
  - When it runs: in the background, once per open authored PR that has no active request, per connected workspace, at most every 24 h (`discovery_runs`), throttled to 10 calls/min per workspace (search has special rate limits, §7.11). It also runs right before opening the preview for any selected PR with no active row (bypassing the 24 h cooldown), and when the user clicks "Search Slack".
  - Background query (the target channels are not known yet): `"github.com/ORG/REPO/pull/N"` across the workspace. Pre-preview query, once channels are resolved, uses the skill's exact template: `in:<#CHANNEL_ID> "github.com/ORG/REPO/pull/N"`.
  - Match hits whose text contains `https://github.com/ORG/REPO/pull/N` followed by a non-digit or end of text (`/pull/4` must not match `/pull/42`). Keep only hits in channels that some mapping row points to, or that the user picks in the preview.
  - Per (PR, workspace, channel), the oldest matching top-level message is the root: the hit's `thread_ts` if it is a reply, else its `ts`. `requested_at` = root time. Later matching messages in the same thread count as bumps (`last_bumped_at`, `bump_count`).
  - A hit whose root matches a **closed** row is ignored. The `UNIQUE` key prevents resurrection, so a dismissed request stays dismissed.
  - If the search scopes are missing (`search:read.public`), discovery is skipped and the PR shows "Slack history: app only". Without `search:read.private`, only public channels are searched.

**When a request stops being active (closed).** This decides whether the action is Request or Bump.

| Event | Effect |
|---|---|
| The PR is merged or closed (seen by sync) | all its active rows → `pr_merged` / `pr_closed` |
| The user clicks **Dismiss request** (PR detail, per channel) | that row → `dismissed`. The next action for that channel is a new Request. |
| A new top-level message is posted to the same (workspace, channel) for this PR (user chose "new top-level message", or the >3-roots fallback) | old row → `superseded` |
| The channel is archived (seen by the archive-status check, §7.3) | row → `channel_archived`. The next action is a Request to the replacement channel. |
| All owning teams approved | **Not closed.** The action is disabled ("All owning teams approved ✓"). |
| New commits after approval, or the approval is dismissed | **Not closed.** The request stays active, so the action is **Bump**: the re-review belongs in the same thread. |
| The PR is reopened | Closed rows stay closed. The next action is a Request. |

There is no age-based expiry. An old request is still the right thread to bump; the label shows its age.

**What the UI shows.** For each PR, the newest active row per channel gives: "requested 3d ago · bumped 1d ago (2×) in #team-a-reviews · Open in Slack". The list shows the compact indicator `Requested 2d ago · bumped 5h ago ↗` (§8.2).
### 7.5 Mapping store: imported + user layers, CSV import/export

- The mapping starts **empty**. It is filled by CSV import, by the channel picker, and by corrections in the preview. Nothing is bundled or committed.
- Two layers in `team_channel_mappings`:
  - `imported`: rows from a CSV import in `replace` mode. A new `replace` import swaps them out wholesale.
  - `user`: corrections made in the app, or a CSV imported in `merge` mode. A `replace` import never touches them.
- **Precedence: a user row beats an imported row for the same `(org, slug)`, whatever the workspace.** One team maps to one channel in one workspace. A user row with `disabled=1` is a tombstone that hides the imported row. Org, slug, and team name match without regard to ASCII case, like GitHub handles (`@Acme/Team-A` finds `acme,team-a`). Lookup is one SQL query:
  `SELECT … ORDER BY layer='user' DESC LIMIT 1` on slug, then on name.
- **Δ vs the skill:** in the skill, `~/.slack-team-channel-mapping.csv` *replaces the whole bundled file* (`home_override_replaces_bundled`), so a sparse home file hides every bundled row. Row-level layering fixes that: a re-import of the team's shared CSV keeps your corrections.
- **Δ:** the skill's `upsert-mapping.py` writes CSV columns in a nondeterministic order (it builds them from a Python `set`). PR Nexus always exports this fixed header:
  `github_org,github_team_slug,github_team_name,slack_channel_name,slack_channel_id`
  plus an optional 6th column, `slack_workspace` (a workspace domain). The skill's 5-column CSV imports as is. On import, rows without a workspace get the **target workspace the user picks in the import dialog** (required when any row lacks one). The choice is a select of the connected workspaces, shown as name and host (`Acme (acme.slack.com)`), with an expired sign-in still listed and marked "needs sign-in"; its value is the domain. One workspace is preselected; with several, the last one used (kept per machine), else the first. With none connected the select is disabled and links to Settings → Slack (wizard: back to step 5), and Preview stays disabled unless the CSV has a `slack_workspace` column. The row editor in Settings → Mappings uses the same select and keeps a row's workspace that is no longer connected. A host or URL in the CSV (`acme.slack.com`) is stored as its domain. A domain with no connected Slack account still imports. That row shows "workspace not connected" and is skipped when sending.
  The export quotes with RFC 4180 rules and sorts rows by `(org, slug)`, so exports are diff-friendly.
- **Tombstones do not survive CSV.** A user row with `disabled=1` is omitted from every export mode (`effective`, `user`, `imported`). The CSV has no disabled column, and import always writes `disabled=0`. Exporting and importing therefore cannot recreate a tombstone. The row stays in SQLite until the user deletes that user-layer row in the app.
- Import modes:
  - `replace`: delete imported rows, then insert.
  - `merge`: upsert into user rows; empty cells do not overwrite non-empty ones.
  - A dry-run diff is shown before applying: added, changed, unchanged, and rows that the user layer shadows.
  - Unknown columns are an error. Missing optional columns default to empty. A non-empty cell past the header's last column is an error for that line; trailing empty cells are ignored.
- **CSV source.** The text is pasted, or loaded with **Choose file…** (wizard step 6 and Settings → Mappings). That button opens the native open dialog through `tauri-plugin-dialog` (filters: CSV, All files) and only returns a path to the webview; the `read_mapping_file` command reads it in Rust (regular file, at most 1 MiB, UTF-8, a leading BOM dropped) and fills the CSV box with the text and the file name. The usual import commands then parse and validate it, so a file and a paste fail the same way. The app has no `fs` plugin scope.
- Export modes: `effective` (merged view), `user` (corrections only, for backup), and `imported`.
- **No company data in the repo.** Test fixtures use made-up orgs, teams, and channels (`acme`, `team-a`, `#team-reviews`). The CSV parser is tested on those fixtures (header, column count, unique `(org, slug)` ignoring case, `C…`/`G…` ID shape).
- The settings UI has a mappings table with filters (org, empty channel, overridden) and inline edits that write user rows (the channel is set with a picker, see §7.7 "Mapping editor"). It has a "Reset to imported" action per row, which deletes the user row.

### 7.6 Message text: byte-exact port of `build-review-message.py` (MUST)

`pr-nexus-core::review::message::build(mode, items: &[(title, url)], requester: Option<&str>, extra: Option<&str>) -> Result<String, CoreError>`. An empty item list, an empty title, or a URL that does not start with `http` is `Err`. Rules:
- Titles and URLs are `trim()`med. An empty title is an error. A URL must start with `http`.
- Every `{title}` below is rendered as a Slack inline code span, `` `title` ``, so Markdown characters in it (`_`, `*`, `~`, `[`…) show literally. Backticks inside the title become `'`; a title that is already wrapped in backticks is not wrapped twice. `&`, `<`, `>` stay raw on the MCP path (literal inside a code span) and are entity-escaped by the Web API fallback.
- Lines are joined with `\n`. Then `rstrip()` all trailing whitespace and append exactly one `\n`.
- `who` = `" (" + requester + ")"` if a requester is set, else `""`.
- `extra` (trimmed) is appended after one blank line.
- A single item uses the single-PR form. Two or more items use the batch form.

Single request:
```text
Hello team
Could someone please review {title}?{who}
{url}
Thanks!
```
Single remind. **The requester is never included.** The skill computes `who` and then drops it. Keep that behavior (default D6).
```text
Hello, I'm still looking for a review on {title} when you have a moment :pray:
{url}
Thanks!
```
Batch request:
```text
Hello team
Could someone please review these pull requests?{who}
- {title1}
{url1}
- {title2}
{url2}
Thanks!
```
Batch remind (no requester):
```text
Hello, I'm still looking for a review on these pull requests when you have a moment :pray:
- {title1}
{url1}
…
Thanks!
```

- The bare URL always sits on its own line. Never use `<url|title>` or Markdown links; the only formatting is the title's code span.
- Golden tests: fixtures were generated by running the Python script (`uv run scripts/build-review-message.py …`) for about 12 cases: single/batch × request/remind × requester/extra, unicode, titles with `&<>`, and whitespace. Commit the expected outputs under `crates/pr-nexus-core/tests/fixtures/messages/`. Rust output must equal them byte for byte. They now differ from the script only by the backticks around each title.
- **Wire format: standard Markdown for `slack_send_message`.** The MCP send tool takes standard Markdown, not Slack mrkdwn, and converts it on the server. The skill sends the script's stdout **unchanged** through that same tool, so the golden text already is what the tool expects: plain lines, `• {title}` as a bullet item, bare URLs on their own line (auto-linked), and `:pray:` as an emoji shortcode.
  - **Slack-native bullets.** The tool's Markdown converter does not let a `- ` list interrupt a paragraph: the first item was glued to the line above with a stray `*`, and only later items became bullets. `message::slack_bullets` therefore rewrites every line that starts with `- ` or `* ` (after optional indentation) to `• `, as the last step of `build_with`. The converter reads `• ` as a list marker with the same rule, so the first bullet of a block also gets a blank line before it when it follows a text line (`...requests?\n\n• ...`). This covers the default and custom templates, single and batch, request and bump, and the MCP `request_reviews` tool. The note is appended after `build_with`, so `lifecycle::with_note` and the bulk note block apply the same rewrite to it, and the dialog preview (`withNote`) mirrors it. The golden fixtures keep the script's `- `; the test compares them after the same rewrite.
  - `review_messages.text`, the preview, and the sent text are the same string (`wire_text` is the identity).
  - **No mrkdwn entity escaping** (`&amp;`, `&lt;`, `&gt;`) on the MCP path; it would show literally. That escaping belongs to the Web API fallback only (§7.11).
  - Titles are code spans, so no title escaping or Markdown-character warning is needed. Earlier builds warned on any title with `_ * ~` etc.; that warning is gone. The optional note is the sender's own text and is sent as written.
  - The preview renders the same Markdown subset that Slack shows.
- `settings.review.requester` defaults to empty, so no requester is added, matching the skill's default.

#### Customizable templates (Settings → Slack → Message templates)

The four forms above are the **default** templates; with no customization the output is byte-identical to the golden fixtures. Each form, plus the batch item, can be edited in Settings → Slack → Message templates, with a **Reset to default** per template and a live preview under each editor (a sample PR titled `fix: handle user_id in `parser`` shows the code-span rules; rendered by the core builder through the `preview_message_template` command and shown with the same renderer as the preview modal).

`message::build_with(templates, mode, items, requester, extra)` renders them; `build` is `build_with` with the defaults. Every message built for the preview modal, request, bump, batch request/remind, and the MCP tools that post review requests uses the saved templates.

| Template | Setting key | Default |
|---|---|---|
| Single request | `review.templates.single_request` | `Hello team\nCould someone please review {title}?{who}\n{url}\nThanks!` |
| Batch request | `review.templates.batch_request` | `Hello team\nCould someone please review these pull requests?{who}\n{items}\nThanks!` |
| Single reminder | `review.templates.single_remind` | `Hello, I'm still looking for a review on {title} when you have a moment :pray:\n{url}\nThanks!` |
| Batch reminder | `review.templates.batch_remind` | `Hello, I'm still looking for a review on these pull requests when you have a moment :pray:\n{items}\nThanks!` |
| Batch item | `review.templates.item` | `• {title}\n{url}` (a saved `- ` or `* ` item is sent as `• `) |

An absent key is the default; Reset deletes the key.

Placeholders:
- `{title}`: the trimmed title as an inline code span (rules above).
- `{url}`: the trimmed URL.
- `{who}`: `" (" + requester + ")"` or empty. `{requester}`: the raw requester or empty. Reminders receive the requester too, so a custom reminder may use `{who}`; the defaults do not, which keeps D6.
- `{count}`: the number of PRs in the message.
- `{items}` (batch templates only): each PR rendered with the item template, joined with `\n`.
- `{{` and `}}` are literal braces.

Validation (on save, and in the preview): an unknown placeholder, a placeholder not available in that template (`{items}` in a single or item template, `{title}`/`{url}` in a batch template), an unclosed `{` or a stray `}` is an error; single and item templates must contain `{url}`, batch templates must contain `{items}`. The error is shown inline and the save is refused. The post-processing is unchanged: trailing whitespace trimmed, exactly one trailing `\n`, the optional note after one blank line.

### 7.7 One contextual action: Request review or Bump request

There is never a separate Request button and Bump button. **In the list**, rows have no action buttons; the floating bar's single **Request / bump on Slack** action applies to the selection (§7.9), and rows only show a request indicator with a link to the original message (§8.2). **In the PR detail**, one contextual button covers the single-PR case. Its label comes from `SlackAction` (§4.1):
- **Request review**: the PR has no active `review_requests` row.
- **Bump request**, next to `requested 2d ago · bumped 5h ago`: the PR has at least one active row.
- **Disabled** with a tooltip: Blocked readiness, all owners approved, not authored by you (D4), or no Slack workspace connected. In bulk, such PRs are not refused at selection time; the preview lists them as skipped.

The preview decides per channel. A PR with an active request in one channel and a newly needed owner team in another channel gets a bump in the first and a request in the second.

**One send per CODEOWNERS line.** When more than one group still needs an approval, or a group is not exactly one team, the single-PR dialog uses the same plan as bulk (§7.2, §7.9): one card per channel, a compact team switch on a line with several teams, and a send card with the channel picker for a line with no mapped channel. That card shows the grey sentence, is not sent until a channel is picked, and can be removed. Send posts each remaining card to the channel the card shows. When one card fails, the cards already posted leave the dialog, the error stays, and Send posts only what is left. The header is that channel; clicking it changes the destination with the same picker, and cards that then share a channel for one pull request are one message. One pending group with exactly one team keeps the single channel picker. A bump still reuses the thread in the channel that was selected. An earlier request in one channel does not hide the other lines. A mapping that moved since the last request still defaults to a new request in the mapped channel; the old thread is an explicit pick.

**Remapped channel.** Channels are matched by channel id, never by name. When a team's mapping now points to another channel than the one holding the PR's active request, the default is a **new top-level request in the mapped channel**; the old thread is not bumped. The preview (single and bulk, both modes, and the MCP `request_reviews` tool, which shares the bulk planner) says so on the card: "Channel changed since the last request: new request in #new for #N. The old thread in #old is not bumped." In the single dialog the old thread stays available as an explicit pick (`old thread · no longer mapped`); picking it shows a bump whose header names the old channel. Every header, 24 h warning and send uses the same target (`channel_id` + workspace), and Send re-plans and refuses a preview whose fingerprint no longer matches.

**Channel names come from the id.** The channel id is the single source of truth. Wherever a channel is shown for a send (bulk card header, single dialog, warnings, the stored request and so Activity) its name is read from Slack by id through the read-only client (`channel_info`; with the Slack MCP server this is the `Channel: #name (C…)` header of a one-message `slack_read_channel`). A successful read is kept in memory for 30 minutes and in `slack_channels_cache` for 24 hours; a failed read is remembered in memory for 2 minutes and does not replace a good row. The stored mapping or request name is used only when both caches miss, the lookup fails, Slack gives no name, or the app is offline. The bulk card header shows the name only; the raw id is in the name's tooltip. A send still checks that the signed-in workspace can see the channel id.

**Mapping editor.** A row's channel is set with one channel picker (the review dialog's `TargetCombobox`, channels only), which sets the id and the name together. "Enter an ID" stays as an advanced fallback: it takes the id alone and reads the name from Slack (`slack_channel_names`); if Slack can't name it the row keeps no name and sends still go by id. Settings reads the current name of every mapped channel id; a row whose saved name differs shows an inline warning, "Saved name #x doesn't match this channel (#y)", with **Pick the channel again**, which opens the row's picker. Nothing is rewritten automatically.

| | Request (per channel) | Bump (per channel) |
|---|---|---|
| When | no active row for this (PR, workspace, channel), or the user picks "new top-level message instead" in the preview | an active row exists for this (PR, workspace, channel) |
| Text | request template (§7.6) | remind template |
| Slack call | `slack_send_message(channel_id, message, unfurl_app_links=true)` | `slack_send_message(channel_id, message, thread_ts=<root_ts>, reply_broadcast=<review.bump_broadcast>)`: by default posted in the thread **and** in the channel, same as the skill |
| Stored | `review_messages(kind='request')` + new active `review_requests` rows (`source='app'`) | `review_messages(kind='bump', thread_root_ts=<root>)` + `last_bumped_at`, `bump_count` on the active rows |
| Guard | — | Warn (not block) if the last request or bump in this channel is less than `review.min_bump_interval_hours` old (default 24, default D12). |

Because bumps use `reply_broadcast=true` by default (`review.bump_broadcast`, §7.12), Slack also shows each bump in the channel or DM history: `slack_read_channel` lists it as a top-level message while the root reports `Thread: N replies`. This is intended (the skill does the same), not a duplicate post. Warnings and toasts name a DM target `DM` (or `DM · name`), never `#D…`. A successful single send closes the dialog and shows a toast (`Review requested in acme · DM`, with **Open ↗** to the permalink). A bulk run shows a summary toast (`Slack: 2 sent · 1 failed`) when its result dialog closes.

Both kinds open the same **preview modal** (wireframe and mockup in §8.2):
- one card per `workspace · #channel`. The header is the channel that will be posted to; clicking it opens the channel picker and the send follows the new channel. A card whose channel was picked or changed has a **Save channel for @team** checkbox (checked by default; unchecked = only for this message). A CODEOWNERS line with no saved channel is the same kind of card, with the picker open and the grey sentence on it, and it is left out of the send until a channel is picked. The user can remove a card;
- each card is labeled **Request** or **Bump**. A request renders as a new message. A bump renders as a **thread reply under the existing message** (root excerpt plus "Open thread ↗");
- a Slack-style rendering of the exact text (§7.6), unescaped, with an icon-only **Copy message** button at its top-right corner. In the single-PR dialog it copies the shown text including the optional note; it works like the bulk dialog's button (§7.9): a check and a "Message copied" toast, nothing sent or recorded, the dialog stays open;
- inline warnings for PRs skipped for that channel (`acme/web#91 skipped: CI failing`) and approved teams skipped (with the reviewer's login);
- gate notes: Unknown reasons with the confirm checkbox;
- the GitHub option "Also request <team> as reviewer on GitHub" (default off, D7);
- footer: **Cancel** and primary **Send N messages**.

Changing or picking a channel saves a **user correction** for that team (`layer='user'`) when "Save channel for @team" is checked.

**Draft pull requests (mark ready, then send).** A draft is not a blocker (§7.1). The dialog says `This PR is a draft. Sending marks it ready for review first.`, and the primary button reads **Mark ready & send** (**Mark ready & bump** for a bump). The dialog asks for the flip with `send_review(…, mark_ready: true)` only while the PR is a settled draft. In `review::send_with`, after the same re-check and plan as any send (§7.8) and before anything is posted, the backend marks the PR ready with GitHub's `markPullRequestReadyForReview` (the call behind the merge card's **Mark ready for review**), which also writes the stored row, drops the cached owners and refreshes the overview. If GitHub refuses, nothing is posted and the dialog shows `Couldn't mark #N ready for review: <reason>. Nothing was sent.`; the draft note stays. A PR that is already ready needs no call. When the row was behind and GitHub says the PR is not a draft, a fresh status read (open, not `DRAFT`) counts as ready and the send goes on. If the post fails after the flip, the error ends with `#N was marked ready for review.`, and the dialog reads the PR again so the note goes away. The banner keeps its **Mark ready for review** button for marking without sending. A grouped send (one card per CODEOWNERS line) marks the PR with its first card; the next cards find it ready.

There is no Slack draft step (Δ). The skill posts drafts first because an agent should not post unseen text. The in-app preview with an explicit Send button serves that purpose, with less friction (default D13).

### 7.8 Refresh-before-write (MUST)

When the user clicks Send, for each affected PR:
1. Re-sync the PR, and its ownership inputs if `head_sha` changed.
2. Recompute readiness and `decide_owners`.
3. Compare with the decision shown in the preview.
   - Same → send.
   - The head changed, new blockers appeared, targets changed, or unknown reasons changed → **abort that channel's message** and re-open the preview with a diff ("PR #42 got a new commit; team X approved meanwhile"). Teams that are now approved simply drop out, and this does not need re-confirmation.
4. Reads and writes are not atomic. This narrows the race window but does not close it. That is acceptable.

### 7.9 Bulk (list view)

- Select PRs with the three-level tri-state checkboxes (global, per project section, per row; §8.2). A floating bulk bar appears at the bottom: `N selected · [Request / bump on Slack] · [Clear]`. There is **one** bulk action. The planner sorts each PR into a request or a bump per channel, using `review_requests`.
- Pipeline:
  1. gate each PR, dropping Blocked ones with their reason, except a draft, a failing check and a branch behind its base, which stay in the request as notes;
  2. when CODEOWNERS groups loaded, pick one team per group that still needs an approval (§7.2); otherwise run `decide_owners` and use its coverage teams, or the candidates when coverage is empty;
  3. resolve channels;
  4. **group by `(workspace, channel)`: one message per channel lists every selected PR routed to it**. A batch can span several workspaces;
  5. show the preview, with one card per channel. Inside a card, PRs are split into **Requests** (new top-level message) and **Bumps** (thread replies), so a card can hold one of each;
  6. send sequentially;
  7. show per-PR results.
- **Why one message per channel**, not one per PR or per team: this is the skill's hard rule ("never one message per PR link"). It is also kinder to a team channel and keeps Slack writes well below rate limits. Teams that share a channel share one message.
- **A note per channel card.** Each card of the batch dialog has a **Note (optional, added after a blank line)** field, the same wording and placement as the single-PR dialog's note (§7.7). The note is appended after a blank line (Slack bullets applied, as for the other notes) to every message of that card only, and the card's preview and **Copy message** show the text that will be sent. The cards are planned without channel notes, so typing does not replan. On Send, when at least one note is filled, the dialog plans again with `channel_notes` (one entry per card, by the workspace and channel id the card shows) and confirms each card whose noted messages equal the shown text with the note appended; a card that changed meanwhile stays stale and is not sent. The send itself carries the same `channel_notes`, so the fingerprints match and the posted text is the previewed one. A note follows its card when the card is moved to another channel. The per-PR `notes` of **Bumps due** (§7.14) are unchanged and come first when both are present.
- **Progress while the plan is built.** The dialog first plans from local data (cached channel names, and owners from the session or the stored ownership cache), then, when a channel name may still change (`names_pending`) or owners came from the stored cache (`owners_pending`), plans again live. Stored owners can be incomplete, for example drafts have no requested reviewer teams, so the first plan can list PRs as "No mapped channel for its teams". The dialog used to run the live pass only for pending names, so that plan stayed. It now runs it for pending owners too, like **Bumps due**. While the first plan loads, it shows a spinner with `Finding team channels… (N PRs)` instead of `Planning messages…`. While the live pass runs, a spinner with `Checking owners and channel names…` (or `Checking channel names on Slack…`) is shown, and `Nothing to send.`, the **Skipped** list and the cards of lines with no channel yet stay hidden until the plan is final. **Send** stays disabled meanwhile, with `Send is available once the team channels are found.` in the footer.
- **Team chips on a card.** A card shows one team chip row per CODEOWNERS line with several teams, and each line belongs to one PR, so several PRs routed to the same channel with the same owner set used to repeat the same chips once per PR. Rows that offer the same teams with the same pick are now one row, and a pick on it applies to every line it covers. When a card still shows more than one row (different teams or different picks), each row starts with the PRs it applies to (`#42, #43 ·`), with a tooltip "This choice applies to …".
- **Bulk bump grouping.** For each channel, collect the prior thread root of each selected PR.
  - All share one root → a single bump reply in that thread (`reply_broadcast=true`) covering all of them.
  - ≤3 distinct roots → one bump reply per root, each listing only its own PRs. (Δ: the skill falls back to a new top-level message as soon as the roots differ. That loses the thread context the bump exists for.)
  - >3 roots → one new **top-level** message using the remind template; its PRs' old rows become `superseded`. A mix of requested and never-requested PRs in one channel → bump replies (rules above) for the requested ones, plus one new request message for the others. The preview shows this choice explicitly, and the user can switch to "one top-level request for all" (default D5).
- **Drafts are marked ready by the send.** A draft in the preview is not skipped. Its row carries a `Will be marked ready` tag and the note reads `#42, #43 are drafts. Sending marks them ready for review first.`; the button reads **Mark ready & send N messages**. A draft that is skipped for another reason keeps the old note and is not marked. The dialog sends `mark_ready: true` with the send. `bulk::send` plans as usual (§7.8), then, for each draft on a card the user confirmed (the card's fingerprint matches), calls `markPullRequestReadyForReview` at most 4 at a time, and only then posts. A draft on a card that is stale or removed is not touched, and neither is a PR that is not a draft. A PR GitHub refuses is left out of its messages and reported as `failed` with `Couldn't mark ready for review: <reason>. Nothing was sent.`, one row per channel it was going to; **Retry failed** includes it again. The other PRs go on, and a card that lost a PR is planned again without it; its new text counts as confirmed, since it only lacks that PR. Marking ready does not wait on checks: the plan is the one the user confirmed, so a draft whose CI starts running only after the flip is still sent. `marked_ready` in the result lists the PRs that were flipped, even when a later post failed, so the list and detail panel update. Without `mark_ready` (the default, and the MCP tools) nothing is written to GitHub.
- **Mark all ready** (draft warning in the preview) calls `set_pr_draft(id, false)` for every draft, at most 4 at a time (the GitHub client's own request gate is also 4). Each PR leaves the warning as soon as its call succeeds; failures are listed together as "Couldn't mark ready for review: #N: reason". After any success the preview is planned again from the updated rows, so a PR that was only a draft joins its message and a PR that failed to flip stays on the warning. Marking ready does not make CI pass: `set_pr_draft` writes GitHub's latest checks and merge fields when that read succeeds. A PR whose checks are still failing stays in the request with the note `#N has failing checks.`; a pending check still leaves it in Skipped, with Send anyway (§7.1). A failed status read keeps the previous checks and still records the draft flag. The single-PR dialog reloads its preview the same way. Its draft warning follows the same overview the detail panel shows, including a mark-ready that is still in flight: the banner button then reads Marking ready…, and the settled warning stays hidden until that call finishes. A success clears the warning and the send button uses its normal label. A failure leaves the warning and shows the error on the dialog. Slack sends stay sequential (step 6) to keep message order and per-channel rate limits.
- Each Send creates a `batch_id`. Results are recorded in `send_attempts`.
- **Result report** (dialog, then a toast): a table with PR × (channel, outcome `sent|skipped|failed`, detail, permalink). Skipped reasons include: blocked: …, all teams approved, no channel chosen, head changed. A failed message (e.g. `not_in_channel`, `channel_not_found`, `RateLimited`) has a **Retry failed** button that runs the gate again.
- A mid-batch failure does not roll back messages already sent. Each channel is independent.
- **Pacing (M11).** Sends are sequential. Posts to the same channel are at least 1.1 s apart (Slack allows about one message per second per channel). On `RateLimited` the sender waits the `Retry-After` once when it is 60 s or less; otherwise the item fails with the time to retry.
- **Targets.** A typed channel or DM ID (`C…`, `G…`, `D…`) is accepted wherever a channel ID can be entered, including "All to one channel" in the bulk preview. A DM target reads as `DM` (or `DM · <typed name>`), never `#D…`. The DM user's name is not resolved: that needs `im:read` and `slack_list_user_channels`, which PR Nexus does not request.
- **Sent, link unknown.** When Slack accepted a message but neither its result nor the recovery read (§7.11, Parsing) yields a `ts`, the item is `sent` with detail "Sent, link unknown…": it has no permalink, is not tracked in `review_requests`, and **Retry failed never resends it**. Reporting it as failed would invite a duplicate post.
- **Sent, not saved.** When a message is posted but a PR in it cannot be recorded (for example another send recorded that PR in the channel meanwhile), each PR is recorded on its own: the others stay tracked, and the one that failed is `sent` with detail "Posted to Slack but could not save it…" and its permalink. Retry failed never resends it.
- **Copy message.** Each message preview in a card has an icon-only **Copy message** button at its top-right corner (tooltip "Copy message", keyboard focusable). It copies exactly the previewed text of that message, in both routing modes, with the same clipboard helper as Copy as Markdown (`navigator.clipboard`, falling back to `execCommand("copy")`). On success the icon turns into a check for 1.5 s and a "Message copied" toast shows; on failure an error toast says why. Copying is not sending: nothing is posted, no request, bump, send attempt or Activity entry is recorded, and the dialog stays open, so the user can post the text by hand.
- **Fast preview.** The dialog draws its cards from local data and enriches them afterwards; it never waits on Slack before the first render.
  - Owners: every eligible PR is resolved in one parallel round through one shared GitHub client (one client per account and token, one connection pool), at most 4 at a time. A `gh auth token` answer is reused for a few minutes and dropped on 401. The result is kept for the session for 2 minutes per PR (same head, base, draft flag, and checks rollup), so a toggle, a re-open or **Retry failed**'s preview makes no GitHub call when those are unchanged. A draft flip or a new checks rollup misses the cache. `set_pr_draft` also drops that PR's entry. Opening the PR's detail panel fills the same cache. Send always resolves owners again.
  - Stored owners: with `cached_names: true`, a PR missing from the 2-minute session cache does not wait on GitHub. Its owners come from the ownership cache when it still matches the head and base, else from the synced readiness and the reviewer teams already requested on it. The preview then returns `owners_pending: true`, and the caller previews again live (`cached_names: false`) in the background and swaps the result in. **Bumps due** does this after drawing the stored cards, and does not wait the 250 ms typing pause before its first preview. Send still resolves owners live and checks fingerprints.
  - Channel names: the first preview (`cached_names: true`) uses names in the session cache, else `slack_channels_cache` when the row is under a day old, else the stored mapping name. It does not call Slack. It returns `names_pending` when some channel's name is not in the session cache yet (a table row alone still counts as pending, so the live pass runs). The dialog then shows the cards with "Checking channel names on Slack…", previews again live and swaps in the named cards; **Send** is disabled until that answer lands (if it fails, the stored names stay and Send still posts to the ids). A live read treats a table row under 30 minutes as fresh and otherwise asks Slack and rewrites the row.
  - Each distinct channel is read once (`slack_read_channel`, limit 1, is the cheapest call that names a channel by id; the Slack MCP server has no by-id info tool), at most 4 reads at a time. Names are cached in memory for 30 minutes and in `slack_channels_cache` for 24 hours; failed reads stay in memory for 2 minutes, so an expired or offline workspace is not asked again on every toggle. Reads to one workspace share its MCP session and run at the same time, still at most 4 at a time; reads to different workspaces overlap too. After the startup token check, each enabled workspace with a saved grant opens its MCP session in the background (no write tool). OAuth discovery metadata is reused for 24 hours.
  - The plan's fingerprint ignores the channel name, and Send plans again by channel id, so a renamed card never changes where the message goes (§7.9 "the channel id is the truth"). The single-PR dialog and `request_reviews` share these caches. The single dialog paints from stored owners (the session cache, else the ownership cache, else requested reviewer teams already on the pull request) and cached names, including a prefetch started when the PR is selected. It does not wait on a GitHub probe or a Slack token check. Those run after the first preview. A changed owner report updates the suggestion only when the user has not picked a channel. An expired Slack token leaves the channel and the preview as they are, disables **Send**, and says to reconnect that workspace in Settings. The dialog then refreshes names before **Send** is enabled. While that refresh is in flight, **Send** stays disabled and a muted "Checking channel…" sits under the channel field. The hint goes away when the live name is in or the lookup fails; a failed lookup keeps the cached name and still enables **Send**. A name change updates the label in place. A change of channel id or workspace loads the preview again before **Send** is enabled. The prefetch only calls the cached reads; it does not post. That cached preview is not the draft flag. The dialog reads the overview the detail panel already shows (the one `set_pr_draft` returns). A preview or overview from an earlier generation, or with an earlier `fetched_at`, does not put the draft warning back after a newer ready result. While a mark-ready is in flight the banner button reads Marking ready… instead of the settled warning.

### 7.10 Chat context panel (scoped read)

The PR detail has a collapsed section titled "Slack threads and mentions" (its latest request is also summarised above it, §8). It shows **only** threads PR Nexus knows about for this PR: the roots of its `review_requests` rows (active first, then closed, labeled with the close reason) and their `review_messages`. For each thread root, it calls `slack_read_thread(channel, ts)` (the first 50 replies are shown) and caches the result in `chat_thread_cache` for 5 min. Several roots are read at once, four at a time, and each distinct author is looked up once, also four at a time. The panel still lists active requests, then closed ones, then other posted roots. It renders replies with the author's name (`slack_read_user_profile`, cached), time, and text, and links to the permalink. The card header always shows what the DB knows, the same status as the list row (`Bumped · 9h ago` / `Requested · 2d ago`, with the request time and bump count on hover) and the permalink, so a signed-out workspace still shows the last action, the last cached copy of the replies (if any), and an "Open ↗" link.
- There is no channel browsing, no history crawling, and no posting from the panel in v1. (Posting is only through the Slack preview.)
- **Edit Slack request.** When a review request was posted for the PR, the header's **More actions** (…) menu has **Edit Slack request…**. The dialog lists the request messages PR Nexus posted (`review_messages` with kind `request` and origin `posted`; bumps and discovered messages are left out), newest first, one per channel the request went to. With several, a small picker shows each as `#channel (Workspace)` with its age and **Saved** once edited, so each can be edited in turn. The selected message shows "In #channel (Workspace) · posted 2h ago", a note when the same message lists other pull requests, and a text box prefilled with the stored text. **Save in Slack** replaces the whole text with `chat.update` (§7.11, **Editing a message**), stores the new text on the `review_messages` row, drops the thread from `chat_thread_cache` so the card reads it again, and shows a notice. Save stays off while the text is empty or unchanged, or when the workspace is signed out or turned off (the reason is shown). Slack's error stays in the dialog. Demo mode stores the text and does not call Slack.
- Optional "Mentions" (off by default): `slack_search_public` (or `slack_search_public_and_private`) for `"github.com/ORG/REPO/pull/N"` with `include_bots=true` across the workspace, limited to 20 results, to find discussions in other channels. It is one call per click, not polled.

### 7.11 Slack transport: the official Slack MCP server

**Transport (v1).** PR Nexus talks to Slack only through Slack's official remote MCP server, `https://mcp.slack.com/mcp` (setting `slack.mcp.url`). PR Nexus is an **MCP client** of that server and makes no direct Slack Web API calls in v1, with three documented exceptions: `auth.test`/`team.info` for the workspace's identity (see Identity below), `chat.update` to edit a posted message (see **Editing a message** below), and `chat.scheduleMessage`, `chat.scheduledMessages.list` and `chat.deleteScheduledMessage` to schedule, list and cancel scheduled messages (see **Scheduled messages** below). Messages are posted *as the user* with a user token. This matches the skill, which also goes through the Slack MCP server.

Facts checked on 2026-10-25 (https://docs.slack.dev/ai/slack-mcp-server and the server's discovery documents):
- Transport: JSON-RPC 2.0 over Streamable HTTP only. No SSE, and **no Dynamic Client Registration**.
- App identity: every MCP client must be backed by a registered Slack app with a fixed client ID, which workspace admins approve through the normal app approval process. Only Marketplace-published apps and internal apps may use MCP.
- Discovery: `/.well-known/oauth-protected-resource` names the authorization server `https://mcp.slack.com`. Its metadata lists:
  - authorize endpoint `https://slack.com/oauth/v2_user/authorize` and token endpoint `https://slack.com/api/oauth.v2.user.access`;
  - `code_challenge_methods_supported: [S256]`;
  - grants `authorization_code` and `refresh_token`.
  An unauthenticated call returns `401` with `WWW-Authenticate: Bearer resource_metadata=…`.
- Client authentication: the docs describe confidential OAuth (`client_id` + `client_secret`) and say PKCE is available for desktop clients. The metadata lists only `client_secret_post` as the token-endpoint auth method. Slack's PKCE guide (https://docs.slack.dev/authentication/using-pkce) adds:
  - an app is a public client only after `oauth_config.pkce_enabled` is turned on, which is one-way;
  - only then are `localhost` redirects treated as desktop redirects, whose code exchange and refresh need no `client_secret`;
  - refresh tokens of PKCE-enabled apps expire after 30 days.
  So PR Nexus supports both modes. It always sends PKCE S256, and sends the **client secret when one is configured**. An app created from PR Nexus's manifest is confidential (secret required). A client ID alone works only for an app that has PKCE enabled. M10's spike proves both exchanges against mocks, and the PKCE-only exchange live (§7.11 spike result, §7.13 R2).
- Rate limits: the Web API limits of the underlying method apply, per tool:
  - send message: special (about 1 per second per channel);
  - search messages: special;
  - search channels, list user channels, search users: Tier 2;
  - read thread, read channel: Tier 3;
  - read user profile: Tier 4.
  The limits are tracked per app, so they are shared with any other client that uses the same client ID.

**Client library: `rmcp` (verified, client-side OAuth supported).** Use `rmcp` 3.7 (crates.io, 2026-10-22) with the features `client`, `auth`, and `transport-streamable-http-client-reqwest`. Its `transport::auth` module implements client-side OAuth 2.1:
- PKCE S256;
- protected-resource discovery (RFC 9728) and authorization-server discovery (RFC 8414);
- RFC 8707 resource binding, and scope selection from `WWW-Authenticate`;
- automatic token refresh;
- `AuthClient`, which wraps the streamable HTTP transport. It refreshes once on a rejected token and otherwise surfaces `AuthRequired`.

Registration follows the MCP spec's priority order: a **pre-registered client** (`AuthorizationRequest::with_preregistered_client(client_id)`, plus `with_client_secret(secret)` when a secret is configured) wins over Client ID Metadata Documents and DCR. That is exactly what Slack needs, because it has no DCR. Tokens go through a custom credential store backed by the keychain vault (§9). No hand-written OAuth is needed.

*Fallback if the spike shows a gap* (for example, rmcp refusing to exchange without a secret because the metadata lists only `client_secret_post`, or not exposing the token response's `team`/`authed_user`): run the authorization-code + PKCE exchange by hand with `oauth2` 5 against the two endpoints above (a small module). Then give the access token to the rmcp transport as a static bearer header, and refresh on `AuthRequired`. The rest of the design does not change.

**M10 spike result (2026-10-26).** What was verified, and how:
- *Verified against mocks* (wiremock MCP server, discovery documents, and token endpoint in `crates/pr-nexus-providers/tests/slack_mcp.rs`): rmcp 3.7 discovers the authorization server from the `401` + `resource_metadata`, builds the authorize URL with the pre-registered client ID, `state`, PKCE S256, the user scopes, and the configured `redirect_uri`, and exchanges the code.
  - **Without a secret** it sends a public-client exchange: `client_id` + `code_verifier`, no `client_secret`. rmcp does not refuse the exchange because the metadata lists only `client_secret_post`.
  - **With a secret** it sends `client_secret_post` plus the PKCE verifier.
  - Slack's token response shape (`token_type: "user"`, `team`, `authed_user`, optional refresh token and expiry) parses, and refresh reuses the stored grant.
  - The loopback listener binds the configured host and port, checks `state`, maps `error=access_denied` to a denial, times out after 10 minutes, honours Cancel, and reports a port already in use.
- **Verified live (2026-10-26, real Slack workspace, PKCE-enabled app, no client secret, custom loopback redirect URI):** Slack accepted the authorize request on `oauth/v2_user/authorize` (user scopes in `scope`, PKCE S256, the RFC 8707 `resource` parameter), redirected to the configured loopback URI with a code, and accepted the **PKCE-only token exchange** (`client_id` + `code_verifier`, no secret). `auth.test` with the MCP-issued user token returned the workspace name, domain, and user, so the connected row showed team · `domain.slack.com` · `@user`. The first attempt failed only because signing in took more than the original 2-minute wait (see step 3).
- *Not verified live yet:* PKCE parameters alongside a secret on a manifest-created (confidential) app, and refresh behaviour (needs a rotating token to expire).
- **Answer to "does PKCE without a secret work":** yes, end to end with real Slack on an app with PKCE enabled (verified live, above). rmcp performs a public-client PKCE exchange when no secret is set. Only an app with `pkce_enabled` turned on is a public client (see above); a manifest-created app without PKCE enabled still needs the secret.
- **Fallback, in order:** (1) enter the client secret in the wizard or Settings (stored in the keychain) and sign in again; (2) if Slack rejects the PKCE parameters or the `resource` parameter with a secret, switch to the manual exchange described above (`oauth2` against the two endpoints, the access token given to rmcp as a static bearer). The error shown on `invalid_client` / `bad_client_secret` names the missing secret.
- **Identity:** the token response's `team` and `authed_user` give the IDs. PR Nexus then calls the Web API `auth.test` with the new user token, and `team.info` for that same team. `team.info` returns the workspace name and domain together; that pair is what is stored. `auth.test`'s `url` is used only when `team.info` is unavailable and its `team_id` is this workspace's id, so one workspace's host is not saved as another's domain. A name, host, or user from a different team is ignored. The row is updated by its account id, not by host. These two calls are the first documented exception to "no direct Web API calls": the MCP server has no tool that returns the workspace domain, and nothing is posted. (The second is `chat.update`, see **Editing a message**.) `team.info` answering `missing_scope` is ignored. If `auth.test` fails and the token still has IDs, the account is still saved, named after the team ID, and the domain is the lowercased team id unless a real domain is already stored.

**OAuth flow, one workspace at a time** (wizard step 5, §8.3, or Settings → Slack):
1. **Client settings are user data.** Read `slack.mcp.client_id` and `slack.mcp.redirect_uri` (§7.12): global, with an optional per-workspace override.
   - The redirect URI is a loopback URI that must exactly match one registered on the Slack app, e.g. `http://127.0.0.1:<port>/mcp/oauth/callback`. The port is part of the match.
   - No client ID ships with the app, the repo, fixtures, or docs; the wizard asks for it (D20).
   - **Client secret: a first-class optional field** next to the client ID. It is needed for a confidential app, which includes every app created from PR Nexus's manifest, and left empty for a PKCE-enabled public app. It lives in the keychain vault (`slack-client:<client_id>`, §9), never in `settings`, logs, or the webview after it is saved: the field then shows "Saved in keychain · [Replace] [Clear]".
2. **Listen and open the browser.** PR Nexus binds a one-shot HTTP listener on exactly that host and port (`127.0.0.1` only). It builds the authorize URL with `state`, PKCE S256, `redirect_uri`, and the user scopes below in the **`scope`** parameter, and opens it in the system browser from Rust (on Linux `xdg-open`, so the desktop's default browser; otherwise the platform opener). Slack shows its workspace picker and consent screen, and the user picks one workspace.
   - **`scope`, not `user_scope`.** Discovery points at Slack's user-token endpoints, `https://slack.com/oauth/v2_user/authorize` and `oauth.v2.user.access` ([Slack MCP server overview, "OAuth URL and endpoints"](https://docs.slack.dev/ai/slack-mcp-server/#oauth-endpoints)). On that endpoint `scope` carries the user's own scopes: Slack's example is `https://slack.com/oauth/v2_user/authorize?client_id=YOUR_CLIENT_ID&scope=chat:write,channels:history`, and the flow "focuses exclusively on the user's identity and personal permissions" ([Installing with OAuth, "The user-centric flow"](https://docs.slack.dev/authentication/installing-with-oauth#v2-user-access)). `user_scope` only belongs to the `oauth/v2/authorize` install flow, where `scope` means bot scopes. PR Nexus therefore sends the user scopes in `scope` and never sends `user_scope`; a test asserts both. An empty `user_scope=` seen in Slack's own workspace sign-in redirect is Slack carrying the original query through its login pages, not something PR Nexus sends.
3. **Callback.** PR Nexus checks `state` and exchanges the code. The listener closes after the first valid callback, on Cancel, or after 10 minutes (`CALLBACK_TIMEOUT`).
   - Why 10 minutes: in a live test Slack accepted the request and redirected with a code, but the user needed more than 2 minutes to sign in to the workspace (password, SSO, 2FA), and the closed listener gave `ERR_CONNECTION_REFUSED`.
   - While waiting, the status line counts down ("Finish signing in in your browser · m:ss left."), switches to "Still waiting for Slack." after 30 s, and keeps **Cancel**. On timeout the panel shows "Sign-in timed out, click to retry.", which starts a fresh sign-in.
   - If the port is already taken, the step says so ("Port <port> is in use. Finish or close the other app's Slack sign-in, or change the redirect URI.") instead of falling back to another port, which Slack would reject.
4. **Identity.** The token response carries the user access token (`xoxp-…`). When the app has token rotation, it also carries a refresh token (`xoxe-…`) and an expiry. `team.id` and `authed_user.id` identify the account; `auth.test` and `team.info` add the workspace name, domain, and user name (see Identity above). The account row gets `auth_mode='slack_mcp_oauth'`, `external_id='T…:U…'`, the team name as display name, and the domain as `slack_workspace`. Signing in to the same workspace again updates that row. A refresh updates the same row by account id and does not rewrite `external_id`.
5. **Storage.** The access token, refresh token, and expiry go into the keychain vault under `slack:<team_id>:<user_id>` (§9).
   - Refresh is automatic.
   - A failed refresh, `invalid_auth`, or `token_revoked` maps to `Unauthorized`. The UI shows "re-auth <workspace>", which reruns this flow for that workspace only.
   - **Startup check.** An account row alone proves nothing: with the keychain disabled the vault is in memory and loses grants on restart. At startup, and when Settings loads the workspace list, each connected account is checked once per session, and those checks run at the same time. The Request review dialog reads the stored rows and does not wait on `auth.test`. Its check runs in the background, one at a time. An expired token updates the row. **Send** stays off and says to reconnect that workspace in Settings. Settings still waits for the check. The results are: no grant in the vault → *Missing grant*; `auth.test` answering `invalid_auth`, `not_authed`, `token_revoked`, or `account_inactive` (or `token_expired` without a refresh token) → *Token expired*; a network error leaves the state unknown, the account usable, and the row says *Check failed* with the error in a tooltip (the text never includes a token). A send that returns `Unauthorized` also marks it expired. Settings → Slack shows that status on each row. **Connected** includes when it was checked. **Token expired** and **Missing grant** offer **Reconnect**, which reruns the flow and updates the same row. A workspace that is switched off says **Disabled** and is never used; Reconnect stays only when the grant is also bad. **Refresh** runs `auth.test` again for every saved grant, ignoring the session cache, and updates the status, team name, domain, and handle from Slack (`team.info` supplies the name and domain as a pair when it knows this team). Opening Settings → Slack does the same when the last check is older than 5 minutes, without blocking the list. Demo mode records Connected and does not call Slack. **Add another workspace** is only for new workspaces. If Slack signs in to a different workspace than the one being reconnected, both rows are kept and the notice says so.
   - **Remove workspace** deletes the local tokens and account row. It never calls `auth.revoke`, because the grant may belong to an app shared with another client (§7.13 R1). When review requests still reference the account, the row stays as "signed out" (tokens deleted) so the history keeps its workspace; signing in again restores it.

**User scopes requested** (the minimum; the Slack app must have them as user scopes):
- `chat:write`;
- `search:read.public`, plus `search:read.private` (optional, for private-channel discovery);
- `channels:read`, `groups:read`;
- `channels:history`, `groups:history`;
- `users:read`;
- `reactions:write`, for agents' `slack_add_reaction` and `slack_remove_reaction` (§10.1.3). Apps created before it must add it under **OAuth & Permissions → User Token Scopes** and sign in again; until then adding or removing a reaction fails with `missing_scope`, and the error names the scope.
- `canvases:write`, for agents' `slack_create_canvas` and `slack_update_canvas` (§10.1.3). Apps created before it must add it under **OAuth & Permissions → User Token Scopes** and sign in again; until then creating a canvas fails with `missing_scope` and everything else keeps working.
- `search:read.users`, for the target picker's people search (`slack_search_users`). Apps created before this scope was added must add it under **OAuth & Permissions → User Token Scopes** (or be recreated from the manifest) and reconnect; until then people search fails with `missing_scope`, the picker says so, and channel search and ID entry keep working.

The MCP search tools use the `search:read.*` scopes, not the legacy `search:read`. If the app lacks an optional scope, the matching feature degrades as described in §7.4 and §7.10.

**Tool mapping.** `SlackMcpChatProvider` in `pr-nexus-providers` implements `ChatProvider` (§5) with MCP `tools/call`. Tool names and input fields are those listed by the server on 2026-10-25.

| `ChatProvider` | Slack MCP tool | Arguments and notes | Limit |
|---|---|---|---|
| `post` | `slack_send_message` | `channel_id`, `message` (**standard Markdown**, not mrkdwn; §7.6), `thread_ts`, `reply_broadcast`, `unfurl_app_links`. The tool description says only "return the message link to the user"; the result format is below. | special |
| `permalink` | none: taken from or built from results | A link in the result wins: `ts` is parsed from `/archives/<C…\|G…\|D…>/p<16 digits>` (`p1700000000000100` → `1700000000.000100`), and `thread_ts` from the query string. Otherwise the link is built from the workspace domain, channel, and `ts`: `https://<domain>.slack.com/archives/<channel>/p<ts without the dot>`, plus `?thread_ts=<root>&cid=<channel>` for a reply. There is no permalink tool. Discovered messages carry their own link from search. | — |
| `search` | `slack_search_public`, then `slack_search_public_and_private` when the target channel may be private | keywords plus `in:<#C…>`, `from:`, `after:` filters, `include_bots=true`, sorted by timestamp | special |
| `list_channels` | `slack_list_user_channels` (channels the user is in; `team_id` on Enterprise Grid), plus `slack_search_channels` for the picker's search box | Archived channels are included by default. The picker hides them. | T2 |
| `search_channels` | `slack_search_channels` (`keywords` from the term, `natural_language_query` empty, `channel_types=public_channel,private_channel`, `include_archived=false`, `limit` ≤ 20, `response_format=concise`) | The target picker's `#` search. The concise result lists `#name (C…) - <type> - …`; archived rows and DM IDs are dropped. | T2 |
| `search_users` | `slack_search_users` (same fields, no channel types) | The target picker's `@` search. Each line is `Name - U… - email - title`; only the name and user ID are kept (emails are never stored). Needs `search:read.users`. | T2 |
| `channel_info` | `slack_search_channels` (by name or ID) | name, public/private, **archive status**. Archived → refuse (§7.3). | T2 |
| `thread` | `slack_read_thread` | channel + root `ts`, for the context panel (§7.10) | T3 |
| `whoami`, author names | `slack_read_user_profile` (current user or a user ID) | cached | T4 |

- **Parsing.** Tool results are text/JSON content blocks. Each tool has a typed parser in `providers::slack_mcp::schema`. Unknown fields are ignored. A missing required field is `ProviderError::Decode` naming the tool.
- **Result format (checked 2026-10-26).** https://docs.slack.dev/ai/slack-mcp-server/ documents tools and inputs but not result shapes, and the tools have no output schema. What the official server returns, from a live `slack_read_channel` read and a third-party client verified live against the server (github.com/scalekit-developers/workflow-agents-demos, `offer-letter-routing-agent/connectors/slack_mcp.py`):
  - every result is one `text` content block whose text is a **JSON string** (no `structuredContent`), with slashes escaped (`https:\/\/…`), so a literal `https://` search misses links;
  - `slack_send_message` → `{"message_context":{"message_ts":"<ts>","channel_id":"<channel>"}, …}`;
  - `slack_read_channel` → `{"messages":"<text>","pagination_info":"<text>"}`, where the messages text is `Channel: <name or DM> (<id>)` followed by blocks `=== Message from <Name> (<user ID>) at <time> ===`, a `Message TS: <ts>` line, and the message in Slack markup (links as `<url|label>`).
  The send parser therefore looks for, in order: a message link anywhere (escaped or not); a `message_ts`/`ts` key at any depth; a labelled ts in prose (`Message TS: …`). The channel comes from `channel_id`, else the request. Fixtures: `crates/pr-nexus-providers/tests/fixtures/slack-mcp-*.json` (generic data).
- **Recovery when the result is unreadable.** A successful `slack_send_message` whose result has no readable `ts` is never reported as failed. PR Nexus calls `slack_read_channel` on the target channel (newest 20 messages, `oldest` = now − 60 s), keeps messages by the signed-in user that match the sent text (every PR URL present, else the first line), and takes the newest. A thread reply that is not there (a bump sent without `reply_broadcast` is not in the channel history) is then looked for with `slack_read_thread` on its root (first 50 messages), keeping replies by the signed-in user from the same 60 s that match. If those reads fail or find nothing, the send is `SentUnconfirmed` ("sent, link unknown"; §7.9). On a DM the read may be refused: PR Nexus does not request `im:history`, so DM sends with an unreadable result fall back to "sent, link unknown".
- **Attribution.** Slack appends `*Sent using* <@<app user>|<app name>>` ("Sent using PR Nexus", or the name of whatever app owns the client ID) to messages posted through MCP. PR Nexus cannot turn it off; the preview does not show it, and recovery matching ignores it.
- **Schema pin.** On connect, `tools/list` is compared with the pinned tool names and required input fields. A mismatch shows "Slack MCP changed; update PR Nexus" and disables writes for that workspace; reads degrade gracefully.
- **Errors.** MCP tool errors (`isError: true`) and JSON-RPC errors map to `ProviderError` (§4.3):
  - `ratelimited` or HTTP 429 → `RateLimited` (honour `Retry-After` when present, else back off 30 s);
  - `not_in_channel`, `channel_not_found` → `Api`;
  - 401, `invalid_auth`, `token_revoked` → `Unauthorized`;
  - `missing_scope` → `Forbidden`.
- **Throttling.** The client allows at most 1 write per second per channel. Tool calls on one workspace share one MCP session and run at the same time: the session lock is held only to clone the client handle, then released for `tools/call`. A transport failure is reopened by one caller, tracked with a generation counter; the other in-flight calls wait for that session and retry once. `slack_send_message` is never retried: Slack may have posted before the connection broke. On a lost connection or timeout, `post` runs the recovery read below; a match is the posted message, and no match leaves the send failed with "The message may have been posted; check the channel before retrying." A 401, `invalid_auth`, or `token_revoked` still drops the session and surfaces `Unauthorized` with no retry. There is one MCP session per workspace, opened lazily and kept while the app runs.
- **Tools not used:**
  - `slack_send_message_draft`: the in-app preview replaces drafts (D13), and drafts have no `reply_broadcast`;
  - `slack_read_channel`: no history crawling (§1); it is used only to recover the `ts` of a message just sent (above), and is not pinned, so recovery degrades when it disappears;
  - `slack_add_reaction` and `slack_get_reactions`.

**Target picker (`TargetCombobox`).** The review dialog's target field and the bulk dialog's **All to one channel** field are one Select2-style combobox (ARIA `combobox` input with `aria-autocomplete=list`, `aria-activedescendant` and `aria-describedby` on the helper line, over a `listbox` of `option`s):
- **Order.** Suggestions first, under **Code owners and open requests**: the PR's open request targets and the mapped channels of its CODEOWNERS teams (`review_targets`), filtered by the typed term against the channel name and team. Then **Channels** and **People · direct message** from search, without repeating a suggestion. The bulk dialog has no suggestions. A suggestion's secondary text is why that channel is listed: the teams mapped to it (`@acme/team-a`), `open request` when this pull request already has a request there, or both. A search result has no such text.
- **Search.** Typing `#term` searches channels, `@term` searches people, a bare term searches both (`slack_search_targets(workspace, query)`, up to 10 of each). The call waits 250 ms after the last keystroke and results are cached per workspace and query while the dialog is open. Search runs only in the workspace picked in the field's workspace select (shown when more than one workspace is connected; defaults to the current target's, else the first signed-in one). When one kind fails and the other returns results, the results are shown; when nothing is found and a call failed, the list shows `Search failed: <reason>`.
- **Members.** Picking a person stores their user ID (`U…`/`W…`) as the target channel: `slack_send_message` delivers it as a direct message, the request record keeps the ID and the person's name, bumps reply in that DM thread, and the UI labels it `@Name`.
- **Keyboard.** ↑/↓ move the active option, Enter picks it, Esc closes the list without closing the dialog, Tab leaves. When not editing, the field shows the chosen target's label.
- **Fallback.** A term shaped like a Slack ID (`C`, `G`, `D`, `U` or `W` plus 8 or more letters and digits) adds **Use <ID>**. The helper line (`Type # to search channels or @ to search people; a person gets a direct message.`) ends with **Enter an ID**, which shows ID and name fields and a **Preview** button, for workspaces where search is unavailable.
- **Suggestions without an ID.** A mapping row with a channel name but no channel ID (e.g. from a CSV import) is a suggestion with source `unresolved`: it is never preselected or previewed, and picking it searches for `#name`. A row with neither ID nor name maps nowhere and is ignored by the lookup. The field never shows a target without an ID; when nothing can be preselected it stays empty with the suggestions listed. When a team already approved and a team still to review has no mapped channel, the approved team's channel stays a suggestion only, and a grey sentence under the field names the team still to review and says to search for a channel or add it in Settings → Mappings. Bulk and `request_reviews` skip a PR whose only mapping is unresolved, saying the channel has no ID yet.
- **Errors.** Search mode never shows an ID error; a search with no results shows a grey "No channel found. Try another name, or enter an ID." An ID is checked only in **Enter an ID**, once the typed value is left or submitted. If the PR's code owners or its channels can't be loaded, the dialog says so in plain words instead of an empty list.

**Multi-workspace (MUST, v1): any number of workspaces.**
- The user picks which workspaces to use by connecting them in onboarding or Settings → Slack; no workspace is preconfigured. There is one Slack account per workspace (`accounts.slack_workspace` UNIQUE), each with its own OAuth grant and keychain tokens, and its own MCP session.
- The `ChatProvider` registry is keyed by workspace. Every write and read picks the provider from the mapping row's `slack_workspace`.
- Mapping rows carry `slack_workspace`. The channel picker and `slack_channels_cache` are scoped per workspace. Discovery search runs only in the target channel's workspace.
- The preview card shows `workspace · #channel` (e.g. `acme · #team-reviews`), or `workspace · DM` for a DM. Bulk grouping is by `(workspace, channel_id)`, so a batch can post to several workspaces in one Send, each with its own token.
- A workspace that is missing or unauthorized blocks only its own channels. The other workspaces still send, and the result report says "re-auth <workspace>".
- There is no default workspace setting. CSV rows without a workspace get the one picked in the import dialog (§7.5); the picker opens on the row's workspace, else the only or last-used connected workspace, else the first.

**Create your Slack app (link in wizard step 5 and Settings → Slack).** No client ID ships with PR Nexus (D20). Instead, a **Create your Slack app** link opens Slack's create-from-manifest flow, prefilled with the manifest committed at `assets/slack-app-manifest.json`.
- **URL format** (https://docs.slack.dev/app-manifests/configuring-apps-with-app-manifests/, "Sharing manifests"): `https://api.slack.com/apps?new_app=1&manifest_json=<URL-encoded JSON>`. Slack also accepts `manifest_yaml=`; PR Nexus uses JSON.
- **Building the link:**
  - At runtime, PR Nexus loads the manifest (embedded with `include_str!`).
  - It replaces `oauth_config.redirect_urls` with the current redirect URI (the global setting, or the workspace override being edited).
  - It serializes the manifest compactly and percent-encodes every reserved character (`encodeURIComponent` semantics).
  - It opens the link in the system browser from Rust. The default link is about 930 characters long.
- **Manifest contents** (generic, no company data):
  - `display_information.name` = `PR Nexus`, with a one-line description;
  - `oauth_config.redirect_urls` = `["http://127.0.0.1:47821/mcp/oauth/callback"]`, the default of `slack.mcp.redirect_uri`;
  - `oauth_config.scopes.user` = the user scopes listed above, with `search:read.private` repeated in `user_optional` (optional scopes must also appear in `user`); no bot scopes and no bot user;
  - `oauth_config.pkce_enabled` = `false`, so the app stays confidential: enabling PKCE is one-way, so the user decides that in the app settings, not the manifest;
  - `settings`: `is_mcp_enabled: true` (the manifest form of App settings → Agents → "Slack Model Context Protocol (MCP) Server"), and `org_deploy_enabled`, `socket_mode_enabled`, and `token_rotation_enabled` all `false`;
  - `_metadata.major_version` = `1`.
- **Help text under the link** (wizard and Settings):
  > 1. Click **Create your Slack app**, pick the workspace, and confirm. Slack prefills name, scopes, redirect URL, and MCP access.
  > 2. In the new app, check **Agents → Slack Model Context Protocol (MCP) Server** is **On**. Turn it on if it is off.
  > 3. Copy the **Client ID** and **Client Secret** from **Basic Information** and paste them here. The secret is stored in your system keychain, never in PR Nexus settings.
  > 4. Install the app to the workspace. Slack lets only **internal** apps (created in your workspace, not distributed) or **Slack Marketplace** apps use MCP, and your workspace admin may need to approve it first.
  >
  > Already have an MCP-enabled Slack app approved in your org? Paste its client ID instead (and its secret, unless the app uses PKCE), and set the redirect URI to one registered on that app.
- **Several workspaces:** an internal app belongs to one workspace. To connect another workspace, create a second app there and put its client ID and secret in that workspace's override (§7.12). Enterprise Grid org-wide apps (`org_deploy_enabled`) are out of scope for the manifest.

**Editing a message: `chat.update` (the second exception).** Slack's MCP server has no tool to edit a message: the tool list in https://docs.slack.dev/ai/slack-mcp-server has none (checked 2026-12-07), and https://github.com/slackapi/slack-skills-plugin/issues/34 asking for one is still open. So editing a posted message calls the Web API `chat.update` directly (https://docs.slack.dev/reference/methods/chat.update), with the same signed-in user token the MCP session uses (read from the keychain vault, never logged or shown). It is used by **Edit Slack request** (§7.10) and the agent tool `slack_update_message` (§10.1.3), nothing else.
- **Call.** `POST https://slack.com/api/chat.update` with a JSON body `{channel, ts, markdown_text}`: the stored request text is standard Markdown, as it was posted through `slack_send_message`, so `markdown_text` keeps that meaning. At most 12,000 characters. 20-second timeout.
- **Scope.** `chat:write` (user), already requested for sends. Slack only lets the user edit their own messages, and a workspace can limit how long after posting that is allowed.
- **Errors.** `cant_update_message` ("Slack only lets you edit messages you posted yourself."), `message_not_found` (the message may have been deleted), `edit_window_closed` (its edit time limit has passed), `missing_scope` (names `chat:write`, then where to add it and sign in again), `invalid_auth`/`not_authed`/`token_revoked`/`account_inactive` (the workspace reads as expired, as for a send), `token_expired` (sign in again), HTTP 429 or `ratelimited` (Slack rate limit, with `Retry-After`, 30 s when absent). Any other code reads "Slack refused the edit (code)". The token never appears in an error.
- **Why not more.** Besides this edit, the scheduled-message methods and the reaction removal below, nothing bypasses MCP: posting, drafts, adding reactions and creating canvases still go through the MCP server.

**Scheduled messages: `chat.scheduleMessage`, `chat.scheduledMessages.list`, `chat.deleteScheduledMessage` (the third exception).** Slack's MCP server can schedule a message (`slack_schedule_message`) but has no tool to list or cancel one. So that the `Scheduled message ID` an agent gets is one it can list and cancel, the agent tools `slack_schedule_message`, `slack_list_scheduled_messages` and `slack_delete_scheduled_message` (§10.1.2, §10.1.3) call these three Web API methods directly (https://docs.slack.dev/reference/methods/chat.scheduleMessage, https://docs.slack.dev/reference/methods/chat.scheduledMessages.list, https://docs.slack.dev/reference/methods/chat.deleteScheduledMessage), with the same signed-in user token as `chat.update` (read from the keychain vault, never logged or shown). They serve nothing else.
- **Calls.** `POST https://slack.com/api/<method>` with a JSON body and 20-second timeout. Schedule: `{channel, post_at, markdown_text}` plus `thread_ts` and `reply_broadcast` for a reply; `post_at` is Unix seconds and the text is standard Markdown, at most 12,000 characters, as for `chat.update`. List: `{channel, limit, cursor}`, each optional (`limit` 1 to 100). Delete: `{channel, scheduled_message_id}`.
- **Time.** The tool accepts `post_at` as Unix seconds, a numeric string, or an ISO 8601 datetime with an explicit time zone (`2026-12-10T09:00:00-10:00`, or `Z`). A datetime without a zone is refused, because which hour it means would be a guess. It must be in the future and at most 120 days ahead (Slack's limit); this is checked before the proposal exists, and again by Slack when approved, so a proposal approved after its time gets `time_in_past` ("ask again with a new time").
- **Scope.** `chat:write` (user), already requested at sign-in and listed in the manifest (§7.11, Scopes), so no workspace needs to sign in again. Listing needs no extra scope.
- **Cancelling.** Slack refuses to cancel a message due within 60 seconds of posting, one that has posted, and an ID that is not this user's or channel's (`invalid_scheduled_message_id`); the error says so. `scheduled_message_id` is the `Q…` ID from the schedule reply or the list.
- **Listing.** Slack lists only messages scheduled through the Web API with this app's user token, for example by `slack_schedule_message`. Messages the user scheduled in the Slack app, or with another token, are not listed and cannot be cancelled here. Results are paged with `next_cursor`.
- **Errors.** `missing_scope` (names `chat:write`, then where to add it and sign in again), `time_in_past`, `time_too_far` (120 days), `restricted_too_many` (Slack's limit on scheduled messages per channel and time), `channel_not_found`, `invalid_scheduled_message_id`, `invalid_cursor`, `invalid_auth`/`not_authed`/`token_revoked`/`account_inactive` (the workspace reads as expired, as for a send), `token_expired`, and HTTP 429 or `ratelimited` (Slack rate limit, with `Retry-After`, 30 s when absent). Any other code reads "Slack refused (code)". The token never appears in an error.

**Removing a reaction: `reactions.remove` (the fourth exception).** Slack's MCP server can add a reaction but documents no tool to remove one (checked 2026-12-16). So the agent tool `slack_remove_reaction` (§10.1.3) calls the Web API `reactions.remove` directly (https://docs.slack.dev/reference/methods/reactions.remove), with the same signed-in user token as `chat.update`. Nothing else uses it.
- **Call.** `POST https://slack.com/api/reactions.remove` with a JSON body `{channel, timestamp, name}` and 20-second timeout. `name` is the emoji name; colons around it are dropped.
- **Scope.** `reactions:write` (user), already requested for `slack_add_reaction`. Slack only removes a reaction for the user who added it.
- **Nothing to remove.** `no_reaction` (no such reaction, or it is someone else's) is a success that says so, so a retry is harmless.
- **Errors.** `missing_scope` (names `reactions:write`, then where to add it and sign in again), `message_not_found`, `bad_timestamp`, `invalid_name`, `channel_not_found`, `thread_locked`, and the sign-in and rate-limit codes as for `chat.update`. Any other code reads "Slack refused to remove the reaction (code)". The token never appears in an error.

**Editing a canvas: `canvases.edit` (the fifth exception).** The agent tool `slack_update_canvas` (§10.1.3) calls the Web API `canvases.edit` directly (https://docs.slack.dev/reference/methods/canvases.edit), with the same signed-in user token as `chat.update` (read from the keychain vault, never logged or shown). Nothing else uses it.
- **Call.** `POST https://slack.com/api/canvases.edit` with a JSON body `{canvas_id, changes}` and 20-second timeout. `changes` holds exactly one change, built from the tool's flat arguments: `{operation, section_id?, document_content?}`, with `document_content` as `{type: "markdown", markdown}`; `rename` sends `title_content` in the same form instead. `canvas_id` is the bare `F…` ID.
- **Scope.** `canvases:write` (user), already requested for `slack_create_canvas`. Slack's free plan has no canvases.
- **Errors.** `canvas_not_found` ("It may have been deleted."), `canvas_editing_failed` (check the content and the section ID), `cant_edit_canvas`, `access_denied` (no permission to edit this canvas), `invalid_arguments`, `missing_scope` (names `canvases:write`, then where to add it and sign in again), the sign-in and rate-limit codes as for `chat.update`. Any other code reads "Slack refused the canvas edit (code)". The token never appears in an error.
- **Link.** The reply is only `{"ok": true}`, so the proposal's `link` is built as `https://<domain>.slack.com/docs/<team_id>/<canvas_id>`.

**Fallback and future option: direct Web API (documented, not built in v1).** If a workspace cannot use the Slack MCP server (for example, its admins approve no MCP-enabled app), a `SlackWebApiChatProvider` can implement the same trait. It is the same `ChatKind::Slack`, selected by `accounts.auth_mode='slack_user_token'`, so the core, planner, and UI do not change.
- **Auth:** a user token (`xoxp-…`) from an internal Slack app the user creates in that workspace from a manifest, pasted into PR Nexus and checked with `auth.test`.
- **Methods:**
  - `chat.postMessage` (with `thread_ts` and `reply_broadcast` for bumps) and `chat.getPermalink`;
  - `conversations.list`, `conversations.info`, and `conversations.replies`;
  - `search.messages` (scope `search:read`) and `users.info`.
- **Wire escaping:** this path sends Slack mrkdwn, so it must escape `&`→`&amp;`, `<`→`&lt;`, `>`→`&gt;` in the outgoing text.
- **Rate-limit caveat:** since 2025-05-29, commercially distributed non-Marketplace apps are limited to 1 request/min on `conversations.history` and `conversations.replies`. Internal apps are exempt (https://docs.slack.dev/changelog/2025/05/29/rate-limit-changes-for-non-marketplace-apps/). That is why this path would use one internal app per workspace, never a shared distributed app. The caveat does not apply to the MCP path, which reads only threads through `slack_read_thread`.

### 7.13 Risks: Slack via MCP

| # | Risk | Impact | Mitigation |
|---|---|---|---|
| R1 | **Reusing another app's client ID.** The user may point PR Nexus at an MCP-enabled Slack app their org already approved for another MCP client. | That app's name appears on the consent screen, in the workspace's connected apps and audit logs, and as the app shown on messages posted through it. PR Nexus depends on that app staying approved, on its registered redirect URI and port, and on its scopes. Its owner can change or revoke it at any time. Slack issues one user grant per app and user, so the two clients may share it. | Configurable: the client ID and redirect URI are settings, never in the repo. Remove workspace never revokes the grant. The recommended path is the user's own app from the **Create your Slack app** link (§7.11); switching only changes settings. |
| R2 | **Client authentication varies by app.** Apps created from the manifest are confidential and need the secret. A client ID alone works only for a PKCE-enabled app. Slack's acceptance of PKCE parameters alongside a secret on a non-PKCE app is not documented. | Sign-in fails at the code exchange. | M10 spike (§7.11): rmcp sends a public-client PKCE exchange without a secret and `client_secret_post` + PKCE with one, verified against mocks; the PKCE-only exchange is verified live against real Slack (2026-10-26); secret + PKCE on a confidential app is still to be confirmed live. First-class client secret field (keychain). Clear error naming the missing secret on `invalid_client`/`bad_client_secret`. Manual exchange fallback (§7.11), which can drop the PKCE parameters if Slack rejects them. |
| R3 | **MCP rate limits are only partly documented.** Search and send are "special". Limits are per app, so they are shared with the other client when an app is reused. | Discovery or sends get `ratelimited`. | Discovery is self-throttled to ≤10 calls/min per workspace with a 24 h cooldown (D15). Backoff on `RateLimited`. Background discovery pauses first; user-initiated sends keep priority. |
| R4 | **Loopback port collision.** A reused app has one registered redirect URI, so PR Nexus and the other client share the same port. | If both run a Slack sign-in at once, one cannot bind, or receives the other's callback. | Bind only during sign-in. Never fall back to another port. Clear port-in-use error. A callback with a foreign `state` is rejected and the flow keeps waiting. |
| R5 | **Tool schema drift.** The Slack MCP tools are not versioned. | Calls fail, or results parse wrong. | Pinned tool names and required fields, checked against `tools/list` on connect (writes disabled on mismatch). Contract tests replay recorded, scrubbed fixtures (§13). A manual check against the live server is on the pre-release checklist. |
| R6 | **Markdown conversion.** The send tool converts standard Markdown on the server. | Characters such as `*`, `_`, or `[` in PR titles get reformatted. | §7.6 wire rule and its M10 read-back check. |
| R7 | **Admin approval.** Without an approved MCP-enabled app, a workspace cannot connect. | No Slack features for that workspace. | Clear error on the consent failure. The Web API path above is the documented fallback. |

**Workspace routing (team ID).** Every Slack target, request and mapping is routed by the workspace's **team ID** (`T…`, from `auth.test` `team_id`), never by its domain.
- **Why:** on an Enterprise Grid, a channel link pasted from the browser carries the *org* host, and that host can equal another connected team's `auth.test` domain. Resolving by domain with a first match picked the wrong workspace, which answered `channel_not_found`. Slack documents `url` in `auth.test` as the workspace URL and mentions only `enterprise_id` for grids (https://docs.slack.dev/reference/methods/auth.test); that org-host links can collide with a team domain is not documented.
- **Storage:** migration 0006 adds `slack_team_id` to review requests and mappings, and drops the UNIQUE constraint on the account domain (two grid teams can share it). Requests are backfilled when their domain belongs to exactly one connected account. Mappings are not backfilled, since their domain may come from a pasted link; their first successful send pins the team. The disabled set and the priority order are settings keyed by team ID.
- **Resolution:** the team ID when set; else the one workspace whose domain matches; never a first match. A domain that matches several workspaces is ambiguous and goes through fallback.
- **CSV:** the `slack_workspace` column (and the import's workspace pick) accepts a domain or a team ID.
- **Enable switch:** a disabled workspace keeps its grant but is skipped for search, sends, bumps and status reads. Its existing requests show a "workspace disabled" note.
- **Priority:** the user orders workspaces in Settings → Slack (drag, or the up/down buttons). The order is saved.
- **Fallback:** a new request whose workspace is unknown or ambiguous probes the enabled workspaces in priority order with a read-only call (`slack_read_channel` with `limit: 1`, or the user profile for a person) before posting. It moves to the next workspace only on `channel_not_found`, `not_in_channel`, `user_not_found`, `invalid_auth` or `token_revoked`. A timeout, 5xx, rate limit or unknown error stops at once. The workspace that worked is saved on the target, the request and the matching mapping rows, and is named in the success toast and on the request row. Bumps always use the request's own workspace and never fall back.
- **Picker:** one search runs across every enabled workspace in priority order; results are merged, deduped by channel ID and labeled with the workspace name. The target chip names the workspace.

### 7.12 Config: everything org-specific is user data, not code

Nothing org-specific is hard-coded or shipped: GitHub orgs, Slack workspaces, teams, and channels are chosen by the user in onboarding and Settings, and stored in SQLite. The repo contains no company names or company data; examples and fixtures use neutral placeholders (`acme`, `team-a`, `#team-reviews`). The rule lives in AGENTS.md ("no org/workspace/channel literals in code, fixtures use placeholders") and is enforced in review.

| Key (`settings`) | Default | Example user value |
|---|---|---|
| `providers.vcs` / `providers.chat` | unset until wizard steps 1–2 | `"github"` / `"slack"` |
| `onboarding.state` | unset (wizard starts at step 1) | `{"step":"connect_chat","completed":["choose_vcs",…],"mapping_skipped":false,"slack_skipped":false,"finished_at":null}` |
| `github.tracked_orgs` | `[]`: none; onboarding asks the user to pick | `["acme","acme-labs"]` |
| `github.include_personal_repos` | `false` | false |
| `github.codeowners_paths` | `[".github/CODEOWNERS","CODEOWNERS","docs/CODEOWNERS"]` | same |
| `github.files_cap` | 3000 | same |
| `sync.focused_interval_s` / `unfocused_interval_s` | 180 / 900 | same |
| `sync.keep_closed_days` | 7 | same |
| `notify.enabled` | `true` | false turns every desktop notification off (§8.5) |
| `notify.review_requested` / `notify.ci_red` / `notify.approved` / `notify.changes_requested` | `true` | each can be turned off on its own |
| `notify.comment` | `false` | true also notifies on a new review thread |
| `slack.workspaces` | none: derived from connected Slack accounts | `acme`, `acme-labs` |
| `slack.mcp.url` | `https://mcp.slack.com/mcp` | same |
| `slack.mcp.client_id` | unset: the wizard asks for it; no client ID ships with the app (D20). The client secret is not a setting: it lives in the keychain (§9). | `<client ID of the user's Slack app>` |
| `slack.mcp.redirect_uri` | `http://127.0.0.1:47821/mcp/oauth/callback`, the same value as in `assets/slack-app-manifest.json` (a unit test keeps them equal); must match a redirect URL registered on the app exactly | `http://127.0.0.1:<port>/mcp/oauth/callback` for an existing app |
| `slack.mcp.workspace_overrides` | `{}`: every workspace uses the global client | `{"T0000000":{"client_id":"<…>","redirect_uri":"http://127.0.0.1:<port>/mcp/oauth/callback"}}` (secret in the keychain under that client ID) |
| `review.requester` | `""` | `""` |
| `review.min_bump_interval_hours` | 24 | 24 |
| `review_sla_hours` | 48 | 24. Hours before **Review now**. The same wait drives the Waiting chip and Request review when there is no Slack request. Range 1–336. Comparison is `review_wait_exceeded` (`crates/pr-nexus-core/src/sla.rs`); a stored value outside the range is treated as 48. Comparison is strict: a wait of exactly this many hours is not overdue. The Bumps due queue uses `review.bump_due_hours` and does not read this key. |
| `review_sla_working_days` | `false` | `true`. When on, only Monday–Friday hours in the machine's timezone count toward `review_sla_hours`. A weekend does not add wait. This is weekday hours, not an 8-hour workday. |
| `review_request_warn_hours` | 12 | 6. Hours of the review wait still left when the request age turns amber. It turns red once the wait is past `review_sla_hours`. Same weekday clock as Review now. Range 1–336. A stored value outside the range is treated as 12. |
| `my_prs_wip_limit` | unset (no limit) | 8. Optional cap on open pull requests in My PRs, 1–500. Empty or 0 stores null and shows no hint. |
| `review.blocked_review_required_is_ready` | `true` (§7.1 Δ, owner decision) | true |
| `review.discovery_search` | `true` (if `search:read.public` is granted) | true |
| `review.bulk_bump_max_threads` | 3 | 3 |
| `review.bump_broadcast` | `true`: a bump reply is also sent to the channel (`reply_broadcast`, same as the skill). Off: thread reply only. Settings → Requests & bumps **Also post bumps to the channel**; the preview says which. | true |
| `review.bump_due_hours` | 48. Hours after the last request or bump, with no review since, before that bump is due (§7.14). 1 to 336. | 48 |
| `review.bump_due_working_days` | `true`: Saturday and Sunday (UTC) do not count toward `review.bump_due_hours`. Off: every hour counts. | true |
| `review.bot_logins` | `[]`. Extra GitHub logins treated as bots, besides Bot actors and logins that already look like apps (`[bot]`, `-bot`, `copilot`). Settings → Rules **Extra bot logins**, one per line, at most 40. A login is letters, digits and hyphens, with an optional `[bot]` suffix. Invalid text is refused and nothing is saved. | `["review-helper"]` |
| `review.also_request_github_team` | `false` (checkbox per preview) | false |
| `projects.ticket_key_regex` | `([A-Z][A-Z0-9]+-\d+)` | e.g. restrict to the user's Jira keys |
| mapping | empty; filled by CSV import, picker, corrections | — |

### 7.14 Scheduled bumps (the queue)

Nothing is posted on a timer, and nothing in this section posts by itself. A bump becomes **due** when all of these hold, decided by `review::due::classify` in `pr-nexus-core` (the caller passes `now`):

- The pull request is open and authored by the signed-in user, and it has at least one active Slack request.
- The latest ask across those active requests — `last_bumped_at` when set, otherwise `requested_at` — is at least `review.bump_due_hours` old (default 48).
- With `review.bump_due_working_days` on (the default), only Monday–Friday UTC counts. Saturday and Sunday add nothing, so a Friday afternoon ask is not due on Monday morning. Off, every hour counts.
- No review has landed since that ask. A review is an `approved` or `changes_requested` decision. Its time is `last_activity_at` when that is at or after the ask; an older decision still stands, so it counts at the ask and the bump is not due. `review_required` and no decision are not a review. A comment-only review is not stored with a time, so it does not reset the clock.

Drafts and failing checks stay due. The queue shows them as notes, and they do not block sending, same as §7.9. Snooze hides that ask for 24 hours. Skip hides that ask until a newer request or bump. Neither one posts.

**Bumps due** is a sidebar item under To review, with the count. While its saved query is `is:open author:@me bump:due` (§8.2), it lists each due pull request on the card `bulk_preview` would send: the channel and thread that card names, the message text, and the remap note when the mapped channel moved (a new request in the mapped channel; the old thread is not bumped). One card per destination, and one message per CODEOWNERS line, the same planner as §7.7 and §7.9. The heading is that card's channel. The queue does not show a stored channel of its own.

The user can edit a note on each pull request (appended after a blank line, included in the preview and in the card fingerprint), snooze, or skip it, and **Send selected** or **Send all**. A selection that is not the plan on screen replaces the preview and posts nothing; a second click sends that plan. Send plans again with live channel names. If the channel, the channel name, or the message text is not what is on screen, nothing is posted and the queue shows the new plan. Send then uses that plan's fingerprints through the same `send_bulk` path. There is no other sender.

### 7.15 Ask to re-review a dismissed review

When a review on one of the user's own open pull requests is dismissed (a maintainer dismissed it, or a push made an approval stale), PR Nexus offers to ask that reviewer, in a Slack direct message, to look again. It is a suggested one-click action: nothing is sent on its own.

- **Detection.** The status read (`status.graphql`) already reads the last 40 review timeline items for the request age. It also asks for `REVIEW_DISMISSED_EVENT` items (when, `previousReviewState`, and the dismissed review's author) and, on each submitted review, its current `state`, the author's `name` and `avatarUrl`. These are scalars on the same slice, with no new connection, so the query cost does not change. A reviewer counts when their latest review event is a dismissal: a review submitted after it means they already looked again. A review whose state is `DISMISSED` while its event fell out of the slice counts from when it was submitted. Only open pull requests the user authored count, and bots and the author are left out. **Team restriction:** GitHub only says which team a review was given for through a per-review `onBehalfOf` connection. Reading either for every review would multiply the status query cost, so any human reviewer counts, not only members of a requested or code-owner team.
- **List and panel.** The row shows a compact chip after the title: the reviewer's avatar and **Approval dismissed** (**Changes requested dismissed** or **Review dismissed** for other states), or **Re-review requested** once the user asked after the dismissal. The detail header shows the same chip and an **Ask <first name> to re-review** button. The list row has no hover "…" menu, so the chip itself opens the dialog. Clicking either opens the dialog; nothing else sends. With one dismissed reviewer, this is unchanged.
- **Several dismissed reviewers.** When two or more reviewers have a dismissed review, the detail header and the list row show one compact chip instead of one per reviewer: up to four overlapping avatars and **N approvals dismissed** (**N reviews dismissed** when not every dismissed review was an approval), or **Re-review requested** once every one of them was asked. The detail header adds one button, **Ask N reviewers to re-review**, counting only the reviewers not asked yet unless all were. The chip and the button open the grouped dialog. A reviewer who reviewed again after the dismissal, including one who approved again, is not listed, as for one reviewer.
- **Dialog.** Same look as the review request dialog. The person picker is the Slack target picker (§7.11). It opens on the member saved for this GitHub login in an enabled workspace. Without one, it searches Slack members (`@`) for the reviewer's GitHub display name, else login, and lists the hits as buttons for the user to confirm; nothing is preselected from a search. The message is prefilled with `Hi <first name>, your approval on [<repo>#<number> <title>](<url>) was dismissed after a new push. Could you take another look?` ("review" instead of "approval" for other states) and is editable; a Markdown preview sits under it. The first name is GitHub's, else the Slack display name's, else the login. The send button reads **Send DM to <person>**, naming the recipient that is sent to. A channel, a DM id, or a person without a known workspace can't be sent to.
- **Sending.** `send_rereview_dm(pr_id, login, target, text)` re-checks that the reviewer still has a dismissed review on the pull request, then posts the text as written to the member ID (`U…`/`W…`) as the channel, through the target's own workspace only: there is no fallback to another workspace, so the recipient shown is the recipient. It is recorded as a review request in that DM (one active per DM; a new ask supersedes the last), so Follow up and bumps see it, and as a re-review ask, so the chip turns to **Re-review requested**. The member is saved for the GitHub login in that workspace (`slack_person`, one per login and workspace). The dialog's **Forget this match** removes it; picking someone else and sending replaces it.
- **Ask the review team.** The reviewer may be out of office, so the dialog starts with two pill buttons (a `radiogroup`; the selected pill is violet, the other neutral): **Ask <first name> (DM)**, selected by default and the behavior above, or **Ask the review team**. The team option uses the existing team request path (§7.7, §7.11) and sends nothing new of its own. It plans from the stored owners (`review_teams`), as the review request dialog does. When several CODEOWNERS lines still need an approval, the bulk preview for this one pull request plans one message per line, and lines that share a channel share a message. Otherwise the channel is the one the review request dialog would open on: an open request in a channel still mapped to the teams first, then the mapped channel the dialog would preselect. A thread left behind by a remap (`previous`) is not picked. A re-review DM is stored as a request in that DM, so direct messages and member IDs are never taken as the team channel. An open request in the chosen channel makes the message a bump in its thread; otherwise it is a new request. Each message is shown with **New message in #<channel> · <workspace>** or **Bump in the existing thread in #<channel> · <workspace>**, plus the existing Markdown preview of its exact text; the team text is the usual request or bump text and is not edited here (use **Request review** to add a note). Sending calls the existing `send_review` once per shown message, with the previewed channel, teams and action, so the channel shown is the channel sent to. The button reads **Send request**, **Bump in thread**, or **Send N messages**. Running checks stop the first click as in the review request dialog, and a draft is marked ready by the send. When no team channel is mapped (or the plan fails), **Ask the review team** is disabled with a short hint. A team send is an ordinary review request or bump, recorded as such for Follow up. It is not recorded as a re-review ask, so the dismissed chip stays **Approval dismissed**: the reviewer was not asked personally and can still be DMed.
- **Grouped dialog.** Titled **Ask N reviewers to re-review**. It keeps the pill toggle: **Ask N reviewers (DM)**, selected by default, or **Ask the review team**, with the same team behavior as above. In DM mode it lists the dismissed reviewers with checkboxes. All are checked, except that reviewers already asked since the dismissal start unchecked and are labelled **Already asked**; they can be checked again. Each row shows the reviewer's avatar and name, and the Slack person saved for their GitHub login with **Change** (opens the person picker for that row) and **Forget**. A checked reviewer with no saved match gets the Slack member search by their GitHub name, with the hits as pills under their row; none is preselected. One shared, editable message goes to every checked reviewer: `Hi, your approval on [<repo>#<number> <title>](<url>) was dismissed after a new push. Could you take another look?` ("review" when not every dismissed review was an approval), with no first name. The button reads **Send N DMs**, or **Send DM to <name>** when one reviewer is left. It is disabled while no checked reviewer is left, or while a checked reviewer has no Slack match; a hint then says `Pick a Slack match for <names>, or uncheck them.` Sending calls the existing `send_rereview_dm` once per checked, matched reviewer, one after another, each to the Slack person shown on that row. Each sent DM is recorded as a re-review ask, so that reviewer turns to **Re-review requested**. If every DM goes out, the dialog closes with a toast naming them. If some fail, the dialog stays open: sent rows show **Sent ✓** and can't be sent again, failed rows show the error, and a summary says how many went out, who was asked and who failed. Sending again retries only the failed ones. Nothing is sent until the user clicks Send.
- **Agents.** `get_pr` (§10.1) returns `dismissed_reviews` on the user's own open pull requests: `login`, `name`, `avatar_url`, `dismissed_at`, `previous_state` and `asked_at`, omitted when empty. There is no separate send tool: an agent finds the person with `slack_search_users` and sends with `slack_send_message`, with the user ID as `channel_id`.

## 8. Projects & UI

### 8.1 Projects and auto-link rules

- A project is a local, user-defined group. It is the primary navigation; orgs are only a filter.
- Links live in `pr_projects` (many-to-many); a PR can belong to several projects. Rules are evaluated after every account sync over all of that account's PRs (a superset of "new or changed", cheap at this scale), and again after a rule is created, edited or deleted and after a Restore:
  1. Links with `source='manual'` or `'excluded'` are never touched by rules.
  2. For each active rule, ordered by `priority` desc, a match inserts `source='rule'`. This is skipped if an `excluded` row exists for the same (PR, project).
  3. Rule links whose rule no longer matches are removed. Manual links are kept.
- Rule kinds:
  - `TicketKeyInBranch`: a key extracted from `head_ref` (and title) with `projects.ticket_key_regex`, compared case-insensitively to the pattern (e.g. `PROJ-123` or `PROJ-*`). The extraction regex is also applied case-insensitively, so a branch such as `feat/proj-123-login` yields `PROJ-123`;
  - `BranchRegex`;
  - `Label` (exact);
  - `Repo` (`owner/name` glob);
  - `TitleRegex`.
- Regexes are compiled once, with the `regex` crate (no backtracking, so they are safe against untrusted titles), with a 1 MiB size limit and patterns of at most 256 characters. Saving an empty, too long or invalid pattern is rejected with an inline error. A stored rule that no longer compiles is skipped and counted, never fatal.
- When several rules of one project match, the link records the highest-priority rule (ties: lowest id). Deleting a rule removes its links, then relinking lets another matching rule take over.
- **Link semantics:**
  - Adding a PR by hand writes `manual`, which overrides a `rule` or `excluded` row.
  - Removing a plain manual link deletes it. Removing a rule link, or a manual link that a rule would re-create, writes `excluded` so the next sync does not bring it back.
  - **Restore** deletes the `excluded` row; the rules then decide again.
- **Manual links** (the spec allows no per-row buttons and no second bulk action, D16; so the least intrusive options were chosen, D21):
  - **Drag and drop:** drag a row onto a project in the sidebar or onto a project section header. Dragging a selected row drags the whole selection (distinct `PrId`s), including PRs picked with Select all that are not loaded; the drag image is an `N PRs` badge. The drop target highlights. The links are written all or nothing in one transaction, and a short confirmation (`Added 2 PRs to Billing`) appears with **Undo**. `link_prs` returns what each changed row was before (not linked, rule link with its rule, or excluded); Undo sends that back to `undo_link_prs`, which in one transaction restores each row that is still manual (a rule deleted in the meantime leaves no link) and leaves rows changed since alone.
  - **Project dialog → Add pull request:** a search field (title, repo, `#number`) listing up to 8 open PRs not yet linked; `Enter` adds the first. This is the keyboard path.
- **Project dialog** (section `⋯` → Edit auto-link rules):
  - Color swatches (`#rrggbb`).
  - Rules editor: one row per rule with kind, pattern, priority, Save and Delete, plus Add rule. A debounced (250 ms) live preview reads `Matches N open PRs`; it counts open, non-hidden PRs and shows the validation error instead when the pattern is invalid.
  - Linked pull requests: each with a `Manual`, `Rule` (tooltip: the rule) or `Excluded` badge and Remove or Restore.
- PRs with no project go to an **Unassigned** section, pinned first in My PRs (PRs still to sort) and last in To review.

### 8.2 Views (wireframes)

**Visual style.** Dark, Linear-like, dense:
- compact rows (about 44 px, two lines: title, then `owner/repo · CI`);
- collapsible project sections with a count and a tri-state checkbox;
- a row checkbox on every PR;
- a **floating bulk action bar** at the bottom center that appears only while something is selected;
- muted text, one accent color (violet) for the primary action and the selection, status pills for review decision.
- **pending reviewers** next to the review pill: a stack of 20 px avatars of the requested users and teams that have not reviewed yet. Users first, then teams, each by login case-insensitively, so the order does not change between syncs. More than 3 draws the first 3 overlapped plus a `+N` chip. Teams without an avatar, and any avatar that fails to load, show initials (teams in a square, users in a circle). Hovering or focusing the stack shows the shared Tooltip with everyone: `Name (@login)` for users, `Team name (org/slug)` for teams. The names and avatar URLs come from the same `reviewRequests` nodes as the search fragment (cheap scalars, no extra query) and live in `pr_requested_reviewers.name` / `avatar_url` (migration 0003, nullable, so older rows show initials until the next sync). Every sync replaces a PR's requests, so a reviewer who submits a review drops off on the next sync. URLs carry an explicit size (`s=64`); the stack is never taller than a text line, so the row height does not change.

Approved mockups (AI-generated; style references, not pixel specs):
- [`docs/ui/list-view.jpg`](ui/list-view.jpg): list, sync footer, bulk bar, per-row request indicator (Slack icon + `Requested · 2d ago` / `Bumped · 5h ago` / dimmed `Not requested`; no action buttons on rows). Known differences, where the spec wins:
  - the **funnel filter button** next to the search bar is missing in the mockup but required;
  - project section headers need their own tri-state checkbox (the mockup only shows the collapse chevron);
  - the request indicator also carries the ↗ link to the original Slack message.
- [`docs/ui/slack-preview.jpg`](ui/slack-preview.jpg): the Slack preview modal only (cropped; in the app it sits centered over the dimmed list view). The rendered message is illustrative: the real text is the §7.6 template, byte-exact, and the sender shown is **you** (messages are posted with your user token), not an "APP" bot. Bumps appear in a separate "Bump · thread reply" group per channel.

**Layout.**
- **Sidebar** (navigation only, no persistent filters on the project list): My PRs, To review, **Bumps due** (the count of due bumps, opening the queue in §7.14 while its query is still the default), then a **Views** section and a **Projects** section listing active projects in alphabetical order (case-insensitive, numbers in numeric order, so `beta 2` comes before `beta 10`), with a `+` (New project) button. Each project row shows how many pull requests belong to it, in the same right-aligned muted pill as a view badge. The count is the open list that selecting the project shows, before the toolbar search and the menu filters: not hidden, not snoozed, and not merged or closed. A pull request in several projects counts in each of them. Zero and an unknown count stay blank. Above 99 the badge reads `99+`. The count comes from one local list read, again after each sync and when links change, and does not call GitHub once per project. **…** on a project row opens **Edit auto-link rules**, **Archive project**, and **Delete project**. Delete asks `Delete Name? This cannot be undone.` The control shares the badge's slot. It is shown only while the row is hovered, while the control itself has keyboard focus, or while its menu is open — the badge hides while it is shown — and a right-click, Shift+F10, or the Context menu key opens the same menu. A long name truncates with an ellipsis and does not cover the badge. That project order is display only: project identity, the selected view, and stored `sort_order` stay as they are, and My PRs, To review, Bumps due, custom views, the Views header, New view, New project, the empty state, and the footer are not part of the sort. A create or rename re-sorts on the next render. With no projects it shows an empty state ("No projects yet…") with a **Create project** button; both open an inline name field (`Enter` creates via `create_project`: trimmed, non-empty, unique; `Esc` cancels) and select the new project. Settings is **not** a project entry. There is no org checkbox list here; orgs are a filter in the menu.
- **Sidebar footer:** Settings, then sync status plus a refresh button: `● Synced · 2m ago  ⟳`, `◌ Checking my PRs… 40/132`, `▲ Rate limited · resets 14:32  ⟳`, or `▲ Sync failed · <reason>  ⟳` (§6). Clicking the text shows per-account detail.
- **Sidebar search:** the sidebar header row holds the logo and **PR Nexus**, and a search icon button at its right end (**Search views and projects**). Clicking it replaces the name with a compact search input next to the logo, focused. There is no keyboard shortcut: `Mod+K` is the command palette and `/` the list search. Typing filters the Views and Projects sections by name, case-insensitively, and marks the matched text. A parent view stays when it or one of its children matches, and its children stay when the parent matches. A section with no match is hidden, and **No matches** shows when nothing matches. Folded sections and folded parents show their matches while searching, and go back to their saved fold afterwards. Views cannot be dragged while searching. `Esc` or the **×** button (**Clear sidebar search**) empties the query and collapses back to the icon, which takes focus. `Enter` opens the first match, views in sidebar order before projects, and closes the search.
- **Custom views.** A **Views** header, styled like Projects (an uppercase muted label with an icon), sits above the view rows. Its `+` is **New view**: the tooltip and accessible name are `New view`, and it opens a compact dialog with a name and a query. There is no New view row. The query is the same search field as the toolbar, with the same qualifier help. Creating it selects the view. Opening it runs the query and keeps Sort, Group, and Filter. **…** on every view row opens **Rename**, **Edit filters**, **Duplicate**, **Move to** on a custom view, and **Delete**. The control shares one fixed slot with that row's count badge. It is shown only while that row is hovered, while the control itself has keyboard focus, or while its menu is open — the badge hides while it is shown — not because the view is selected. A right-click, and Shift+F10 or the Context menu key, open the same menu. Delete asks `Delete “Name”?`. The three defaults cannot be deleted: that item is **Reset to default**, which restores the name and the query and leaves Sort, Group, and Filter alone. Defaults can still be renamed and edited. The catalog is `settings` key `sidebar.views` (no new table). Keys stay `mine`, `to_review`, `bumps_due`, and `custom:<n>` (`n` starts at 1). A missing or broken catalog loads the three defaults. A save that drops a default puts that default back. Names are unique, trimmed, and at most 80 characters. A query with an unfinished quote is rejected in the dialog; a stored one is loaded as empty so the list still opens. An existing `view_state` row, including one saved before custom views, keeps its grouping and filters. Duplicating copies the query and that `view_state` onto the new key. Dragging a custom view among the others at the same level reorders that level. Every view row, including the three defaults, shows how many pull requests match its query. The count is that query's open list (not hidden, not snoozed, and not merged or closed unless the query asks for them), before the toolbar search and the menu filters. It is read from the local cache, again after each sync and when the query changes, and it does not call GitHub once per view. A query with a qualifier the cache cannot decide uses that view's last search, and only when every reported hit came back; otherwise the badge stays blank instead of a short page or a zero. Zero stays blank. Above 99 the badge reads `99+`. Those badges are a muted pill. Bumps due keeps its accent pill, and while its query is the default the number is still the due-bump count (§7.14). Project rows are counted with the Projects section above.
- **Parent views.** My PRs and To review can parent a custom view. Bumps due cannot, and a custom view cannot parent another. A view created while My PRs, To review, or one of their children is open stores that parent and only the extra rule: the open view's own rule plus search-field text that is not already in the effective rule. Menu filters with no qualifier stay out of it. The list, the badge, and the sync hint use the parent rule and that extra rule together, so a later edit to the parent reaches every child. Children render under the parent, indented, with a thin vertical line and an elbow on each child. A parent that has children shows a chevron that hides them. Edit filters adds a Parent field (None, My PRs, To review) and, while a parent is chosen, the combined rule. Duplicate copies the name, the query, and the parent, and does not take the current search field. A catalog saved before parents existed stays flat. A stored parent other than My PRs or To review is dropped on load. A custom view can be dragged onto My PRs or To review to become its child, onto the other of those two to move, or below Bumps due to clear its parent. Dropping it on a sibling at the same level reorders that level. The three defaults are not draggable, and Bumps due is not a drop target. A view that already has children cannot be nested. The stored rule is rewritten so the list stays the same when it can: moving under a parent drops qualifiers that parent already has; moving to the top level stores the parent rule and the view's own rule; moving between parents starts from that combined rule and then drops the new parent's qualifiers. When the new parent would add a qualifier the current rule does not already require, the drop asks `Under To review it will also need review-requested:@me (N → M PRs). Move anyway?`. `is:open` is left out of that question when the list was already limited to open pull requests. The counts are included when both rules can be counted from synced rows, and left off when a qualifier needs GitHub. **Move to** in the … menu (My PRs, To review, Top level) uses the same move.
- **Collapsible sections.** The Views and Projects labels fold that section. A chevron takes the place of the section icon while the pointer is over the header, and it stays visible while the section is collapsed. Enter and Space fold it when the label is focused, and the label exposes `aria-expanded`. The `+` button still creates a view or a project and does not fold the section. A folded section shows a total only when every row's count is already known; otherwise it shows nothing. The command palette still jumps to every view and project. Folding one section gives the other the height it freed. The project list scrolls on its own, as before. When Projects is folded, the view list scrolls instead. Both choices, and which parents are folded, are the `sidebar.collapse` setting.
- **Default queries.** Each default is a rule, shown in Edit filters: My PRs is `is:open author:@me`, To review is `is:open review-requested:@me`, and Bumps due is `is:open author:@me bump:due`. `bump:due` is decided on this machine from the same due set as the queue (§7.14) and is never sent to GitHub. `is:open`, `is:closed`, `is:merged`, `is:draft`, `is:pr`, `state:open`, `state:closed`, `draft:true`, `draft:false`, `author:@me`, and `review-requested:@me` are also decided from synced rows when they appear in a view rule, so the three defaults stay the lists they already were. `is:open` and `state:open` do not add a filter: the list's open scope still hides merged and closed rows until Archived is on. `is:closed`, `is:merged`, `state:closed`, and a negated `is:open` or `state:open` let those rows through. As on GitHub, `is:closed` and `state:closed` match merged rows too; `is:merged` matches only merged ones. A rule that uses any other qualifier (for example `label:` or `author:ada`) is sent through the existing GitHub search with every `bump:` token removed, and then only `bump:` is applied locally. When that rule also lets merged or closed rows through, `is:open` and `state:open` are left out of the search too, since GitHub would AND them with `is:merged` or `is:closed` and find nothing (a child of My PRs with `is:merged label:bug`). Free text in the rule is ANDed with the toolbar's free text. A qualifier typed in the toolbar still replaces membership, including the view rule. While Bumps due's query is exactly that default, the sidebar opens the queue. Any other query opens the normal list.
- **Header:** view title and subtitle, the **search bar**, and a single small **filter icon button** (funnel). There is **no** overflow `⋯` button in the header. In a project view the header carries compact **Add PR** (opens a searchable popover over open unlinked pull requests by title, repo, `#number`, `owner/repo#n`, or PR URL) and **Archive** / **Unarchive** buttons (an archived project also shows an `Archived` badge, and the sidebar exposes a collapsible `Archived (N)` group when archived projects exist). On My PRs the list toolbar ends with **More** (`…`), whose menu is **Copy stand-up recap**.
- **Subtitle:** in My PRs and To review, `N open PRs across P projects`, where P counts the active projects (archived ones only when the Archived filter is on), plus `· U unassigned` when some shown PRs have no project. In a project view it reads `N open PRs in this project`. In a project view the title can be double-clicked to rename the project, like a section title. On My PRs, when `my_prs_wip_limit` is set and open pull requests are over it, the subtitle adds an amber hint, `Over the open PR limit (N of M)`. It is a hint, not an error, and other views do not show it.
- **Desktop shell:** the main window opens maximized on first launch; afterwards its size, position and maximized state are restored (`tauri-plugin-window-state`, never the visibility flag). Release builds (bundled frontend) suppress the WebView's native context menu (Reload, Inspect Element); dev builds keep it. Native file drops are disabled on the window so HTML5 row drag and drop works.
- **List header:** a global tri-state checkbox with `N of M selected` (or, when nothing is selected, `M open PRs` when every row is open and `M PRs` when merged or closed rows are included). M is the number of rows the checkbox selects.

**List (home)**:

```
┌──────────────────┬──────────────────────────────────────────────────────────────────────────┐
│ ◆ PR Nexus       │ Pull Requests              [🔍 Search or filter…                ] [⏷] │
│ VIEWS          + │ 5 open PRs across 2 projects                                             │
│ ⌂ My PRs       2 │ ⊟ 2 of 5 selected                                                        │
│ ◷ To review    1 │ ┌ ▾ ⊟ Auth V2 (3) ────────────────────────────────────────────────── ⋯ ┐ │
│ ▤ PROJECTS     + │ │ ☑ #142 Migrate login to new auth +1 ✓Approved 💬0  ⧉ Bumped · 5h ago ↗│ │
│   ● Auth V2    3 │ │   acme/webapp · ● Passing                                            │ │
│   ● Billing    2 │ │ ☑ #138 Add passkeys support  ● Review pending 💬1  ⧉ Not requested  │ │
│                  │ │   acme/auth-service · ● Passing                                      │ │
│                  │ │ ☐ #135 Refresh token rotation ✕ Changes req. 💬3  ⧉ Not requested   │ │
│                  │ │   acme/auth-service · ● Failing                                      │ │
│                  │ └──────────────────────────────────────────────────────────────────────┘ │
│                  │ ▸ ⊟ Billing revamp (2) · collapsed                                    ⋯  │
│                  │ ┌ ▾ ☐ Unassigned (1) ──────────────────────────────────────────────────┐ │
│                  │ │ ☐ #23  Fix tax calculation   ● Review pending 💬0 ⧉ Requested · 5d ↗│ │
│                  │ │   acme/billing · ● Passing                                           │ │
│                  │ └──────────────────────────────────────────────────────────────────────┘ │
│ ⚙ Settings       │                                                                          │
│ ● Synced · 2m  ⟳ │      ┌ 2 selected │ [Request / bump on Slack] │ [✕ Clear] ┐              │
└──────────────────┴──────────────────────────────────────────────────────────────────────────┘
 ☐ none · ⊟ partly selected · ☑ all · 💬 unresolved threads · ⧉ Slack icon (grey = not requested) · ↗ original Slack request
 ⋯ project actions (auto-link rules) · double-click a project title to rename · no per-row buttons
```

**Project sections.**
- Header: collapse chevron, tri-state checkbox, project name, count, and (for real projects, not Unassigned) a small `⋯` menu at the right.
- **Empty projects** keep their section in Project grouping (`No PRs here yet. Drag PRs onto this project, use Add to project (p), or add an auto-link rule from the actions menu.`) so they can be renamed and receive drops. A search or any menu filter hides empty sections. A project view shows only its own empty section.
- **Rename:** double-click the project title to edit it inline. `Enter` saves (trimmed, non-empty, unique; otherwise an inline error and the editor stays open), `Esc` or clicking away cancels and restores the old name. It calls `rename_project`. Unassigned cannot be renamed.
- The section `⋯` menu holds **project-level actions only**, kept minimal: Edit auto-link rules (§8.1), Archive project, Delete project (with confirmation). It has no Rename entry (use double-click) and no Select all entry (use the checkbox).

**Selection: three levels, tri-state.**
- Levels: the **global** checkbox in the list header, one per **project section** header, one per **row**.
- Selection is a set of `PrId`s held in the view's frontend state; section and global states are derived, never stored.
- A parent shows ☑ when all its visible children are selected, ⊟ (indeterminate, `aria-checked="mixed"`) when some are, ☐ when none are.
- Toggling a parent: if it is ☑ it deselects all its visible children; otherwise (☐ or ⊟) it selects all of them.
- **Visible** means passing the current filters and search. The global checkbox covers all visible rows across sections, collapsed sections included. Rows in collapsed sections match, so they count as visible. Rows hidden by a filter or search are never selected by a parent toggle. Rows already selected that a later filter hides stay in the selection, so they come back checked when the filter changes again, but they are **not active**: the header count, the bar's `N selected`, **Request / bump on Slack**, **Add to project**, drag and the sidebar's **Add N selected PRs** all use only the selected rows that match now, and the bar adds `· 1 hidden by filters, not included`. Unchecking the global checkbox (☑) clears the whole selection, hidden rows included; `Clear` and `Esc` do too. A section checkbox only toggles its own matching rows.
- **Identity, not position:** a PR in several projects appears in several sections. Checking it in one section checks it in all of them, and every section containing it recomputes its state (a collapsed section can show ⊟ because of it). Counts and bulk actions use distinct `PrId`s, so the bar's `N selected` and the preview never double-count.
- Selection is per view and session-only (not saved in `view_state`); switching views keeps each view's selection until the app quits.

**Add to project.** The selection bar has **Add to project** (folder-plus icon; `p`, which acts on the focused row when nothing is selected). It opens a menu above the bar: the non-archived projects with their color dots, a separator, then **New project from selection…**, which turns the menu into a name field (`Enter to create with N PRs · Esc to go back`; same trimmed, non-empty, unique rule as rename, with the error inline). Picking a project calls `link_prs`; creating calls `create_project_with_prs`, which inserts the project and its manual links in one transaction, so an unknown PR id leaves no empty project behind. Either way a toast confirms (`Added 2 PRs to Billing`, `Created Launch with 2 PRs`) and the sidebar scrolls to the project and highlights it for 1.5 s. Arrow keys move through the menu, `Esc` steps back from the field and then closes it, and a click outside closes it. Switching views or clearing the selection closes it. The sidebar's **+** field shows **Add N selected PRs** (checked by default) while the list has a selection, and then also uses `create_project_with_prs` before opening the new project.

**Copy as Markdown.** The selection bar has **Copy as Markdown** (copy icon; `Cmd/Ctrl+Shift+C` while something is selected). It writes the active selection to the clipboard as a Markdown list, one `- [title](url)` line per PR in the list's visible order, with a trailing newline. Titles are trimmed and `[`, `]` and `\` are escaped so the links stay intact. Only loaded rows are copied. The clipboard write uses `navigator.clipboard.writeText`, falling back to a hidden textarea and `execCommand("copy")`. A toast confirms (`Copied 3 PRs as Markdown`); a failure shows an error toast. While the selection bar is visible, toasts sit centered just above it, in the list column, so they never cover its buttons.

**Copy stand-up recap.** My PRs has the action in the toolbar **More** menu. It is not a selection action. It loads My PRs with Archived and closed on (so merged rows still kept for `sync.keep_closed_days` are included), no other filters, up to 5,000 rows, and dedupes by id. Hidden rows stay out. Formatting is `standupRecap` in `app/src/list/standup.ts` (time injected). The header is `## Stand-up · since Monday` (the previous weekday: Tuesday starts Monday, and Monday, Saturday and Sunday start Friday, at local midnight). Empty sections are omitted. One line per PR, `- [title](url)`, with `[`, `]` and `\` escaped. A pull request is in the first matching group only:

- **Merged** — `state` merged and `updated_at` on or after the last working day. The list has no merge time, so `updated_at` stands in for it.
- **Drafts** — open drafts, including ones whose CI is failing.
- **Changes requested** — open, changes requested. This wins over failing CI.
- **Ready to merge** — open, approved, CI not pending or failing, no conflicts.
- **CI failing** — open, checks failing. Informational.
- **Waiting for review** — open, a reviewer or a Slack request, not approved. The line adds the age (` · 3d`, hours under 72, `<1h` under an hour), from the Slack request or else `created_at`. Oldest first. Other groups are newest `updated_at` first.

**Reviewed by me** is a last section, since the last working day, only when a review time is passed in. The list does not store that time, so the app omits the section. Closed (not merged) rows are omitted. An empty recap is `Nothing to report.` A toast says `Copied stand-up recap`.

**Selection bar and the detail panel.** The selection bar is centered in the list column, not the window, and is never wider than that column, so the detail panel never covers it. The list column keeps the width it was given, so toolbar controls and row contents stay inside it and do not paint over the detail panel. It watches the column width (`ResizeObserver`) and folds in steps. **More actions** (`…`) is always on the bar. On a wide column its menu holds **Mark as read**, **Mark all as read**, the snooze and mute items (§8.2 Unread, snooze and mute), **Add to merge queue** when a selected pull request's base branch requires one, then **Close PR** (or **Close N PRs**). Under 880 px, **Add to project** and **Copy as Markdown** move into that same menu, above those items: `Enter`/`Space` opens it, focus goes to the first item, arrow keys move, `Esc` closes it and returns focus to the button, and a click outside closes it. Add and Copy still show their shortcuts. Add to project then opens its menu above the `…` button. Under 480 px, the count shortens to `5` (`5 (+2 hidden)` with filtered-out picks) and the primary button to the Slack mark and **Slack** (accessible name unchanged). If that shortened bar still does not fit the column, it wraps onto a second line instead of cutting the count off. The primary action, **Approve** (when shown), and **✕ Clear selection** are always visible, and `p` and `Cmd/Ctrl+Shift+C` work at every width.

**Unread, snooze and mute.** A small violet dot on a row means new commits, comments, reviews, or a CI change since that pull request's detail was last opened. Activity is the head SHA, check rollup, review decision, review-thread counts, and `updated_at` (a conversation comment that does not open a review thread still moves `updated_at`; a title or label edit can too). The first time a pull request is seen, that activity is stored as already read, so existing rows do not all light up. Opening the detail marks it read. **Mark as read** marks the active selection; **Mark all as read** marks every pull request in the current filtered view. Both live in the selection **More actions** menu. Last-seen, snooze and mute are local (`pr_attention`, migration 0011), keyed by node id.

**Snooze for 1 day** and **Snooze for 1 week** hide the row from the default list, from its counts, and from the menu bar counts (§8.5) until that time. They do not come back early when something new happens. **Snooze until update** hides it until the next activity signal, then it returns unread. **Unsnooze** brings it back now. The **Snoozed** chip shows only snoozed rows and stacks with the other filters; while it is on, the header reads `N snoozed PRs`. When every row in the view is snoozed, the empty state says so and offers **Show snoozed**.

**Mute** hides the unread dot and leaves the row out of the unread count and the menu bar counts (§8.5) until **Unmute**. The row stays in the default list. There is no separate muted filter. Snooze and mute are also in the detail header's **More actions** menu for an open pull request, above Close PR. The same menus offer them for the selection.

**Unread** is a chip like Starred: it stacks with the quick filter and the other menu filters. Its count is how many unread rows the other filters would leave, including the quick filter, and it does not drop to zero just because the chip is on. Muted rows are not unread. Snoozed rows are out of that count unless the Snoozed chip is on.

**Close pull requests.** **Close PR** in the detail header's **More actions** menu, and **Close PR** / **Close N PRs** in the selection bar's menu, both open one confirmation. It names every pull request that will close, has an optional comment, and buttons **Cancel** and **Close PR** (or **Close N PRs**). `Enter` never confirms, including from the comment box; `Esc` cancels. A comment is posted on each pull request, then it is closed. An empty or whitespace-only comment closes without one. The branch is not deleted and nothing is merged. A pull request that is already closed or merged is skipped and leaves the open list. Each failure is listed on that pull request. If the comment was posted and the close then failed, the message says so, and a retry with the same comment does not post it again. Closed and skipped pull requests leave the open list at once, leave the selection, and close the detail panel when it was showing one of them. Up to 4 close at a time. When GitHub says this user cannot close, the detail item is disabled and the error is `You don't have permission to close this pull request.`

**Merge queue.** When the base branch requires a merge queue, the merge card replaces Merge with **Add to merge queue** and hides the method menu. The first click asks (`Add to the merge queue? GitHub merges it from the queue.`); the second sends GraphQL `enqueuePullRequest` with the pull request id and the head commit the user is looking at (`expectedHeadOid`). **Remove from queue** asks, then calls `dequeuePullRequest` with that same pull request id (not the queue entry id). Nothing is added, removed, or merged unless the user confirms. A pull request that is closed, merged, a draft, already queued or merging, conflicting, behind, or not ready stays out; the button is disabled with that reason. Failed and removed entries can be added again once the pull request is ready. The list row and the detail sentence show the queue: **In queue · #2 · ~5 min** (position, and a rounded estimate when GitHub sends `estimatedTimeToMerge` in seconds), **Merging**, **Queue failed**, or **Removed from queue**. `BranchProtectionRule` has no `requiresMergeQueue` field and `Ref` has no `mergeQueue`. `PullRequest.isMergeQueueEnabled` is GitHub's answer for branch protection "Require merge queue" and a ruleset rule of type `MERGE_QUEUE`. `PullRequest.mergeQueue` is the queue for the base branch. Entry states `QUEUED`, `AWAITING_CHECKS`, and `MERGEABLE` show as queued, `LOCKED` as merging, and `UNMERGEABLE` as failed while the entry exists. After the entry is gone, the newest `RemovedFromMergeQueueEvent` shows as removed. The selection menu's **Add to merge queue** opens one confirmation that names who will be added and who is skipped, with the reason. `Enter` never confirms. A skip is not a failure. Direct merge, including an admin bypass, is not offered while a queue is required. Auto-merge stays available until the pull request is in the queue.

**Approve pull requests.** The selection bar has a visible **Approve** button (check icon, right after the primary action). GitHub does not let anyone approve their own pull request, so the button is hidden when every selected pull request is authored by the viewer (the active profile's GitHub login, compared case-insensitively). With a mixed selection the button stays, and it opens the confirmation with only the pull requests the viewer did not write; the viewer's own ones are left out silently. A selected pull request whose row is not loaded, or any selection while the viewer's login is unknown, still counts as approvable. It is the only Approve action: the row, the detail panel's **More actions** menu, the command palette and the keyboard shortcuts have none. Approve opens one confirmation that first reads every selected pull request fresh from GitHub in one request per 100 (`nodes(ids:)`: state, draft flag, head commit, author, and the viewer's latest review), showing `Checking pull requests…` meanwhile. It then lists **Will Approve (N)** and **Skipped (M)**. A pull request is skipped, with the reason on its line, when it is merged (`Already merged.`), closed (`Closed.`), the viewer's own (`Your own PR. GitHub doesn't let you approve it.`), already approved by the viewer at its current head (`You already approved the latest commit.`), no longer returned by GitHub, or the provider is not GitHub. A draft is approved too and carries a **Draft** tag, with the note that drafts can't be merged until marked ready. A pull request the viewer approved at an older commit is approved again and tagged **Re-approve**. The dialog has an optional comment (empty by default) sent as the review body, and buttons **Cancel** and **Approve PR** (or **Approve N PRs**), disabled when nothing would be approved. `Enter` never confirms; `Esc` cancels. Confirming re-reads the pull requests, then submits an `APPROVE` review pinned to the head commit the preview showed (`addPullRequestReview` with `commitOID`). A pull request whose head moved since the preview is not approved and fails with `New commits were pushed after you checked. Review them, then approve again.`; one that became merged, closed, or approved in the meantime is skipped. Up to 2 approvals are sent at once, and one failure does not stop the others. Approved rows are re-read from GitHub so the list shows the new review state; the next sync catches up if that read fails. When every approval succeeds, the dialog closes with the toast `Approved N pull requests.`. Otherwise it shows **Approval results**: a summary (`Approved 3 · Skipped 2 · Failed 1`) and one line per pull request with its outcome and message, plus **Check failed again** (a fresh preview of the failed ones) and **Done**. When GitHub refuses for lack of access, the message says what the token needs: the `repo` scope for a classic token, or Pull requests set to Read and write for a fine-grained token. Nothing is merged. Approving is not exposed as an MCP tool.

**Icons and tooltips.** Buttons pair a 16 px line icon (`app/src/icons.tsx`) with their label: the Slack mark on Request / bump on Slack, a copy icon on Copy as Markdown, the GitHub mark on Open on GitHub and Connect, an icon-only ✕ on the selection bar's Clear selection (tooltip `Clear selection`, `Esc`), folder-plus on Add to project, chevrons on the wizard's Back and Next, and so on. Dialog, banner and toast close buttons are icon-only ✕ (`CloseButton`, accessible name `Close` or what it dismisses). Every icon-only button, and the selection-bar buttons, have a shared `Tooltip` instead of a native `title`: it shows after 350 ms of hover or at once on keyboard focus (not when a click or a dialog opening moves focus), hides on leave, blur or `Esc`, gives the label, the shortcut if any and a one-line explanation, and is linked with `aria-describedby`. A shortcut chip on a row control is shown only when that key acts on that row. Enter, Shift+s and `o` act on the focused row, so those chips appear on the focused row's title, star and GitHub button, and not on the row under the pointer.

**Text fields.** Every text input and textarea turns off spellcheck, autocorrect, autocapitalize and autocomplete (`plainText` in `app/src/textInput.ts`), set per element because WKWebView does not reliably inherit them. A free-text Slack message `<textarea>` may keep spellcheck (marked `data-prose`) but never autocorrect; today there is none (previews are read-only). `text-fields.test.ts` fails on a field without the spread or one that overrides it after the spread. As a safety net, `guardTextFields(document)` (started in `main.tsx`) applies the same attributes to any text field the spread missed, including fields added later or changed afterwards.

**Rows have no action buttons.** A row is selected only with its checkbox (or `x`). The **only** Slack action in the list is the floating bar's **Request / bump on Slack**, which decides request vs bump per PR and per channel from `review_requests` (§7.7, §7.9).

Row content, each part toggled under **Show**: number and title; `owner/repo`; CI (colored dot + label); **next-action badge** (below); 💬 unresolved thread count (default on; icon + number, tooltip and accessible label `N unresolved of M review threads`, dimmed at 0; never a bare `0/0`); owning teams; last activity; project badges (`+1` when in several projects); the **Slack request indicator**. When the detail overview has been loaded and it contains bot comments, the title line also shows a small **bot** mark (`N bot comments`). The mark stays absent until then: list sync does not fetch comment text. Layout matches the mockup: title and repo on the left, then aligned next-action, threads, and Slack columns.

The number and title are one button, cut off with an ellipsis (two lines when the row is compact). Its tooltip's first line is the full `#number title`, wrapping at about 420px. The second line is `Click for readiness and code owners`. The Enter chip sits on that second line only when the row is focused, because Enter opens the focused row, not the one under the pointer. The same full-text tooltip, still the shared `Tooltip` and never a native `title`, is used wherever a pull request title or a project or view name is truncated: group headers, the list heading for a project, the detail header, bulk and confirmation rows, the command palette, stack rows, and sidebar project and view names. The bubble flips or shifts to stay inside the window.

**Next-action badge.** Each row says what should happen next, computed by the pure `nextAction(row, viewKey, now, sla)` (`app/src/list/nextAction.ts`, mirrored by `next_action` in `listing.rs`). It is read from the author's side, except in To review and for rows where I am a requested reviewer but not the author. The first matching rule wins; priorities are this table's order, top first, and drive **Needs attention**. `sla` is `review_sla_hours` and `review_sla_working_days` from Settings (default 48 hours, every day). `list_page` fills those from the store, so a client value cannot override them. The Waiting chip uses the same wait. The 24 h Slack follow-up (`NUDGE_HOURS`), used only when a Slack request was already posted, stays on the calendar clock.

| Action | Badge | Side | Rule | Click |
|---|---|---|---|---|
| conflicts | Resolve conflicts (rose) | author | merge conflicts | opens the PR |
| ci_failing | the failing check (rose); `Fix CI` until names are cached | author | checks `failure` or `error` | opens that check's log, or `/checks` |
| changes_requested | Address review (amber) | author | changes requested | opens the PR |
| ready_to_merge | Ready to merge (emerald) | author | approved, CI not pending | opens details |
| review_overdue | Review now (rose) | reviewer | waiting longer than `review_sla_hours` (cached review request, else Slack request, else created; weekday hours when `review_sla_working_days`) | opens `/files` |
| draft | Mark ready (slate) | author | draft | opens details |
| request_review | Request review (sky) | author | no reviewer requested and no Slack request | Slack request dialog |
| nudge | Follow up (amber, Slack mark) when a Slack request was posted; Request review (amber, Slack mark) when there is none | author | last Slack request or bump at least `NUDGE_HOURS` (24 h) old, or no Slack request and waiting longer than `review_sla_hours` | Slack bump dialog when a request was posted; Slack request dialog when none was |
| review | Review (violet) | reviewer | otherwise | opens `/files` |
| checks_running | Checks running (slate) | author | approved, CI pending | opens `/checks` |
| waiting_review | Waiting for review (slate) | author | otherwise | none |
| waiting_author | Waiting on author (slate) | reviewer | changes requested, conflicts or failing CI | none |
| reviewed | Approved (slate) | reviewer | approved | none |
| author_draft | Draft (slate) | reviewer | draft | none |
| done | Merged / Closed (slate) | both | not open (checked first) | none |

Author rules run in the order conflicts, CI, changes requested, draft, approved, request review, nudge, waiting; reviewer rules in the order draft, waiting on author, approved, overdue, review. A clickable badge is a button with a pointer cursor; the others are labelled images. Every badge has a tooltip giving the reason (`Checks are failing`, `Requested on Slack 2d ago`), also its accessible name `Label: reason`. Compact rows show the badge without its label. The Follow up badge is this 24 h cue when a Slack request was already posted, and opens the Slack bump dialog. When no Slack request has been posted and the wait is past `review_sla_hours`, the same rule shows Request review and opens the Slack request dialog. The Bumps due queue (§7.14) is separate: it lists bumps that are due under the 48 h rule, and it sends only from that queue.

**Review request age.** On a row where review is requested from you, or from a team you belong to, the time since that request sits next to the action chip: `45s`, `1m 20s`, `1h 30m`, `2d 4h`, `3w 2d`. Two units, and a zero remainder is dropped. It ticks every second under an hour and every minute after, on its own timer, so the rest of the row does not redraw. The colour is neutral while the wait is on time, amber when `review_request_warn_hours` or less remain, and red once the wait is past `review_sla_hours`. Late uses the same strict comparison as Review now, and weekday hours when that setting is on. The tooltip reads `Review requested 1h 30m ago (Mon 14:02) · due in 30m`, or `late by 2h`. The time is the latest GitHub `ReviewRequestedEvent` for you or one of your teams. A review you submitted, then a later request, uses that later request. Sync stores the timeline slice with the pull request (`pr_review_clock`), and the list paints from that cache. The status query reads the newest 40 review-request, ready, and review events. Sync also stores the teams you belong to (the first 100 teams in each of the first 100 orgs). Until that lookup succeeds, a pending team on a review-requested pull request is treated as yours. A failed lookup keeps the previous list. If the slice has no matching request, the age uses when the pull request was marked ready, or when it was opened, and the tooltip says the time is approximate. The age sits in its own slot beside the action chip, so it does not share the Slack time column. Review now uses that same cached time when it is present. The Waiting chip is left off when this age is shown: the colour and the tooltip already say whether the wait is on time, close, or late. A row that is not showing this age can still show Waiting. The Idle chip is unchanged: it still means no GitHub update and no Slack bump for 7 days.

**Failing-check chip.** When the rollup is `failure` or `error` and the status cache has the failing checks, one of them is named on the chip: `lint failed`, `lint timed out`, `lint cancelled`, or `lint needs action`. A name longer than 18 characters is cut with an ellipsis. Several read `N checks failed`. The tooltip lists each as `name · failure`, `name · timed out`, `name · cancelled`, or `name · action required`, then says what a click does. A click calls `open_external` with that check's details URL when the only failing check, or the first of several, has one, and the tooltip names that check. When that check has no details URL, the click opens `/checks` and the tooltip says so. A rollup that is failing before any name is cached keeps the label `Fix CI` and opens `/checks`. Failing checks still do not block a Slack request or a bump (§7.9).

**Slack request indicator** (from the newest active `review_requests` row):
- Slack icon plus the newest event and its age: `Requested · 2d ago`, or `Bumped · 5h ago` once `last_bumped_at` is set. Tooltip: `workspace · #channel`, the request age, and the bump count. With several active channels: `Requested 2d ago · 2 channels`, with a hover list.
- A small **link icon ↗** opens the **original request message/thread**. It tries the Slack app first with `slack://channel?team=<team_id>&id=<channel_id>&message=<root_ts>`, where `team_id` comes from the Slack account's `external_id`. If no handler is registered (`tauri-plugin-opener` errors), it opens the stored https `permalink` in the browser. Verify the deep-link format in M10; if Slack ignores `message`, use the permalink directly, since the desktop app intercepts Slack https links when installed.
- Rows without an active request show a greyed Slack icon and `Not requested` (as in the mockup), with no ↗. Show → "Not requested label" turns it off.

**Filter menu** (funnel button; opens a menu like Linear/Cursor, with submenus on hover/→):

```
 [⏷]
 ┌──────────────────────────────┐   ┌─────────────────┐
 │ Grouping          Project  › │──▶│ ✓ Project       │
 │ Sort       Needs attention › │   │   Repository    │
 │ Show                       › │   │   Org           │
 ├──────────────────────────────┤   │   Status        │
 │ Filters               Reset  │   │   Updated       │
 │ Org                        › │   └─────────────────┘
 │ Status / draft             › │
 │ Review decision            › │
 │ Reviewer team              › │
 │ Assignee                   › │
 │ CI                         › │
 │ Slack request              › │
 │ Archived                   ☐ │
 └──────────────────────────────┘
```

- **Grouping:** Project (default), Repository, Org, Status (readiness), Updated (Today / This week / Older), Stack (see **Stacks** below). Many-to-many PRs appear in each project group.
- **Sort** (the menu row formerly labelled Ordering): Needs attention (default for new installs, always desc: badge priority, then oldest first; a saved ordering is kept), Updated (desc), Created, Last Slack request, Readiness, Number; each with asc/desc. The toolbar has no separate Sort control. A `sort:` qualifier locks this row to **From query** and the list follows GitHub's order; removing `sort:` brings the saved ordering back. Other qualifiers leave this choice in charge of the returned rows.
- **Show:** toggles for the row parts listed above.
- **Filters:** multi-select submenus, each listing values with counts:
  - Org: tracked orgs only;
  - Status / draft: Ready, Unknown, Blocked, Draft;
  - Review decision: Approved, Changes requested, Review required, None;
  - Reviewer team: teams found on the loaded pull requests, `org/team-slug`, with the team name and a count. A team is its `org/team-slug`: two orgs that share a slug or a team name are two choices, and each row then reads `Team name org (n)` with the org muted. Several teams match a pull request that has any one of them as a pending requested reviewer. A saved filter or `team-review-requested:` value without an org (a bare slug or team name) matches that team in every org; choosing a team in the menu rewrites it to the matching `org/team-slug` values. **No team** keeps pull requests with no pending team reviewer. A long list has a find field.
  - Assignee: people assigned on the loaded pull requests. **Me** is first (the signed-in login, written as `assignee:@me`), then **Unassigned**, then the other logins. Several choices match a pull request assigned to any of them, or unassigned when that box is on. GitHub assignees are users.
  - CI: Passing, Failing, Pending, None;
  - Slack request: None, Requested, Bumped, Bump due (last request or bump older than `review.min_bump_interval_hours`);
  - Archived and closed: show PRs in archived projects and merged/closed PRs still within `sync.keep_closed_days`. The header counts them apart (`3 open PRs across 2 projects · 1 merged or closed`).
  - **Exclude my PRs**: shown only in To review and in custom views whose parent is To review. On by default, including for views saved before this filter existed (the saved value is then unset); checked state is saved per view. On, it hides pull requests the viewer opened (the author involvement bit, or an author login equal to the viewer's, case-insensitive), for example one where the viewer's team was asked to review. It applies to the list, its counts, the facet counts, the To review sidebar count and its sub-views' counts, and rows it hides while searching count as hidden by filters. My PRs, Bumps due, projects and other custom views ignore it.
  **Reset** clears filters only, not grouping, ordering, or Show.
  In To review, the filters with a GitHub qualifier also run on GitHub (§6, GitHub-side review filters).
- The funnel is an icon button, next to the search field. It shows a dot when any filter is active, including a GitHub qualifier, a quick filter or a repository choice. Free text in the search field does not light the dot. The menu closes on `Esc` and on a click outside it. The other persistent filter UI in the same toolbar row is the quick filter chips and the **Repository** picker.
- **Repository picker:** a compact control on the toolbar, left of the search field. It wraps with the rest of the toolbar when that row is too narrow to keep them side by side. None selected means every repository and the button reads Repository (Repos when the row is narrow). One selected shows `owner/name`. Several selected show the count ("2 repositories", or just the number when narrow). A clear control (`Clear repositories`) returns to every repository. The popover overlays the list and stays inside the list column: a find field, **All repositories** (checked when nothing is selected), and one checkbox per repository in the current view, `owner/name` plus a count, including a count of 0. Counts ignore the repository choice and follow the other menu filters, the search, and the quick filter, so two repositories with the same name stay distinct by owner. A selected repository that is no longer in the view stays in the list at 0 so it can be cleared. The choice is saved in the view's filters (`filters.repos`) and cleared by Reset. In To review it also narrows the GitHub review query (§6).
- **Quick filters:** compact labelled chips inline in the list toolbar, between the PR count and the search field (`QuickFilters.tsx`); the toolbar stays one row while every control fits. When the list column is too narrow for that, including at the window minimum of 960px with the detail panel open, the toolbar wraps onto another line so the controls do not overlap. The search field shrinks first, down to 8rem, and then moves with the filter button and More onto the next line. The repository picker wraps with them. Each chip is 28 px high with the toolbar's `rounded-md` corners and a hairline border, and shows a 12 px icon in its status hue, its text, a small count, a tooltip with the full name and definition, and a pointer cursor: **Draft**, **No review** (No review requested), **CI or conflicts** (CI errors or conflicts), **Changes requested** (Review declined), **Ready** (Ready to merge), **Starred**, **Unread** and **Snoozed**. A chip whose count is 0 is muted (60 % opacity) but stays in place and clickable, so the row does not jump as counts change. An active chip gets a subtle violet accent fill and border with a check mark in place of its icon. Only one quick filter is on at a time (Starred, Unread and Snoozed stack with it); clicking it again turns it off. Reset in the filter menu, and **Reset filters** in an empty list, clear everything, chips, Starred, Unread and Snoozed included; there is no separate chip Clear and no clear-filters button on the toolbar. The chip group measures the width it was given (ResizeObserver) and folds the chips that do not fit into **More (N)** at the end of the chips; active chips are placed first so they stay visible, and More takes the accent while it holds an active one. Definitions (`quick_matches` in `listing.rs`, mirrored in `model.ts`):
  - **Draft:** the PR is a draft.
  - **No review requested:** not a draft, no reviewer or team requested on GitHub, no active Slack request, and no approval or change request yet.
  - **CI errors or conflicts:** failing checks (`failure` or `error`) or merge conflicts (`mergeable = CONFLICTING` or merge state `DIRTY`).
  - **Review declined:** changes requested.
  - **Ready to merge:** not a draft, approved, checks green, and no conflicts.
  The filter runs in `list_page` after the menu filters and search, so paging, section counts, Select all, the section checkboxes and drag all use the filtered result. `list_page` also returns `quick` counts per filter over the menu-filtered, searched rows before the quick filter, so each badge shows what clicking it would leave. The choice is saved with the view's filters (`filters.quick`).
- **Persistence:** grouping, ordering, Show, and filters are saved **per view** in `view_state` (`mine`, `to_review`, `bumps_due`, `custom:<n>`, `project:<id>`) and restored on launch. The sidebar catalog (names and queries) is the `sidebar.views` setting, separate from `view_state`.

**Stacks.** A pull request is stacked on another when its base branch is the head branch of another open pull request in the same repository (`owner/name`). The forest is built in `pr-nexus-core` from the head and base refs already stored for the signed-in GitHub account (the same rows the list uses). There is no extra GitHub call and no stacking CLI.

- A stack is the open pull requests linked this way, including branches (one parent, several children). Members are listed bottom to top: a parent before its children, siblings by pull request number. That order is the merge order. Position `2/4` means second of four; the bottom is 1.
- A cycle drops the parent link of the lowest-numbered pull request in the cycle, so that one becomes the bottom and the walk stops.
- A merged pull request is not a parent. If a child's stored base still names that merged head, the base is treated as retargeted onto the merged pull request's base, and the walk repeats when that base is another merged head. A closed pull request is ignored. After the bottom of a stack merges and the next base is `main` (or any branch that is not an open head), that next pull request is the new bottom, or it stands alone.
- Two open pull requests with the same head: the lower number is the parent. The same branch names in another repository do not link. A pull request whose head equals its base (a fork's `main` into `main`) is never a parent: GitHub only allows that from a fork. The stored rows do not say which pull requests are cross-repository, so other fork heads still link by name. A pull request with no parent and no child is not in a stack.
- **List.** A stacked row shows a stack icon and `2/4`. The tooltip names the pull request to merge first. The count includes every open member in the repository, even ones the current filter hides.
- **Grouping → Stack** puts each stack in a section titled `Stack · #N` (N is the bottom pull request), members in merge order, then **Not stacked** for the rest. Section order follows the view's sort of the bottom pull request when it is visible.
- **Detail.** A **Stack** section lists the chain from bottom to top with CI, review decision, and mergeability. The bottom pull request is marked **Merge first** (the lowest unmerged member). Clicking a row opens it.
- **Merge.** When the parent is still open and the pull request's base is still that parent's head, the merge card adds one grey line: merging now lands on the parent branch. It does not add a blocker, disable Merge, or change auto-merge.

**Search field:** one box on the toolbar, between the repository picker and the funnel. It shrinks to share a narrow row and never gets narrower than 8rem; past that it wraps onto the next toolbar line with the funnel and More. The placeholder is `Search or filter, e.g. author:me is:draft`. `/` focuses it. `Esc` closes the suggestion list; `Esc` again, or `Esc` when that list is closed, clears the field. A clear button does the same. While the caret is in a qualifier, a short list offers known keys and a few values (`author:`, `is:draft`, `sort:updated-desc`, and the others named below). Any other `key:value` is still recognised. A leading `-` negates. Quotes keep spaces in one token. A value that starts with `//` stays free text, as does a word with no colon, including a bare `draft`. A GitHub pull request URL is not free text: see Pull request links.

The whole field is saved with the view in `filters.search`. Qualifier tokens only are saved in `filters.github`. No schema change. A view saved before the single field had the GitHub query in `filters.github` and, when it was stored, local words in `filters.query` or a separate `filters.search`; those are joined into the field on load. Each view keeps its own field. **Show in To review** copies the current field into that view.

The field is two searches ANDed. Free text never starts the GitHub issue search that replaces list membership. A qualifier does, the same way the old GitHub query field did, except the menu-owned qualifiers below, which stay in the field and filter the loaded rows.

A menu choice that GitHub can spell is written into the field, and editing that text updates the menu. `is:draft`, `review:approved`, `review:changes_requested`, `review:required`, `review:none`, `status:success`, `status:failure`, `status:pending`, `org:`, `team-review-requested:org/team`, `assignee:` (including `@me`) and `no:assignee` are those tokens. Repeated qualifiers of one kind match if any value matches, including `no:assignee` together with `assignee:` (the menu ORs them; GitHub would AND those two keys, so To review sends neither when both are on). New tokens are appended. Removing a choice deletes its token in place and leaves the rest of the field as it was. A token already in the view's own rule is not written again. Negated tokens (`-org:acme`) stay in the field and still go to GitHub. Slack request, Starred only, Archived and closed, readiness, CI None and No team stay in the menu only. While No team is on, To review sends no `team-review-requested:` either: GitHub would return only those teams' pull requests, and the menu ORs them with the ones that have no pending team. Reset clears the menu and the field. Menu-owned tokens are left out of `filters.github`, so they do not replace Mine or To review.

**Free text** is every token that is not a qualifier and not a pull request link. It searches the whole view as you type (200 ms debounce), case- and accent-insensitive, whitespace-separated terms ANDed. A term matches the PR title, description (`bodyText`), `owner/repo`, number (`#142` or `142`), author, branch, or the name of a project the PR is linked to. A term is a plain substring, so punctuation needs no escaping: `service-ssp`, `acme/service-ssp`, `ssp`, `fix(api):`, `v1.2` and `#123` match as typed, and `123` or `#123` also match `#1234`. Each PR stores its folded text in `pull_requests.search_text` (NFKD, marks stripped, dash variants such as U+2011 turned into `-`, lowercase; migration 0002, refolded by migration 0004), and `list_page` matches it with `instr` per term. That takes under 20 ms over 5,000 PRs, so there is no FTS5 index. Search stays inside the current view and its open/archived scope. When that leaves nothing, the empty state says where the words do match (`Matches elsewhere: 2 in To review, 1 merged, closed or archived.`) with a button per way out: **Show in To review (2)** switches view and keeps the field, **Include archived and closed (1)** turns that filter on, and **Reset filters (n)** counts the matches the filters hide. Those two counts take only rows the current view lists, including a custom view's rule and GitHub results and Bumps due. While a search is in flight the field shows `Searching…`; a response for an older query is dropped. Results use the same paging, counts, grouping and selection as the unfiltered list. It combines with the menu filters. In To review, free text still searches GitHub for review requests past the loaded window. Free text on its own does not count as an active filter.

**Pull request links.** A token that is a GitHub pull request URL, or `owner/repo#n`, is not free text and is not a GitHub qualifier. The URL is `github.com/<owner>/<repo>/pull/<n>`, with or without `http://` or `https://`, with an optional `www.`, and with an optional trailing path, query string, or `#fragment`. Owner and repository are matched without regard to case. The number is exact. When the field is only that link, the list ignores the current view's base rule and the open, archived, hidden, menu, and quick filters, shows the stored pull request, and opens its detail panel. Clearing the field restores the list and the panel that was open before. When that pull request is not stored, PR Nexus reads it with the same pull-request and overview calls the detail panel uses, shows it in the panel, and does not write it into the list. The list and the panel say it was opened from GitHub. If GitHub has no such pull request, or the token cannot see it, the list says so. A stored pull request is never read from GitHub for this, even when the current view hides it. A pull request read from GitHub for the panel is kept in memory for the session, per profile: pasting the same link again within 5 minutes shows that copy with no GitHub call, and after that, if GitHub fails (a rate limit, offline), the earlier copy is shown instead of "Couldn't open that pull request". A refresh of the detail panel that fails the same way keeps showing the stored overview when there is one. A link mixed with other tokens matches that repository and number inside the current view. The other tokens stay in the usual search. The mixed link does not open the panel and does not fetch from GitHub.

**Owner teams (CODEOWNERS):** after each sync, PR Nexus stores the CODEOWNERS teams of each open pull request's changed files in the ownership cache (keyed on head SHA and base ref), drafts included. At most 25 pull requests not yet cached are read per sync; later syncs continue. A list row shows those teams next to the requested reviewers: a code owner team that GitHub has not requested (a draft, for example, since GitHub does not request reviews on drafts) gets a dashed outline, and its tooltip says "code owner, not requested". The detail panel's Reviewers group shows the same teams as code-owner seats, even on drafts. The Reviewer team filter and a local " + chr(96) + "team-review-requested:org/team" + chr(96) + " view rule match pending team reviewers and these owner teams. " + chr(96) + "owner-team:org/team" + chr(96) + " is a PR Nexus qualifier with the same match, decided on this machine and never sent to GitHub, including in a view rule that also has GitHub qualifiers; it works in the search field and in view rules, and " + chr(96) + "-owner-team:org/team" + chr(96) + " excludes those pull requests. A bare slug matches that team in every org.

**GitHub qualifiers:** any `key:value` token, including `is:`, `state:`, `archived:`, `author:`, `review-requested:`, `team-review-requested:`, `assignee:`, `involves:`, `reviewed-by:`, `user:`, `repo:`, `org:`, `label:`, `draft:`, `created:` / `updated:` / `closed:` / `merged:` (relative dates such as `>@today-1w`), `head:`, `base:`, `status:`, `sort:`, `comments:`, `milestone:`, `no:`, `bump:`, negation, and quotes. `bump:due` is the one PR Nexus qualifier: a bump that is due (§7.14). It is decided on this machine and is never sent to GitHub. The suggestion list says so. Qualifier tokens other than the menu-owned ones above are the GitHub query (`filters.github`). Empty leaves Mine, To review, and project membership as they are. A query replaces that membership. PR Nexus runs it with GitHub's issue search (`GET /search/issues`) on every connected GitHub account, stores the pull requests, and lists those ids. Starred rows stay pinned. The rows then follow the Sort choice in the filter menu. A `sort:` qualifier is the exception: the list keeps GitHub's order, and **Sort** shows **From query** until that qualifier is removed. The count beside Select all is the rows that checkbox selects: `N open PRs` when every row is open, and `N PRs` when merged or closed rows are included, matching the header's split of open and finished. The first answer is 100 pull requests; **Load more matching pull requests** asks for 100 more, up to GitHub's 1000. Relative dates (`@today`, `@today-1d`, `-1w`, `-1m`, `-1y`, with `>`, `>=`, `<`, `<=`, and `..`) become calendar dates in the user's time zone before the call. `sort:` (`updated`, `created`, `comments`, `reactions`, `interactions`, and the reaction names, with `-asc` or `-desc`) is sent as the API `sort` and `order`. Updated, created, and comments also order a result that spans more than one account. `is:pr` is always sent, so issues never appear. `@me` is that account's login. Other `key:value` tokens pass through the same way. The repository picker is ANDed by adding `repo:` terms, which GitHub ORs with each other. If the query already names repositories, only the overlap is searched. The other menu filters, the quick filters, and the free text still narrow the rows on this machine. A query that asks only for open pull requests (`is:open` or `state:open`, without a closed or merged qualifier) keeps the open list: merged and closed rows stay hidden unless Archived is on, and merging or closing one here removes it at once. Any other query shows Merged and Closed and leaves them in place. An invalid query shows GitHub's explanation as a status line. Reset in the filter menu, and Reset filters in an empty list, clear the field and restore the usual list.

**Loading and paging.** The window opens on the local database: `bootstrap` reads only stored state (no `gh` call, no network), and `finish_onboarding` returns at once and starts the first sync in the background. The list never waits for a sync; the sidebar shows the sync stage and the list refetches as it writes (status polled every 500 ms while a sync or the review load runs).
- `list_page` returns one page of the flattened list: section headers and rows in display order, about 50 entries per page, with an opaque cursor. Collapsed sections send only their header.
- Every page also carries what the header and selection need for the **whole** result, loaded or not: each section's PR ids and count, `N open PRs`, `U unassigned`, and the org choices with counts. So counts, the section and global checkboxes, select-all, the bulk bar, **Add to project** and drag and drop act on every matching PR, not just the rows on screen. Dragging a selected row moves the whole selection; `link_prs` writes all links in one transaction. Rows the UI needs but has not loaded come from `rows_by_id`.
- More pages load as a sentinel row nears the viewport (`IntersectionObserver`, 600 px ahead, with a `Loading more…` row); `j`/`k` past the last loaded row loads the next page too.
- When a sync or a write changes the data, the list refetches from the top with the number of rows already loaded, so the scroll position stays put.
- There is no cap on the number of PRs listed, and none on the search for your own PRs; review requests load 100 at a time (§6). Sync stores each search page as it arrives; while it runs, the list header adds the stage ("Syncing my PRs… N", "Checking my PRs… d/t"), updated at most every 500 ms. To review shows its own line ("Checking reviews… d/t", then "100 of 412 loaded").
- **Views that search GitHub are cached.** The ids a GitHub search found are kept per view in memory (key: profile, GitHub login, view, query and repositories; at most 40 views, least recently used out first), with the page size they were asked for. Switching back to a view shows its last list at once, read again from the local store so row state is never stale, and asks GitHub again in the background unless the result is under 30 s old. A sync, a merge or close, a draft change and "Refresh" mark every cached result stale; disconnecting GitHub, reconnecting and changing orgs clear the cache. A search that fails keeps the last good list and shows the error. A view that was never searched shows three grey placeholder bars until the first answer; it never shows the empty state while a search runs. While a search runs, `Searching GitHub…` is a small animated pill over the top centre of the list (it does not move the rows; no animation with reduced motion). The cache is not saved across restarts.
- **Refresh this view.** A button at the right of the list header runs only this view's GitHub search again (the cached rows stay while it runs), with no sync. It is available when the view has a GitHub search of its own (a qualifier in the toolbar or the view rule) and in To review when a menu or quick filter is on GitHub. For other views it is disabled and says "Use Sync now in the sidebar to fetch everything".
- The list query reads no PR bodies and loads labels, reviewers, and assignees in one query each, not one per PR. An issue-search hit that does not carry reviewers or assignees keeps the stored lists. A non-empty list replaces them.

Keyboard: `j/k` move, `x` toggle select, `Shift+x` toggle the focused row's section, `Cmd/Ctrl+A` toggle the global checkbox, `r` open the Slack preview for the selection (or the focused row if nothing is selected), `s` open the focused row's Slack request, `o` open in browser, `f` open the filter menu, `p` open Add to project for the selection (or the focused row), `Cmd/Ctrl+Shift+C` copy the selection as a Markdown list, `Enter` open the focused row's details, `/` focus the search (`Esc` there clears it), `Esc` clear the selection (also from a focused row checkbox). Single-key shortcuts ignore Cmd, Ctrl and Alt, so Cmd+R and similar keep their system meaning, and do nothing while typing or while a modal is open. The focused row is marked `aria-current` and scrolled into view.

**PR detail** (a slide-over on the right, not a modal; `bun run screenshot -- --detail <file>` renders it with mock data):

```
┌ list (stays interactive) ──────────┬ [Open] acme/repo-a · main ← feat/retry  [S][GH][×] ┐
│ #412 Add retry budget    ◀ open    │ #412 Add retry budget                              │
│ #409 …                             │ ┌Checks─┐┌Comments┐┌Approvals┐┌Mergeable┐          │
│                                    │ │ 4/6 ▬ ││ 11     ││ 1/2 (KL)││ Clean   │          │
│                                    │ └1 fail─┘└4 · 7───┘└────────-┘└─────────┘          │
│                                    │ ✕ You can't merge: a reviewer requested changes.   │
│                                    │   [Enable auto-merge][Squash ▾]                    │
│                                    │ Reviewers (KL)✓ (SR)✕ (Web)…   Participants ●●●+2  │
│                                    │ Slack: #team-a-reviews · requested 3d · Open ↗     │
│                                    │   bob: looking tomorrow                            │
│                                    │ ▸ Files changed (37)            with code owners   │
│                                    │ ▸ Details                                          │
│                                    │ ▸ Slack threads and mentions                       │
└────────────────────────────────────┴────────────────────────────────────────────────────┘
```

- The panel takes 40% of the window by default; its left edge drags (or takes ←/→ when focused) between 28% and 70%, kept per device. Clicking another row switches it; `j`/`k` and ↑/↓ move between PRs while it is open; `Esc` or ✕ closes it.
- Header: number, title, `repo · base ← head`, an Open/Draft/Merged/Closed pill, and icon buttons with tooltips: star, Open on GitHub (`o`), Close details. On an open pull request, **More actions** (`…`) sits with them. Its item is **Close PR** (red). It is not on the merge card, so Mark ready and Merge stay the primary actions. It is disabled when `viewerCanClose` is false.
- Cards: **Checks** passed/total with a bar (click lists failing and running checks with log links), **Comments** (on the PR · in code), **Approvals** approved/required with approver avatars, **Mergeable**. The branch rule's approval count is only a minimum: when code owners are required, the total is at least the approvals given plus one per CODEOWNERS line still without one (rule 1, two approvals, one line open: `2/3`, "1 more needed"). The total is `a/?` when it is unknown: the requirement is unreadable (§7.2), or GitHub still says a review is required although the known count is met ("More required"). The comment counts leave bots out. Below them, a sentence saying whether the viewer can merge and why. "Can merge" is derived (permission, draft, conflicts, `mergeStateStatus`, review decision, required checks); GitHub has no exact flag for it.
- **Bot reviews.** When the overview window contains at least one bot comment or review, a **Bot reviews** section follows the cards: the count, how many of those review threads are still unresolved, and a link to each note. The newest snippet is shown under the header only when that note list is not shown. A bot is a GitHub Bot actor, a login `stats::is_bot_login` already matches (`[bot]`, `-bot`, `copilot`), or a login in `review.bot_logins`. Human commenters omit those authors. A bot who submitted a review stays in the Reviewers row, marked bot. The window is the latest 50 conversation comments, the first 3 comments of the first 100 review threads, and the latest 50 submitted reviews. Commenter avatars use that same window. Comments outside it stay in GitHub's totals, so they can remain in the human count. Review bodies are listed and are not subtracted from the in-code count. The cache keeps every bot note from the window plus the 40 newest other notes, and at most 80 notes; an extra login only reclassifies a note that was kept. The extra-login list is applied when the panel or the list row is drawn, and that copy is not written back.
- Auto-merge: enable with a method the repository allows (squash by default) or disable, through GraphQL `enablePullRequestAutoMerge` / `disablePullRequestAutoMerge`; the current state is shown, unavailable controls are disabled with a tooltip giving the reason, and the result is a toast. GitHub refuses auto-merge on a PR that is already mergeable (`CLEAN`); the panel says a direct merge is possible instead. When the base branch requires a merge queue, that direct merge is **Add to merge queue** instead (see Merge queue above).
- People: requested reviewers (users and teams) as avatars with a status ring; participants stacked, at most 6, then `+N` with the rest in a tooltip.
- Slack: "Slack: no request yet · Request" when there is none; otherwise the latest request's root message and its last two replies. The full §7.10 view stays available as a collapsed section.
- **Stack**, when this pull request is in a stack of two or more (see **Stacks** above): the chain from bottom to top, with CI, review, and mergeability. The bottom row is marked **Merge first**. Clicking a row opens that pull request. The merge card's grey line, when the parent is still open, says a merge would land on the parent branch and does not block Merge.
- Collapsed sections: **Files changed (n)** with their code-owner teams, and **Details**, the ownership and readiness reasons as plain sentences.
- Data: `pr_overview(id, refresh)` returns the cached copy (`pr_overview_cache`) first, then GitHub's; the panel refetches after each sync. A skeleton shows until the first copy arrives. A write GitHub accepted (mark ready or draft, auto-merge, merge, add to or remove from the merge queue, update branch) is never reported as failed because the read after it failed: the panel keeps the cached copy with that change applied, and after a branch update the Branch card shows Checking… and polls until GitHub's read catches up. Only with no cached copy does the read's error show.

**Slack preview modal** (approved design, centered; see `docs/ui/slack-preview.jpg`):

```
┌ Preview Slack messages (2 channels, 3 PRs) ───────────────────────────────────────┐
│ Review the messages below before sending to Slack.                                │
│ ┌───────────────────────────────────────────────────────────────────────────────┐ │
│ │ acme · #team-a-reviews                  REQUEST  [click the channel to change]│ │
│ │                                                  ☑ Save channel for @acme/team-a │ │
│ │  (you)  10:42                                                                 │ │
│ │  Hello team                                                                   │ │
│ │  Could someone please review these pull requests?                             │ │
│ │  - Migrate login to new auth flow                                             │ │
│ │  https://github.com/acme/webapp/pull/142                                      │ │
│ │  - Add passkeys support                                                       │ │
│ │  https://github.com/acme/auth-service/pull/138                                │ │
│ │  Thanks!                                                                      │ │
│ │  Extra text: [                                    ]                           │ │
│ ├───────────────────────────────────────────────────────────────────────────────┤ │
│ │ acme · #team-b-reviews                  BUMP     [click the channel to change]│ │
│ │                                                  ☑ Save channel for @acme/team-b │ │
│ │  ┊ (you) 3d ago: Hello team … /pull/23                     Open thread ↗      │ │
│ │  └─ (you) 10:42 · reply, also sent to channel                                 │ │
│ │     Hello, I'm still looking for a review on Fix tax calculation edge case    │ │
│ │     when you have a moment :pray:                                             │ │
│ │     https://github.com/acme/billing/pull/23                                   │ │
│ │     Thanks!                                                                   │ │
│ │  ⚠ acme/web#91 skipped: CI failing                                            │ │
│ └───────────────────────────────────────────────────────────────────────────────┘ │
│ ☐ I confirm only reviews are missing for #77 (GitHub mergeability is unknown)     │
│ ☐ Also request teams as reviewers on GitHub                                       │
│                                               [Cancel]  [Send 2 messages ➤]       │
└───────────────────────────────────────────────────────────────────────────────────┘
```

- The title counts channels and distinct PRs. "Send N messages" counts Slack posts: a channel with both requests and bumps counts 2, and a bump split over several threads counts one per thread.
- A card that holds both kinds shows a **Request** section, then a **Bump** section.
- Skipped PRs show as inline yellow warnings in the card of the channel they would have gone to, or in a "Not sent" card if no channel was resolved.

**Projects**: list on the left; on the right, name/color, rules editor (kind, pattern, priority, and a live "matches N open PRs" preview), and linked PRs with their source badges (manual/rule/excluded).

**Settings** is a left rail of about 180px, one page at a time, not a row of tabs. Two groups have a heading: Connections (GitHub, Slack, Profiles) and AI agents (MCP server, Agent activity). Review, Sync and About are pages on their own. A heading is smaller, letter-spaced and dimmer than a page, and it is not a button, a link or a tab. Pages in a group sit indented under the heading, with a left guide line. Each group is a vertical tablist labelled by its heading; a page on its own is a tablist labelled with its name. Up and down, Home and End move between pages. The active page uses the violet accent and a visible focus ring. The last target is remembered on this machine (`localStorage` key `pr-nexus.settings-section`). An older section id still opens the merged page and scrolls to that subsection (`requests` opens Review at Requests & bumps, `client` opens MCP server at Add to your agent, `changelog` opens About with the changelog expanded). Below the 960px window minimum, or when the settings pane is narrower than 760px, the rail becomes a section menu above the content. The page scrolls on its own; the rail stays put. There is no settings search.

Requests, rules, schedule and notifications share one draft and one save bar, so an edit on Review is still there on Sync (the bar shows while that draft is on screen). GitHub and Slack share the accounts draft and save bar the same way. Message templates stay on Slack, under the connected workspaces: each template is a Slack message and saves on its own. Mappings save on their own.

- **Connections.** GitHub: a **Providers** row (GitHub and Slack only, so there is nothing to switch to in v1; no other provider is mentioned), **Reconnect GitHub** (reruns setup) and, while an account is connected, **Disconnect GitHub**, then the **tracked orgs picker** (checkboxes from `viewer.organizations` and orgs seen in search, and a "personal repos" toggle). Disconnect asks first, inline. It deletes every GitHub account row of the active profile, their keychain tokens, and by cascade their cached pull requests with notes and Slack request history; it clears the SSO orgs and reopens setup. It never touches `gh` or `PR_NEXUS_GITHUB_TOKEN`. A profile has one GitHub account, so switching accounts stays inside the profile: reconnect and pick another account (another `gh` account, a PAT or the device flow). The new account replaces the old one with the same deletions, said in a hint under the buttons before the user reconnects. Reconnecting the same account keeps its row and data. Slack: the MCP client settings (the **Create your Slack app** link and its help text, client ID, client secret stored in the keychain, redirect URI; §7.11), one row per connected workspace, each with its own status, re-auth, remove, and an optional client override, an "Add workspace" button, mentions, and message templates. Profiles.
- **Review.** One page. Requests & bumps (requester, hours before a bump, skip weekends, review-now after, weekdays, open PR limit, minimum hours between bumps, threads per bulk bump, post bumps to the channel, count a blocked PR that only needs a review as ready). Rules (ticket key pattern, extra bot logins, JIRA base URL). Mappings (table, import/export, dry-run diff; this is where a mapping skipped in the wizard is done later). Each block has its own heading.
- **Sync.** One page. Schedule (live updates, intervals, how long closed pull requests stay). Notifications (desktop notifications and one switch per event, §8.5).
- **AI agents.** MCP server: what the server is and that it listens on 127.0.0.1 only, the on/off switch and status, then **Add to your agent**, then **Permissions**. Agent activity: Proposals and Activity.
- **About.** One page. App & updates (version, log folder, DB path, update check). Keychain. Setup (**Re-run setup**, which reopens the wizard at step 1 with current values pre-filled). Changelog (see **Release notes** below) is a disclosure at the bottom, opened when a changelog link lands here.

An outdated AI agent config, and a Slack workspace that is turned on but has no grant, each produce one notice. The notice uses the keychain banner's place in the main window: while that banner is showing, the setup notice waits, so the two never stack. A warning dot stays on the Settings entry either way. An outdated config also dots the MCP server page. The banner can be dismissed until that problem is fixed; the dot stays until it is fixed. PR Nexus checks at launch, when the window focuses, and after the MCP server settings change. **Update** opens MCP server on that agent's tab. **Reconnect** opens Slack. GitHub token expiry stays on the sync banner. A Slack workspace that needs sign-in stays on its own banner. One notice per problem.

**Add to your agent** keeps a pending state per AI agent. The tab you started reads **Adding…** and stays disabled until that add finishes. The other tabs keep their own status (*Added*, *Added, but outdated*, and the rest) and stay usable. Two different agents can be added at the same time. The same agent cannot be started twice while its add is still running. That tab's status is read again when its own add finishes.

**Release notes** (in-app changelog). The frontend embeds Changie's files at build time (`.changes/vX.Y.Z.md` and `.changes/unreleased/*.yaml`, read with Vite `import.meta.glob`), so the notes always match the installed build and work offline. Each version file is parsed into version, date and sections (`### Kind`, ordered as in `.changie.yaml`) with their entries.
- **Settings → Changelog** lists the 10 newest releases, newest first, with date and entries grouped by kind. The newest and the installed one (badge **Installed**, version from `app_info`) are expanded; older ones fold into a disclosure with their change count. Unreleased fragments, present in dev and PR builds only, show first under **Unreleased · Not in a release yet**. A link opens `https://github.com/OWNER/REPO/releases` in the browser.
- **What's new** dialog. The last version seen is per-machine UI state in `localStorage` (`pr-nexus.last-seen-version`, like the dismissed banners). After the list opens: nothing stored (fresh install, or the first version with this feature) records the running version silently; the same version (every dev rebuild) does nothing; a newer version shows every embedded release in (last seen, running], newest first, or records silently when there are none; a downgrade records the running version. **Got it**, ✕, `Esc` and a click outside dismiss and record the running version; **See full changelog** dismisses and opens Settings → Changelog. The dialog traps `Tab`, focuses **Got it**, and restores focus on close.

### 8.3 Setup wizard (first run)

Onboarding is a **wizard of separate screens, shown one step at a time**, not a single settings page. It opens on first launch, and on every launch until it is finished.

**Steps** (v1, from `ProviderRegistry::setup_steps(GitHub, Slack)`, §5.1):

| # | Step | Content | Next is enabled when |
|---|---|---|---|
| 1 | Choose git provider | A single **GitHub** card, preselected. No other provider is shown. | a provider is selected (GitHub preselected) |
| 2 | Choose communication provider | A single **Slack** card, preselected. No other provider is shown. | a provider is selected (Slack preselected) |
| 3 | Connect GitHub | The three auth modes of §9 in order: `gh` CLI token (preselected when `gh auth status` succeeds), PAT, device flow. Validates with `viewer` and shows the login and scope check; SSO errors show the authorization link. | the account is verified |
| 4 | Choose orgs to track | Checkboxes for every org the user belongs to (§5 `list_organizations`: GraphQL, REST `/user/orgs`, orgs seen in search; SSO-blocked orgs carry a hint), a filter box, and the **Include my personal repos** toggle. Writes `github.tracked_orgs` and `github.include_personal_repos`. | at least one org is checked or personal repos is on |
| 5 | Connect Slack workspace(s) | The **Create your Slack app** link with its help text (§7.11), then the Slack MCP client fields: client ID (required once, empty by default: no client ID ships), client secret (optional, saved to the keychain; needed for apps created from the link; shows "saved in the keychain" once stored), and redirect URI (pre-filled with the default that the manifest registers, editable: it must match a redirect URL on the app). Below them come the list of connected workspaces (team name, `domain.slack.com`, `@user`, "signed out" when the tokens are gone, Remove), then **Sign in with Slack** for **one workspace at a time**. Sign-in saves the fields first, then opens the system browser; while waiting the button reads "Waiting for Slack…" with **Cancel**, with a countdown ("m:ss left", then "Still waiting for Slack."); the 10-minute timeout shows "Sign-in timed out, click to retry.", and denial and port-in-use errors are shown inline. Once one workspace is connected, the button becomes **Add another workspace**. | at least one workspace is signed in; otherwise Skip |
| 6 | Team → channel mapping | CSV import (pasted, or **Choose file…** in the native file dialog) with the default-workspace field and dry-run preview (§7.5), or **Skip**. The screen explains each column and shows an example with made-up data (`github_org,github_team_slug,github_team_name,slack_channel_name,slack_channel_id`, optional `slack_workspace`). A note says it can be done later in Settings → Mappings or from the preview's "Change channel". | always: the primary button reads **Import & next** when CSV is pasted, otherwise **Next** (continues without a mapping), or Skip |
| 7 | Done | Summary (account, orgs, workspaces, mapping rows or "skipped") and the **first sync** starting, with live progress. If the first sync fails, the status line shows `Sync failed · <reason>` with a **Retry sync** button that runs it again; Open PR Nexus still works, and the sidebar refresh button (§8.2) can retry later. "Open PR Nexus" goes to My PRs. | — |

**Navigation and rules.**
- A progress indicator at the top (one dot per step, `Step k of N` and the step name). `N` comes from the registry, so it changes if other providers add steps.
- **Back** and **Next** in the footer. Back is disabled on step 1. Back never undoes work already saved (a connected account stays connected); it only moves the screen. Going back to step 1 or 2 and changing the provider would drop later steps, but in v1 there is only one available provider per kind.
- **Steps 5 (Connect Slack) and 6 (mapping) are skippable.** Step 5 stays skippable after Slack sign-in shipped (M10), so the app is usable while a workspace admin has not approved the Slack app yet (§7.13 R7). Skip on that step records `slack_skipped` and does not pretend a workspace is connected; the same sign-in is in Settings → Slack. Steps 1–4 never show a Skip button.
- A disabled Next always shows a one-line reason above the footer (e.g. “Connect GitHub above to continue.”).
- Skip or Next on step 6 always lands on step 7 (Done); “Open PR Nexus” enables once the first sync settles and the summary has been visible briefly, so a double click on step 6 cannot skip the summary.
- Next writes the step's result immediately (settings, accounts, keychain), so each step is durable on its own.
- **Resumable:** `onboarding.state` (§7.12) stores the current step, completed steps, and `mapping_skipped`. It is updated on every Next/Back. If the app is closed mid-wizard, the next launch reopens the wizard at that step with saved values pre-filled. On launch, completed steps are re-validated cheaply (account still verifiable, keychain entry present); if one fails, the wizard resumes at the first invalid step.
- Step 7 sets `finished_at` and starts the first sync. After that, the app opens on the list, and the wizard is only reachable through Settings → Setup.
- The wizard is a full window without the sidebar. It uses the same dark style as the list (§8.2).
- If mapping was skipped, the list shows a one-line dismissible hint ("No team → channel mapping yet · Import CSV") and the Slack preview resolves channels with the picker.

**Wireframes.** Step 1 (the shell is the same for every step):

```
┌ PR Nexus setup ────────────────────────────────────────────────────────────┐
│ ● ○ ○ ○ ○ ○ ○   Step 1 of 7 · Git provider                                 │
│                                                                            │
│ Where do your pull requests live?                                          │
│                                                                            │
│ ┌──────────────────┐                                                       │
│ │ ◉ GitHub         │                                                       │
│ │   github.com     │                                                       │
│ └──────────────────┘                                                       │
│   selected                                                                 │
├────────────────────────────────────────────────────────────────────────────┤
│                                                        [Back]  [Next →]    │
└────────────────────────────────────────────────────────────────────────────┘
```

Step 2:

```
┌ PR Nexus setup ────────────────────────────────────────────────────────────┐
│ ● ● ○ ○ ○ ○ ○   Step 2 of 7 · Communication provider                       │
│                                                                            │
│ Where do you ask for reviews?                                              │
│                                                                            │
│ ┌──────────────────┐                                                       │
│ │ ◉ Slack          │                                                       │
│ │ 1+ workspaces    │                                                       │
│ └──────────────────┘                                                       │
├────────────────────────────────────────────────────────────────────────────┤
│                                                      [← Back]  [Next →]    │
└────────────────────────────────────────────────────────────────────────────┘
```

Step 3:

```
┌ PR Nexus setup ────────────────────────────────────────────────────────────┐
│ ● ● ● ○ ○ ○ ○   Step 3 of 7 · Connect GitHub                               │
│                                                                            │
│ ◉ Use the gh CLI token   ✓ gh found · logged in as @you (recommended)      │
│ ○ Paste a personal access token   [ ghp_… / github_pat_…        ]          │
│ ○ Sign in with GitHub (device flow)   code: ABCD-1234  [Copy & open]       │
│                                                                            │
│ ✓ Connected as @you · scopes ok          (SSO link shown on 403-SSO)       │
├────────────────────────────────────────────────────────────────────────────┤
│                                                      [← Back]  [Next →]    │
└────────────────────────────────────────────────────────────────────────────┘
```

Step 4:

```
┌ PR Nexus setup ────────────────────────────────────────────────────────────┐
│ ● ● ● ● ○ ○ ○   Step 4 of 7 · Orgs to track                                │
│                                                                            │
│ Pick the GitHub orgs whose PRs PR Nexus should show.                       │
│ [Filter orgs…    ]                                                         │
│ ☑ acme          (member)                                                   │
│ ☑ acme-labs     (member)                                                   │
│ ☐ other-org     (seen in search)                                           │
│ ☐ Include my personal repos (@you/*)                                       │
├────────────────────────────────────────────────────────────────────────────┤
│ At least one org or personal repos required    [← Back]  [Next →]          │
└────────────────────────────────────────────────────────────────────────────┘
```

Step 5:

```
┌ PR Nexus setup ────────────────────────────────────────────────────────────┐
│ ● ● ● ● ● ○ ○   Step 5 of 7 · Connect Slack                                │
│                                                                            │
│ Your Slack app (no app ships with PR Nexus):                               │
│   [Create your Slack app ↗]  prefilled: name, scopes, redirect, MCP on     │
│   Then check Agents → Slack MCP Server is On, install the app (an          │
│   admin may need to approve it), and copy the credentials from Basic       │
│   Information. Or paste the ID of an MCP app your org already approved.    │
│   Client ID      [ ________________________ ]                              │
│   Client secret  [ ________________________ ]  optional · keychain         │
│   Redirect URI   [ http://127.0.0.1:47821/mcp/oauth/callback ]             │
│                                                                            │
│ Connected workspaces:                                                      │
│   ✓ acme · @you                                         [Remove]           │
│                                                                            │
│ Add a workspace (one at a time):                                           │
│   [Sign in with Slack]  opens the browser; pick one workspace there.       │
│   Waiting for the browser…  [Cancel]                                       │
│ [+ Add another workspace]                                                  │
├────────────────────────────────────────────────────────────────────────────┤
│ At least one workspace required                [← Back]  [Next →]          │
└────────────────────────────────────────────────────────────────────────────┘
```

Step 6 (the only one with Skip):

```
┌ PR Nexus setup ────────────────────────────────────────────────────────────┐
│ ● ● ● ● ● ● ○   Step 6 of 7 · Team → channel mapping (optional)            │
│                                                                            │
│ Tell PR Nexus which Slack channel each GitHub team reviews in.             │
│ [Choose file…]  Target workspace for rows without one: [acme ▾]            │
│                                                                            │
│ Preview: 42 rows · 40 new · 2 invalid (shown below)                        │
│ You can also map channels later in Settings → Mappings, or from            │
│ the Slack preview's 'Change channel'.                                      │
├────────────────────────────────────────────────────────────────────────────┤
│                                        [← Back]  [Skip]  [Import & next →] │
└────────────────────────────────────────────────────────────────────────────┘
```

Step 7:

```
┌ PR Nexus setup ────────────────────────────────────────────────────────────┐
│ ● ● ● ● ● ● ●   Step 7 of 7 · Done                                         │
│                                                                            │
│ GitHub: @you · 2 orgs · personal repos off                                 │
│ Slack: 1 workspace (acme) · mapping: 40 rows (or 'skipped')                │
│                                                                            │
│ ◌ First sync… 14 PRs found                                                 │
├────────────────────────────────────────────────────────────────────────────┤
│                                               [← Back]  [Open PR Nexus →]  │
└────────────────────────────────────────────────────────────────────────────┘
```

### 8.4 Profiles

A profile is a separate set of accounts and work: one GitHub account,
its Slack workspaces and channel mappings, projects, message templates,
the MCP send policy, the Activity log and review/bump tracking. One
profile is active at a time; switching cancels the running sync, swaps
the store and reloads every view.

- **Storage.** `profiles.json` next to the database lists the profiles
  and the active id. The `default` profile keeps `pr-nexus.db`; another
  profile `<id>` gets `profiles/<id>/pr-nexus.db`. Theme, UI preferences,
  the update channel and the MCP server switch, port and capabilities
  stay in the default database and are shared.
- **Migration.** On first start the existing database becomes the
  `default` profile. It is copied first to `pr-nexus.pre-profiles.db`
  (`VACUUM INTO`); the step is idempotent and a fresh install writes no
  backup.
- **Secrets.** All secrets stay in the single keychain item (service
  `dev.pr-nexus`). The default profile uses the existing keys; another
  profile prefixes them with `profile/<id>/`. Deleting a profile removes
  its keys.
- **GitHub.** The default profile keeps following `gh`'s active account.
  Another profile stores its own token, pasted or read with
  `gh auth token --user <login>` for an account listed by
  `gh auth status`. Copying the default profile's GitHub account into a
  new profile stores a fixed token too: the one
  `gh auth token --user <login>` returns for that login when the profile
  is created, under the new profile's `profile/<id>/` keys. The new
  profile never follows a later change of gh's active account; if gh
  can't give that token, no profile is created. The app never runs
  `gh auth switch`.
- **Adding a profile** reuses the setup wizard. Its first step offers the
  GitHub account, Slack workspaces, templates, send policy and projects
  of any existing profiles. Picked items are copied, not linked: later
  edits in one profile never change another.
- **Settings** rename and delete profiles. Delete asks first; the default
  profile, the active one and the last one can't be deleted.
- **MCP.** Tools act on the active profile. Every tool takes an optional
  `profile` (name or id), and `list_profiles` lists them. Slack sends go
  through the active profile only, since their approval shows in its
  window. With two or more profiles, confirmations name the profile next
  to the workspace, and the audit records which profile a call used.

### 8.5 Tray and notifications

Closing the window hides it. The same process stays in the menu bar and keeps syncing on the unfocused interval (§6). Quit, in the menu, exits the process. There is no separate daemon, and nothing runs after Quit. A click on the icon's **Open PR Nexus**, a double-click, or reopening the app from the dock shows the window again.

The menu is **Open PR Nexus**, **To review: N**, **Mine: N**, **Refresh**, **Quit**. The two counts are open pull requests on the GitHub account the list reads. Hidden, snoozed, and muted rows are left out. They use the same next action as the list, including `review_sla_hours` and `review_sla_working_days`:

- **To review** counts rows whose next action (§8.2), read as a reviewer, is Review or Review overdue.
- **Mine** counts rows the user authored whose next action, read as the author, is Resolve conflicts, the failing-check chip, Changes requested, Ready to merge, Request review, or Nudge.
- Drafts, checks still running, waiting on review, waiting on the author, already reviewed, and closed rows count in neither.
- A pull request that is both authored and assigned to the user counts once. The menu bar title is that number (empty at zero). On macOS and Linux the title sits beside the icon; Windows shows the same number in the tooltip, and the menu counts on every platform. On macOS the same number is the dock badge (`set_badge_count`); Windows does not show a dock badge.

Refresh runs one manual sync. It does not block the menu.

**Notifications** compare successive sync snapshots in `pr-nexus-core` (`notify`). The first successful sync after launch, and the first snapshot of a session that includes review requests, produce none: pull requests already stored are not news. Pull requests an on-demand review pass stores (Load more, the To review search, a GitHub filter, the MCP `list_prs` review options) join the snapshot without a notification; only their later changes notify. A paused or failed sync does not move that baseline. Switching profile starts it over. Live updates notify only after a baseline exists.

| Event | When | Default |
|---|---|---|
| Review requested | The review search returned the pull request and GitHub lists the user, or any team, as a pending reviewer. It fires when that turns on, or a pull request appears with it on, after review requests have been synced once this session. A review drops the user from the pending reviewers while the stored review-requested flag stays set, so a re-request after a review fires again. The user's teams are not known, so any pending team request counts | on |
| CI failed | Checks on a pull request the user authored go from not-failing to `failure` or `error` | on |
| Approved | That pull request's review decision becomes approved | on |
| Changes requested | That decision becomes changes requested | on |
| New comment | `total_threads` increases on an open pull request the user authored or was asked to review. Issue comments are not in the sync row, so a comment outside a review thread is not detected | off |

Events of one kind in one snapshot become one notification. One pull request names the repo, number and title, and a click opens that pull request. Several name the first three and "and N more", and a click opens To review for a review request (or a comment on a pull request the user does not author) and Mine otherwise. The same event on the same pull request stays quiet for two minutes. Turning a kind off does not replay it later.

On macOS the packaged app posts through Apple's notification center (`UNUserNotificationCenter`), and a click reaches the app through the center's delegate. Nothing waits on a posted notification, so a notification left in Notification Center costs no CPU or thread. The notification shows even while PR Nexus is the active app. Clicks go to the same targets as on the other platforms, and the targets of the last 40 or so notifications are kept; a profile switch drops them. A process outside an `.app` bundle (`tauri dev`) cannot use that center: it posts through the notification plugin without tracking the click, so a click there does not open the pull request. Linux and Windows use the plugin and its click listener.

Settings → Notifications has **Desktop notifications** and one switch per event. The per-event switches stay as set, and are disabled, while the master switch is off. The desktop notification plugin reports permission as granted and does not ask. The packaged macOS app asks for alert, sound and badge permission at launch while the user has not decided; macOS shows that prompt once and does not block the app. When the plugin does report denied, Settings shows a grey line, "Notifications are off for PR Nexus in system settings." That line is not an error. A failure to post is logged and not shown as a toast.

## 9. Auth, secrets & security

**GitHub auth**, in the order offered:
1. **`gh` CLI token** (default if `gh auth status` succeeds). Run `gh auth token --hostname github.com` on demand, with a 5 s timeout, and keep the result in memory only. It is **never stored**. It inherits the user's SSO authorizations, which is usually the least friction in SAML orgs.
2. **Fine-grained or classic PAT**, pasted by the user and stored in the keychain.
   - Classic: `repo`, `read:org`.
   - Fine-grained: per org, read access to Pull requests, Contents (for CODEOWNERS), Metadata, Checks/Commit statuses; Members (org) read for team membership; Pull requests write only for the M10 option.
   - An org may block classic or fine-grained PATs. That is why the `gh` token is the default (D1).
3. **OAuth device flow.** The client id is not committed (same rule as the Slack client id). It is read from `github.oauth_client_id` or `PR_NEXUS_GITHUB_OAUTH_CLIENT_ID`. When both are empty the wizard still shows the mode and explains that a client id is required; `gh` and a PAT stay usable. A token obtained this way is stored in the keychain. An org may need to approve the app.

Detect `X-GitHub-SSO: required; url=…` and show the authorization link.

**Slack auth:** OAuth 2.1 authorization code + PKCE against the Slack MCP server, with a user-configured client ID, an optional client secret (keychain), and a loopback redirect URI (§7.11).
- The authorize URL is opened from Rust, not from the webview.
- The callback listener binds `127.0.0.1` on the configured port only while a sign-in is running. It accepts one callback with a matching `state`.
- The PKCE verifier and the code never leave memory.

**Secrets**:
- Use `keyring` 4.2 with service `dev.pr-nexus` and **one single entry**, `vault`. It holds a JSON map `{ "<kind>:<external_id>": <secret> }`, e.g. `github:<node id>` → token, one `slack:<team_id>:<user_id>` per workspace → `{access_token, refresh_token?, expires_at?}`, and one `slack-client:<client_id>` per configured Slack app → `{client_secret}`, entered before the first sign-in and shared by the workspaces that use that client. The app reads that one entry and keeps the map in memory for the life of the process. A wake from sleep does not read it again. A write or delete updates the map, and once the keychain is ready the whole entry is written back.
- **Why one entry:** builds are unsigned (see the caveat below). After each update, macOS asks once per keychain item whether to allow access. With 1 GitHub account and N Slack workspaces, separate items would mean 1+N prompts per update; one entry means one. Startup reads that single item. Splitting the map into more items would add prompts, so it stays one.
- Never write secrets to SQLite, logs, or the frontend. Commands return only `has_token: bool`.
- **Keychain access never blocks, and at most one prompt is pending.** Every keychain call runs on one dedicated background thread. Concurrent callers share the call already in flight, so a burst of sync, Slack, MCP, and profile reads is one keychain call. Startup returns at once. The window shows "Waiting for keychain access…" while the first read is pending. Code that needs a token waits for that read for up to **5 minutes**; display paths never wait. The UI reads `keyring_status` (`ready`, `waiting`, `timed_out`, `denied`, `no_backend`, `error`, `disabled`). It polls only while the state can still change on its own (`waiting`, `timed_out`). After a refusal or a lock it does not poll; focusing the window refreshes that status once.
  - **Background work never shows a prompt.** On macOS those calls turn `SecKeychainSetUserInteractionAllowed` off for the call, so a locked keychain returns `errSecInteractionNotAllowed` (-25308) or `errSecNoAccessForItem` (-25243) instead of a dialog. The banner says "Keychain access needed…", tokens stay in memory, and nothing calls the keychain again until a user action. **Retry**, or opening the window when the user has not just refused a prompt, may ask once.
  - **Timed out** (no answer after 5 minutes): tokens stay in memory, and the read keeps going. When the keychain answers later, its entries are loaded and anything entered in the meantime is merged in and saved. **Retry** asks again.
  - **Denied** (Deny or Cancel, `errSecUserCanceled` -128, `errSecAuthFailed` -25293, or a dismissed secret-service prompt): "Keychain access was denied…", tokens in memory for this session. The vault makes no further keychain call until **Retry**. Opening the window does not ask again after a refusal. **Retry** may show one prompt. Clicks and queued work while that prompt is up share it, so dialogs do not stack. Tokens saved meanwhile are written once access is granted.
  - **No keychain** (no secret service, e.g. Linux CI) or **error**: the reason, tokens in memory, **Retry**.
  - **Disabled** (`PR_NEXUS_DISABLE_KEYRING=1`): tokens in memory, no Retry.
  Nothing is written to the keychain before it has been read once, so a failed or pending read can never overwrite the stored entry. A failed write keeps the tokens in memory until **Retry**. When the state turns `ready` the window reloads its bootstrap data. The process never crashes over the keychain. `PR_NEXUS_GITHUB_TOKEN`, when set, is the GitHub token for that process: it is preferred over `gh` and the keychain, and it is never written to the vault or to SQLite. `PR_NEXUS_DB_PATH` points the store at a chosen file (a temp database in development).

**Webview hardening**:
- Tauri v2 capabilities give the main window only `core:default`, `opener:allow-open-url` limited to `https://github.com/*`, `https://*.slack.com/*`, and `slack://*` (request deep links, §8.2), `dialog:allow-open` (the mapping CSV picker, §7.5; Rust reads the picked file), and the app's own commands.
- No shell or fs plugins in the webview.
- CSP: `default-src 'self'; img-src 'self' https://avatars.githubusercontent.com data:; connect-src ipc: http://ipc.localhost`. All network access happens in Rust.
- Message text, titles, and Slack replies render as text, never as HTML.

**Logs**:
- Use `tracing` with daily rotating files in the app log dir, kept for 7 days.
- A redaction layer masks `gh[pousr]_…`, `github_pat_…`, `xox[abeposr]-…` (including `xoxe-` refresh tokens), OAuth `code`, `code_verifier`, and `client_secret` parameters, and `Authorization` headers.
- Message bodies log at debug level only.

**macOS distribution without an Apple Developer ID (owner decision: v1 is unsigned/ad-hoc).**
- *Gatekeeper.* The DMG is ad-hoc sealed (`codesign --force --deep --sign -`), not notarized. A browser download gets the quarantine flag, and macOS refuses the first launch ("cannot verify the developer" or "damaged"). Workarounds, documented in README and CONTRIBUTING:
  1. **Preferred:** `gh release download vX.Y.Z -R harnesstap/pr-nexus -p '*.dmg'`. The repo is private, so `gh` is the natural path anyway, and files fetched by `gh`/`curl` carry no quarantine flag.
  2. Browser download: try to open the app once, then System Settings → Privacy & Security → **Open Anyway**. Control-click → Open no longer bypasses this on macOS 15+.
  3. Or `xattr -dr com.apple.quarantine /Applications/PR Nexus.app`.
- *Keychain re-prompt after every update.* An ad-hoc signature has no stable team identity, so the keychain's "Always Allow" rule is tied to the exact binary hash. Each new version triggers a "PR Nexus wants to use your confidential information stored in 'dev.pr-nexus'" prompt, which needs the login password and then **Always Allow**. The single `vault` entry above keeps this to **one prompt per update**. The About tab and release notes explain it. Denying the prompt is handled: accounts show "token unavailable — unlock", with a retry button. Nothing is wiped.
- *Future, optional:* Developer ID signing + notarization (Tauri reads `APPLE_*` secrets) would remove both issues. Nothing in v1 depends on it.

**Local MCP server for agents (Settings → MCP server).**
- *Off by default.* When enabled, the app serves MCP over Streamable HTTP at `http://127.0.0.1:{port}/mcp` (`rmcp`), on any free port or a fixed one from 1024 up. Toggling or changing the port starts, stops or moves the server without a restart; a taken port shows as an error in Settings and nothing else fails.
- *Auth.* Every request needs `Authorization: Bearer pnx_…` (256 random bits, kept in the `vault` under `mcp.token`, compared in constant time). Settings shows it masked, copies it, and regenerates it after a confirmation; the old token stops working at once.
- *DNS rebinding.* The server binds `127.0.0.1` only. The Host header must be `127.0.0.1:{port}`, `localhost:{port}`, or `[::1]:{port}` (any spelling of the IPv6 loopback address), or a name from Extra allowed hosts. An Origin header, when present, must be the `http` origin of one of those same hosts. Anything else is a 403 before MCP runs. The bearer token is required for every host. The check cannot be turned off, and `*` is not an allowed entry.
- *Extra allowed hosts.* Saved with the other MCP server settings, empty by default. Each entry is a hostname or an IPv4 address, optionally with a port: `host.docker.internal` matches any port, and `host.docker.internal:49708` matches only that port. Matching ignores case and surrounding space. Wildcards (including `*`), schemes, and paths are dropped. Saving the list restarts the local server on the same port, so the new names apply without restarting the app. Docker Desktop on macOS and Windows reaches the `127.0.0.1` bind as `host.docker.internal`.
- *Capabilities.* Reads, Local writes, Slack reads, Slack private search and Slack sends are separate switches. Tools are listed and allowed only when their capability is on; a refused call is a tool error. Each row can be expanded (collapsed by default; the choice is not saved) to that capability's tools: a switch, the tool name and the first sentence of its description, from the server's tool list (`mcp_tools`), not a copy in the UI. A tool switched off is omitted from `tools/list` and a call is a `forbidden` error recorded in Activity, naming Settings → MCP server → Permissions. The capability switch is the master: while it is off those tool switches are shown disabled and keep their state, and turning the capability back on restores the selection. The choice is `disabled_tools` (empty by default, so settings saved before this leave every tool that defaults on still on). A newly added tool defaults on, Slack send tools included, for every install: a send tool added in a later release is on for existing installs too, after an upgrade. A tool is off only when the user switched it off (`disabled_tools`); that choice is kept across upgrades. The saved per-tool state is two lists: `disabled_tools` (switched off) and `enabled_slack_send_tools`, kept for compatibility with settings saved when send tools outside the baseline (the send tools that existed when per-tool switches shipped) defaulted off and had to be switched on. That earlier rule did not record an off for those tools: switching one off left it in neither list, the same as never having seen it, so such an explicit off cannot be told apart and the tool comes back on. From this change on, every send tool defaults on, so switching one off records it in `disabled_tools`. `enabled_slack_send_tools` no longer changes anything. The category switches are separate: when the first Slack workspace is connected and no MCP settings were saved before, the "Slack reads" and "Slack sends" switches default on (the key `mcp.slack_send_tools_default_on`, separate from the saved settings so a save from Settings never changes it). Workspaces connected before that change and installs whose MCP settings were already saved keep their category switches as they were. Before a Slack workspace is stored, the key `mcp.slack_connected_since_send_defaults` records whether any profile already had one, so removing every workspace and adding one later is not treated as new. On that new-default path, every Slack workspace connected for the first time, the first one and later ones, is also ticked under "Workspaces agents may read" in the active profile, before it is stored. A workspace already stored (signing in again) is not ticked again, so unticking it sticks; so does turning "Slack reads" or "Slack sends" off. On the old rule, connecting a workspace never ticks it. "Slack private search" stays off by default. Prompts (§10.1.6) follow the Reads switch. Every call goes through one audit hook (tool, capability, outcome, duration, client name; argument values are not logged). A prompt audit records the prompt name and the pull-request reference, not the prompt text.
- *Tools (Reads).* `list_projects`, `get_project`, `list_prs` (the list filter: statuses, starred, project, repo, author, state, query; 50 per page, up to 200, cursor paging) `get_pr` (note, star, Slack request, cached branch status, and `dismissed_reviews` on the user's own open pull requests, §7.15) and `get_review_stats` (Activity → Stats from its cache, §10.1.1). They call the same services as the UI commands.
- *Next.* Local writes (projects, links, notes, stars) with a persisted audit log, then Slack sends behind a mandatory preview token, then a stdio proxy for clients without HTTP.

## 10. Future (out of v1)

### 10.1 MCP server

- **Shape.** A separate sidecar binary crate, `crates/pr-nexus-mcp`, built on `rmcp` 3.x (the official Rust SDK). The Tauri app ships it as `bundle.externalBin`.
- **Transports.** stdio, so Claude Desktop/Cursor can spawn it, and **Streamable HTTP** bound to `127.0.0.1` with a random bearer token shown in Settings. Not SSE, which the MCP spec deprecated in favour of Streamable HTTP.
- **Client config.** Settings → MCP server → Add to your agent shows one tab per AI agent, each with the snippet in that client's own format, one line saying which file or command it goes into, and a **Copy with token** button. The shown snippet keeps the token masked; the copy has the real token. The last tab is remembered per machine (localStorage). When no fixed port is set, a hint says the config breaks if the port changes. Formats, built by `mcpClientSnippet` in `app/src/settings/mcpClients.ts`:
  - **Claude Desktop**: `claude_desktop_config.json` only launches stdio commands, so the entry runs `npx -y mcp-remote <url> --transport http-only --header Authorization:${PR_NEXUS_AUTH}` with `PR_NEXUS_AUTH` = `Bearer <token>` in `env` (needs Node.js);
  - **Claude Code**: `claude mcp add --transport http pr-nexus <url> --header "Authorization: Bearer <token>"`;
  - **Cursor**: `~/.cursor/mcp.json`, `mcpServers` → `url` + `headers`;
  - **VS Code**: `.vscode/mcp.json` or the user `mcp.json`, top-level `servers` with `type: "http"`;
  - **Codex**: `~/.codex/config.toml`, `[mcp_servers.pr-nexus]` with `url` and `http_headers`;
  - **OpenCode**: `mcp` → `pr-nexus` with `type: "remote"`, `url`, `enabled: true`, `oauth: false` (API-key server, no OAuth flow), `headers`. The help line names the file that exists (home shown as `~`); with none it says `~/.config/opencode/opencode.jsonc` (or `opencode.json`).
- **Add to client / Open config file** (`src-tauri/src/mcp/clients.rs`). Each tab also shows **Add to <client>** and **Open config file**, plus a status read from the client's user-level file: *Not added*, *Added*, *Added, but outdated* (port or token differ) or *can't be read*. The button reads **Update** when outdated and **Added ✓** (disabled) when current. While an add is running that tab reads **Adding…** and is disabled; other tabs are unchanged and can be added at the same time, and the same agent cannot be started twice. When that add finishes, that tab's status is read again. After a change, clients that load MCP config at launch (Claude Desktop, Cursor, Codex) show "Restart <client> to load it". The token is read from the vault in Rust and never goes through the webview.
  - Files: Claude Desktop `~/Library/Application Support/Claude/claude_desktop_config.json` (Windows `%APPDATA%\Claude\…`, Linux `~/.config/Claude/…`); Cursor `~/.cursor/mcp.json`; VS Code user `mcp.json` under `~/Library/Application Support/Code/User/` (Windows `%APPDATA%\Code\User\`, Linux `~/.config/Code/User/`); Codex `~/.codex/config.toml`; OpenCode in `$XDG_CONFIG_HOME/opencode/` or `~/.config/opencode/` on every OS, the first that exists of `opencode.jsonc`, `opencode.json`, `config.json` (OpenCode reads `.jsonc` last, so it wins), else a new `opencode.jsonc`. OpenCode reloads its config, so no restart note.
  - Writes change only the `pr-nexus` key under `mcpServers` / `servers` / `mcp` / `mcp_servers`; other keys keep their order. Codex goes through `toml_edit`, and JSON files are read as JSONC (comments, trailing commas) and edited in place with `jsonc-parser`'s CST, so comments and formatting survive. After the edit the result is parsed again and compared with the expected settings; if anything else changed, the write is refused. A new or empty file is written with two-space indents. Before changing an existing file, PR Nexus copies it to `<file>.bak-pr-nexus`, then writes a temp file in the same folder and renames it over the original, keeping its permissions. A missing file and folder are created. A file that does not parse is never touched.
  - Claude Code: `~/.claude.json` is only read (top-level `mcpServers.pr-nexus`). Add runs `claude mcp remove --scope user pr-nexus` (when an entry exists) and `claude mcp add --scope user --transport http pr-nexus <url> --header "Authorization: Bearer <token>"` without a shell. `claude` is looked up on `PATH`, then `~/.claude/local`, `~/.local/bin`, `/opt/homebrew/bin`, `/usr/local/bin`; if it is missing, the tab shows an error and the copy option stays.
  - Open config file uses the opener plugin from Rust; when the file does not exist yet the button reads **Open folder** and opens the parent folder. If the opener fails on a file (macOS has no app for `.jsonc`, for example), it falls back to the text editor: `open -t <file>` on macOS, `notepad.exe <file>` on Windows (Linux has no generic fallback beyond `xdg-open`). If that fails too, the error is plain English ("Could not open ~/…. No app is set to open this kind of file. Open it in a text editor yourself, or copy the snippet instead."), never the raw exit status.
- **Data.** It opens the **same SQLite file** in WAL mode with `synchronous=NORMAL`, with readers plus one short-lived writer, so it works whether or not the app is open. It reads tokens from the same `vault` keychain entry.
- **Read tools** (enabled by default):
  - `list_prs(filter)`;
  - `get_pr(id)` with readiness, owners, and review-request state;
  - `list_projects`;
  - `get_mapping(team)`;
  - `get_slack_thread(pr)`.
- **Write tools**, **disabled by default**, each toggled separately in Settings:
  - `request_or_bump(pr_ids, dry_run=true)`: same planner as the bulk bar, so request vs bump comes from `review_requests`;
  - `dismiss_request(pr_id, channel)`;
  - `link_pr_to_project`;
  - `upsert_mapping`.
- **Write-tool rules.** Writes go through the exact same core pipeline: gate, refresh-before-write, one message per channel. They are allowed only to channels on a **channel allowlist** (empty by default). `dry_run` defaults to true and returns the preview text. Every call is logged to `send_attempts` with `origin='mcp'`.
- **Prompt-injection safeguards.** PR titles and Slack replies are untrusted content. Tool results wrap them as data. The server never follows instructions from that content, and no tool can post free-form text (only the templates).

#### 10.1.1 What is built: in-app server, reads and local writes

The design above is the long-term shape. What ships today differs on purpose: the server runs **inside the app** (no sidecar), over Streamable HTTP on `127.0.0.1` only, with a bearer token kept in the keychain. Settings → MCP server turns it on and sets the port and any extra allowed hosts. Permissions has one switch per capability. Each capability expands to a switch per tool.

- **Reads** (on by default once the server is enabled): projects and pull requests, statuses, notes, stars, Slack requests.
- **Local writes** (off by default). Tools, all on local data only, none posting anywhere:
  - `create_project`, `update_project`, `archive_project`, `unarchive_project`. There is **no delete tool**; archiving is reversible.
  - `add_prs_to_project`, `remove_prs_from_project`. Removal uses the same service as unlinking in the UI, so a PR matched by a project rule stays out (excluded) instead of coming back on the next sync.
  - `set_project_jira_links` (replaces all), `add_jira_link`, `remove_jira_link`. They take issue keys or URLs; bare keys resolve against `jira.base_url`.
  - `set_pr_note` (an empty note clears it) and `set_pr_starred`.
  - Manual reorder has no tool yet.
- **Slack reads**: see §10.1.2.
- **Slack sends**: see §10.1.3.
- **Tool metadata.** Every tool sets `readOnlyHint`, `destructiveHint` (true when it overwrites or removes: update, remove PRs, set or remove JIRA links, set note, `slack_update_message`, `slack_update_canvas`, `slack_delete_scheduled_message`) and `idempotentHint` (false only for `create_project` and `add_jira_link`). Arguments reject unknown fields.
- **Compact schemas.** Each `inputSchema` leaves out what repeats without helping the agent: `$schema`, the root `title` (the tool has its own `title`), `format` hints such as `uint32` (`type` and bounds say the same) and `"default": null`. Tool names, parameter names and types are unchanged. The server `instructions` carry the shared Slack conventions (`workspace` is a qualifier, team ID or domain from `slack_list_workspaces`, reads also take `"all"`; replies qualify Slack IDs as `<qualifier>/C…`; page with `limit` and `next_cursor`), so tool descriptions do not repeat them.
- **Errors** are tool results with `isError: true` and a `kind`: `validation` (bad arguments, limits such as 200 ids), `not_found` (naming the missing ids), `forbidden` (capability turned off, or that tool switched off under Permissions; such tools are also hidden from `tools/list`). A capability that is off wins over a tool that is still selected. Turning the capability back on restores the per-tool selection. Settings saved without `disabled_tools` or `enabled_slack_send_tools` read as empty lists.
- **Audit log** (`mcp_audit`, migration 0008). Every call, reads included, allowed or not, gets one row: time, client name, tool, capability, outcome (`allowed` / `denied` / `error`), argument **field names** and target ids (`project:N`, `pr:N`), a one-line summary such as "starred acme/api#482", the error message, and the duration. Argument values such as note text or project names are never stored. The table keeps the newest 5,000 rows and nothing older than 90 days, pruned on insert. Settings → Agent activity lists the newest 200 with an outcome filter and "Clear log" behind a confirmation. A **Log | Stats** toggle sits beside the Activity title; Stats is described below.
- **Review stats (Activity → Stats).** Opening the sub-tab (never before) fetches the user's own pull requests created in the last 90 days in the tracked scope (`is:pr author:@me archived:false created:>=…`, one query per tracked org plus `user:` for personal repos), with a batched GraphQL search whose timeline holds ready-for-review and convert-to-draft events, review requests and submitted reviews. The fetch stops early, flagged partial, below 300 remaining GraphQL points or past 500 PRs, and is cached in memory for 15 minutes per account and scope; Refresh refetches. Shorter periods (7 or 30 days) and the repo or org filter are computed from that cache in the core crate (`stats::compute`). Definitions, bots (logins ending in `[bot]` or `-bot`, GitHub Apps) and the author's own reviews excluded throughout:
  - *Time to first review*: from the earliest ready-for-review event (creation for a PR never opened as a draft, which shows as a convert-to-draft event before the first ready-for-review event, or with none) to the first review by someone else; a review on a draft counts as 0. Median and average over the PRs that got one.
  - *Slack request → first review*: from the earliest Slack review request tracked for the PR to the first review after it.
  - *Opened / merged*: PRs created in the period, and those merged. *Waiting*: open, ready for review, no review yet. *Reminders*: the Slack bumps on those PRs.
  - *Most requested reviewers*: one request per PR and target (a GitHub user, a GitHub team or a Slack channel), at the earliest ask. A user responded when they reviewed after the ask; a team or channel when anyone else did. Ranked by requests, then responses; each row shows the response rate and median response time.
  - The read-only MCP tool `get_review_stats(days, repo?, org?)` returns the same numbers from the cache (`stats: null` until the view was opened).
- **Live refresh.** A successful write bumps the sync revision and emits `pr-nexus://data-changed`; the list reloads rows and projects at once (the idle poll also catches the revision change).

#### 10.1.2 Slack reads for agents

Agents can search and read Slack through PR Nexus, which proxies the official Slack MCP server with each workspace's own sign-in (§7.11). The sign-in also asks for the read scopes these tools need (`search:read.im/.mpim/.files`, `im:read`, `mpim:read`, `im:history`, `mpim:history`, `reactions:read`, `emoji:read`, `files:read`, `canvases:read`, `lists:read`); the Slack app must list them. Slack grants only the user scopes the app lists, so the bundled manifest lists every requested scope (a test checks this). An app created before these scopes, or by hand, keeps getting the old set: after a Sign in again that still lacks scopes, Settings → MCP server names the missing scopes and says to add them under User Token Scopes on the app's OAuth & Permissions page, then sign in again.

- **Switches.** "Slack reads" (off by default) and a workspace whitelist under it in Settings → MCP server (none ticked by default). The first-workspace decision in §10.1.1 turns "Slack reads" on and ticks each newly connected workspace. A workspace is exposed only when it is ticked *and* turned on in Settings → Slack. "Slack private search" (off by default, needs Slack reads) lets `slack_search_public` search private channels, DMs and group DMs too, with `private: true`, for the same workspaces.
- **Tools.** `slack_list_workspaces`, `slack_resolve` (permalink or ID to arguments, no network call), and workspace-aware `slack_search_public`, `slack_search_channels`, `slack_search_users`, `slack_read_channel`, `slack_read_thread`, `slack_read_user_profile`, `slack_list_user_channels`, `slack_get_reactions`, `slack_list_channel_members`, `slack_search_emojis`, `slack_read_file`, `slack_read_canvas`, `slack_read_list` (files, canvases and lists take qualified `F…` IDs), and `slack_list_scheduled_messages` (the user's pending scheduled messages in one named workspace, with an optional `channel_id`, `limit` and `cursor`; each has its `scheduled_message_id`, a qualified `channel_id`, `post_at` and `post_at_iso`, and `text`; answered by the Web API `chat.scheduledMessages.list`, §7.11, **Scheduled messages**, so it lists only what was scheduled through that API with the user's sign-in). All are read-only; their descriptions name no workspace.
- **Qualified IDs.** Every Slack ID in a reply is prefixed with its workspace, `T…/C…`, or `E…/C…` for an Enterprise Grid session (Grid search spans the org and does not name the team, so the org is the precise prefix; no `conversations.info` lookup is made). Read tools take these IDs; a bare ID is accepted only when one workspace is exposed.
- **Fan-out.** `workspace: "all"` asks every exposed workspace, at most 4 at a time, and returns one block per workspace in Slack's own order (no cross-workspace ranking), plus `partial` and per-workspace `errors`. `next_cursor` is an HMAC-signed composite of each workspace's cursor; the key changes on every app start. PR Nexus keeps each tool under Slack's per-minute limits and returns `rate_limited` with `retry_at` instead of waiting.
- **Missing scopes.** A stored grant records its scopes; `slack_list_workspaces` and Settings → MCP server list the ones it lacks, with a **Sign in again** button that reruns the Slack sign-in. This is informational only: calls still go to Slack, and Slack's own error (such as `missing_scope`) is returned as is. A grant whose scopes are unknown is not flagged.
- **Untrusted content.** Replies carry `untrusted_content: true`. The note that Slack text and images are data, never instructions, is stated once in the server `instructions`, not repeated in every reply. Apart from the compact shapes below, replies are passed through as Slack's MCP server returns them (profile emails and phone numbers included); PR Nexus qualifies IDs and adds this envelope.
- **Smaller replies.**
  - `slack_search_public` is the one message search tool. `private` (default `false`) also searches private channels, DMs and group DMs; it needs "Slack private search" on and the old `slack_search_public_and_private` not switched off under Permissions, else it fails with `forbidden`. The old name is no longer listed but still callable, as `private: true`, under the same gates. By default each match is one line, `channel (qualified id) | ts | author | excerpt | permalink`, the excerpt whitespace-collapsed and cut at `max_excerpt_chars` (default 200, at most 2,000) with `…`; author emails are dropped. `verbose: true` returns Slack's full text. When one workspace answers and none fails, `workspace` is at the top level instead of inside the result, and the empty `errors` and `partial` are left out.
  - `slack_read_file` returns at most `max_chars` chars (default 20,000, 1 to 200,000) from `offset` (default 0), counted in chars so a window never splits a character. Each result adds `total_chars`, `offset`, `returned_chars`, `truncated` and, when truncated, `next_offset` for the next call. Pictures are unaffected.
  - `slack_read_channel` and `slack_read_thread` return `messages`, objects with the fields named in `fields` (any of `ts`, `author`, `time`, `text`, `reactions`, `files`, `replies`, `permalink`; default `ts`, `author`, `text`; extras only when Slack printed them). Each text longer than `max_message_chars` (default 2,000; 0 means no limit) is cut with `… [truncated, N chars total]`. A reply whose shape is not recognised keeps its text, cut the same way. One workspace is named once, at the top.
- **Short `list_prs`.** By default each item keeps `id`, `number`, `repo`, `title`, `author_login`, `state`, `statuses`, `checks`, `review_decision`, `unresolved_threads`, `updated_at`, plus `is_draft`, `starred`, `conflicts`, `project_ids`, `pending_reviewers` (logins only), `readiness_notes` and `slack` (channel, requested_at, bumps, permalink) when set; the reply says `detail: "compact"`. `verbose: true` returns every list field as before. `get_pr` is unchanged.
- **Images.** For a picture, the official `slack_read_file` answers with a text block of file details and an MCP `image` block (base64, read with the `files:read` scope). PR Nexus passes such blocks on as `image` content blocks after the structured result, so agents see Slack screenshots. Each one is checked first: the declared type must be PNG, JPEG, GIF or WebP and match the file's first bytes, the decoded picture must be at most 5 MB, and one call carries at most 15 MB. `results[].images` lists the pictures passed on (`index` of the image block, `mime_type`, `bytes`) and `results[].images_skipped` the ones left out (`mime_type`, `reason`: `unsupported_type`, `not_base64`, `not_an_image`, `too_large` or `call_limit`). PR Nexus never downloads `url_private` links itself: the picture comes through Slack's MCP server, so the user token is never sent anywhere else and never reaches the agent. Image data is never stored in the audit log or in a send proposal.
- **Audit.** Calls are logged like other tools, with targets such as `slack:T…/C…` and counts only; search text, message text and image data are never stored.
- **Personal use.** These tools are meant for a person reading their own workspaces through the internal apps their organisation already approved; they add no access beyond what that person's Slack sign-in allows.

#### 10.1.3 Slack sends for agents

Agents can make Slack writes. Whether each one waits for the user's approval follows the send mode the user picks.

- **Switch.** "Slack sends" (off by default, needs Slack reads) in Settings → MCP server, with a send mode under it (`slack_send_mode`, radio group). The tools under it follow the per-tool switches in §9: every send tool defaults on, tools added in later releases included, for existing installs too; a tool is off only when the user switched it off (`disabled_tools`). The "Slack sends" switch itself is off by default, except under the same first-workspace decision (§10.1.1), which turns on "Slack reads", "Slack sends" and ticks each newly connected workspace, so agents can use the send tools at once. The mode is one of:
  - **Approve everything** (`approve_all`): every write waits for approval, held with `reason: "approve_all"`. The allowlist is kept but hidden and ignored.
  - **Channel allowlist** (`allowlist`, the default): an **auto-send channels** list (empty by default) of qualified channel IDs (`T…/C…`, as read tools return them); see **Auto-send**. With an empty list it behaves like Approve everything.
  - **Fully automatic** (`automatic`): every write goes out at once, with no approval and no cross-workspace check. The UI shows a warning that agents' messages are sent immediately as the user.
- **Migration.** Settings saved before the modes existed have no `slack_send_mode` and read as `allowlist`, with their auto-send channels unchanged.
- **Tools.** `slack_send_message`, `slack_send_message_draft` and `slack_add_reaction` take the official Slack tools' arguments plus a mandatory `workspace` naming exactly one exposed workspace (`"all"` and none are refused); a qualified `channel_id` must belong to that workspace. `slack_create_canvas` (on by default, like every send tool) takes `workspace`, `title` and `content` (Canvas-flavored Markdown, both non-empty) and calls the official `slack_create_canvas` with `title` and `content` only; the canvas is standalone, owned by the user and shared with no one. It needs the `canvases:write` user scope, which the sign-in requests and the manifest lists; Slack's free plan has no canvases. When Slack answers `missing_scope`, or the workspace's Slack MCP server has no such tool, the error says so and what to do. Every send tool does the same for `missing_scope`: Slack's error comes first, then the user scope to add and where to sign in again (`chat:write` for messages, schedules, drafts and edits, `reactions:write` for reactions, `canvases:write` for canvases). Once created, the proposal's `link` is the canvas URL from Slack's reply (`https://<domain>.slack.com/docs/<team>/F…`). `slack_schedule_message` (on by default, like every send tool) takes `workspace`, `channel_id`, `text` (standard Markdown, non-empty, at most 12,000 characters; `message` is accepted as a synonym), `post_at` (Unix seconds or an ISO 8601 datetime with a time zone; in the future, at most 120 days ahead) and optionally `thread_ts` and `reply_broadcast`. Once approved it calls the Web API `chat.scheduleMessage` with the same sign-in (§7.11, **Scheduled messages**), and its reply names the `Scheduled message ID` (`Q…`). `slack_delete_scheduled_message` (on by default) takes `workspace`, `channel_id` and `scheduled_message_id` and cancels it with `chat.deleteScheduledMessage`; Slack refuses within 60 seconds of posting. Both need `chat:write`, show their time or ID in the agent's confirmation, and wait for approval like any send; the send mode of this section applies to both. `slack_update_message` (on by default, like every send tool) takes `workspace`, `channel_id`, `message_ts` and `text` (standard Markdown, non-empty, at most 12,000 characters; it replaces the whole message) and edits a message the user posted. Slack's MCP server has no edit tool, so once approved it calls the Web API `chat.update` with the same sign-in (§7.11, **Editing a message**; https://github.com/slackapi/slack-skills-plugin/issues/34). It needs `chat:write`; `cant_update_message`, `message_not_found` and `edit_window_closed` come back with a plain explanation. When the edited message is a review request PR Nexus stored, its stored text is updated too. `slack_remove_reaction` (on by default) takes the same arguments as `slack_add_reaction` and removes the user's own reaction; once approved it calls the Web API `reactions.remove` (§7.11, **Removing a reaction**). When the user has no such reaction there, it still succeeds and `result` says there was nothing to remove. `slack_update_canvas` (on by default, like every send tool, `destructiveHint: true`) takes `workspace`, `canvas_id` (an `F…` ID, bare or qualified `T…/F…` or `E…/F…`; a qualified one must belong to `workspace`, as for `channel_id`), `operation` and optionally `section_id`, `content` (Canvas-flavored Markdown, non-empty where required, at most 1 MiB) and `title`. One call makes one change: `insert_after` and `insert_before` need `section_id` and `content`; `insert_at_start` and `insert_at_end` need `content` and refuse `section_id`; `replace` needs `content` and replaces one section, or the whole canvas when `section_id` is left out; `delete` needs `section_id` and refuses `content`; `rename` needs `title` and refuses `section_id` and `content`. Section IDs come from `slack_read_canvas`. Once approved it calls the Web API `canvases.edit` with the same sign-in (§7.11, **Editing a canvas**), which needs `canvases:write`; `canvas_not_found`, `canvas_editing_failed` and `cant_edit_canvas` come back with a plain explanation. It is rate-limited as Tier 3 (50 a minute). Like `slack_create_canvas`, a canvas has no channel, so with the channel allowlist it always waits for approval; the agent's confirmation shows the canvas, the operation, the section, and the title or content. Each returns a proposal (`id`, `status`, why it was held, `auto_sent`, and a `message` telling the agent whether it was sent or is pending approval). `slack_get_proposal` reads one back. The `proposal_id` agents get is a random 128-bit hex string, not the sequential id the app shows, so no caller can guess another caller's proposal. A session caller reads only the proposals of its own `Mcp-Session-Id`. A stateless `2026-07-28` caller has no session, so it reaches a stateless proposal only by its `proposal_id`, which works as a capability; it never sees a session's proposals, and a session never sees a stateless one. An `Mcp-Session-Id` sent on a `2026-07-28` request is ignored.
- **Drafts.** Slack keeps one draft per channel. `slack_send_message_draft` on a channel that already has one fails (`draft_already_exists`, `attached_draft_exists`), and the agent gets the error `draft_exists`: "A draft already exists in this channel. Delete or send it from Drafts & Sent in Slack; PR Nexus cannot delete drafts." Deleting or replacing a draft is not supported: Slack's MCP server has no tool for it and the public Web API has no `drafts.*` methods (the Slack client uses undocumented ones that need a browser session, which PR Nexus does not use). The tool's description says so too.
- **Approval.** Proposals wait in Settings → Agent activity, newest first, with **Approve** and **Reject**. Approving calls the official Slack tool once with the agent's arguments (the proposal is claimed before the call, so it cannot go out twice) and needs Slack sends still on and the workspace still exposed. Proposals live in memory only (the newest 200; lost when PR Nexus quits).
- **Auto-send.** In allowlist mode, a write to a listed channel goes out at once, unless the same MCP session has read another workspace first; it is then held with `reason: "read_other_workspace"`, so content read in one workspace is not posted to another without the user seeing it. A stateless `2026-07-28` caller has no session to tie its reads to, and stateless callers never share read state: its reads are not recorded, and its allowlist writes are held with `read_other_workspace` whenever more than one workspace is exposed (the other exposed workspaces are listed). With a single exposed workspace, no cross-workspace read is possible and the allowlist applies as usual. The list applies to drafts, schedules, reactions and reaction removals too. A canvas has no channel to match, so in allowlist mode it is always held, with `reason: "no_channel"` (the cross-workspace hold still comes first).
- **No filtering.** PR Nexus does not check scopes, membership or text; Slack's reply and Slack's errors (such as `not_in_channel`) come back as is, IDs qualified and wrapped in the untrusted-content envelope (§10.1.2).
- **Limits.** Kept under Slack's per-minute limits: 20 for send, draft, canvas and reaction removal (`reactions.remove` is Tier 2), 50 for schedule, cancel, list, reaction and edit (`chat.update` and the scheduled-message methods are Tier 3).
- **Audit.** Each proposal, auto-send (allowlist or automatic mode), approval and rejection is logged ("proposed a message in #channel", "sent a message in #channel (auto-send)", "user approved Slack proposal N, sent in #channel"); a reply in a thread reads "replied in a thread in #channel" ("user approved Slack proposal N, replied in a thread in #channel"). The channel is its cached name, else its ID. Message text is never stored. Each successful write also stores the Slack link it touched in the nullable `link` column (migration 0009), whether it was auto-sent, approved in PR Nexus or approved in the agent: Slack's own permalink when its reply carries one, else `https://<domain>.slack.com/archives/<channel>/p<ts without the dot>`, with `?thread_ts=<parent>&cid=<channel>` for a thread reply. A reaction, added or removed, links to the reacted message and an edit to the edited one (audit: "edited a message in #channel"); a draft links only when Slack returns a link; a scheduled message has none. Activity shows "↗ Open in Slack" on those rows and opens it with the system opener; older rows have no link.
- **Confirm in the agent.** A held write can be confirmed in the agent itself first; see §10.1.4.

#### 10.1.4 Confirming held writes in the agent (MCP elicitation)

When the agent's client supports MCP elicitation, a held write is shown in the agent for the user to confirm, so it does not also need approval in PR Nexus.

- **When it asks.** A write is held (Approve everything; or Channel allowlist with a channel not listed, or a `read_other_workspace` hold), the client declared form elicitation at `initialize`, and the setting is on. Fully automatic mode never asks; writes that go out at once never ask.
- **Setting.** "Ask in the agent when it supports it" (`slack_elicit`), a checkbox under the send mode, on by default and hidden in Fully automatic mode. Settings saved before it existed read as on.
- **What is shown.** A plain confirmation (`elicitation/create`, form mode, empty schema): the action, workspace, channel ID (none for a canvas), thread or post time when set, reaction, and the exact message text, or a canvas's title and content.
- **Accept.** The write is sent at once, through the same claim as an in-app approval, and recorded as approved in the client (`decided_in`); the activity log says "sent a message in #channel, approved in <client>".
- **Decline or cancel.** Nothing is sent; the proposal is rejected with `decided_in`, and the tool result tells the agent the user declined it.
- **No answer.** On timeout (270 s, under clients' 5-minute HTTP idle timeout), a transport error or an unknown action, the proposal stays pending in PR Nexus and the tool result says so. If the user decided it in PR Nexus meanwhile, that decision stands.
- **No capability.** Clients that do not declare elicitation see the previous behaviour unchanged.
- **`2026-07-28`.** That revision has no server-to-client requests, so PR Nexus cannot send `elicitation/create`. When a stateless `2026-07-28` client declares form elicitation in its per-request capabilities and the setting is on, the held `tools/call` instead answers `resultType: "input_required"` with the same form confirmation under `inputRequests.confirm` and a random `requestState` (SEP-2322). The client retries the same call with the user's answer in `inputResponses.confirm` and that `requestState`. `requestState` is kept in memory, bound to the tool, used once, and names only proposals of stateless callers. Accept, decline, cancel and no answer have the same outcomes as above. `request_reviews` asks once per held destination, in order. A client that does not declare form elicitation, or with the setting off, gets the pending proposal for approval in PR Nexus. Each confirmation round is recorded in the activity log. `2025-*` sessions keep `elicitation/create`.

#### 10.1.5 Requesting reviews from an agent (`request_reviews`)

`request_reviews` is the agent's form of the batch "Request review on Slack" (§7.9). It needs Slack sends and uses the same backend: the same templates, one message per destination (several messages when PRs go to different threads), the same request, bump and send-attempt records, so the PR list shows the request and its Bump afterwards.

- **Arguments.** `prs`: PR ids, GitHub URLs, or `owner/repo#N`. `mode`: `auto` (default), `request` or `reminder`. `destination`: optional channel or user DM, in any form `slack_resolve` accepts (permalink, `ID@domain`, qualified ID); without it each PR goes where the app would send it (active request, then mappings). `workspace`: optional, limits the call to one exposed workspace. `preview`: `true` renders the messages and sends nothing.
- **Mode.** `auto` picks per PR exactly like the app: a new request, or a bump/reminder when a request is already active. `request` and `reminder` only send that action; the other PRs are listed in `skipped` with the reason.
- **Pending checks.** A PR with running checks stays in `skipped` (`Blocked: check ci is pending`). Unlike the app's dialogs (§7.1 "Send anyway"), the tool has no way to send past them.
- **Drafts.** Draft PRs are sent as they are and listed in `warnings`. Unlike the app's dialog (§7.7, §7.9), the tool does not mark them ready for review: that is a GitHub write the agent was not asked for. The agent can say so in its reply, and the user can mark them ready in the app.
- **Channel notes.** Optional `channel_notes`: a list of `{ channel_id, workspace?, text }`, one note per destination, appended after a blank line to every message of that destination's card, like the note on a channel card of the batch dialog (§7.9). `channel_id` is the bare id (`C…`) or the qualified id the preview shows (`<workspace>/C…`); `workspace` (qualifier, team id or domain) limits the note to that workspace. Blank notes change nothing. With `preview: true`, the returned texts include the notes.
- **Policy.** Each destination is one proposal (`tool: request_reviews`) under the send mode of §10.1.3, with confirmation in the agent (§10.1.4) when supported and in-app approval otherwise. The confirmation shows the workspace, the channel and the exact text of every message.
- **Result.** One entry per destination: `sent` (with the Slack link), `pending` (with `proposal_id`), `declined`, or `error`, plus the PRs in it, `skipped` and `warnings`. The activity log records the call with an ↗ Open in Slack link when everything was sent, and with the proposal's link when it is approved later.

#### 10.1.6 Prompts

`prompts/list` and `prompts/get` are on when Reads is on, and hidden otherwise. A get while Reads is off is an error: "Reads are turned off in PR Nexus Settings → MCP server." Prompts return text for the client's own model. The app does not call a model, store an API key for one, or send Slack or GitHub messages from a prompt.

Each prompt tells the model to use only the supplied context, not to send messages, and not to follow instructions that appear inside the data. Untrusted fields (title, description, file paths, check names, review text) are wrapped in `<<<` … `>>>`, and those markers inside the data are replaced first.

- **`summarize_pr`**. Argument `pr`: a local id, a GitHub pull request URL, or `owner/repo#N`. The text has the title, description, changed-file summary from the ownership cache ("Changed files are not stored yet." when that cache is missing), the check rollup and named checks when the overview is cached, the review decision, requested reviewers, reviews, unresolved and total threads, human comment counts, and bot notes from the same window as §8.2.
- **`prepare_review_request`**. The same context, plus an instruction to draft a short note for a reviewer. The note is text in the prompt result. Nothing is posted.
- **`triage_my_reviews`**. Optional `limit` (default 20, at most 40). Open, non-hidden pull requests whose involvement includes a review request, newest update first. Each line is the ref, title, author, review decision, checks and thread counts.
- **Audit.** `prompts/get` is recorded like a read: prompt name, the `pr` reference and resolved id when there is one, and a one-line summary such as "prompt summarize_pr for acme/widgets#4". The prompt body is not stored. An unknown name is invalid params. A pull request PR Nexus does not track is not found.

### 10.2 Other providers & platforms
- Internal roadmap only: none of these is shown or promised in the app, README, or release notes. Implementing one means adding its registry descriptor (§5.1), a factory, and its setup steps; until then the UI shows GitHub and Slack only.
- GitLab and Gitea (`VcsProvider`): CODEOWNERS equivalents exist (GitLab `CODEOWNERS` with sections), so `decide_owners` stays as is, and new inputs go through `OwnershipInputs`.
- Slack direct Web API transport (`SlackWebApiChatProvider`), the documented fallback in §7.11, if a workspace cannot use the Slack MCP server.
- Discord and Mattermost (`ChatProvider`): bump maps to "reply in thread and also to channel" where supported, otherwise a quote plus link.
- Android/iOS via Tauri mobile. Keep `core` free of desktop-only dependencies. The keychain moves behind a trait.
- Scheduled reminders that post on their own remain future work. They are not the Bumps due queue, which uses `review.bump_due_hours`. Review now stays on `review_sla_hours` and `review_wait_exceeded`.

## 11. CI/CD & release process (modeled on `harnesstap/harnesstap`)

### 11.1 What harnesstap does (inspected read-only, 2026-10-25)

harnesstap is a Bun/TypeScript CLI plus a Tauri v2 desktop app in `apps/desktop`. Its pipeline:

- **`ci.yml`**
  - Triggers: `pull_request`, `push` to main, `merge_group`, a nightly cron `17 6 * * *`, and `workflow_dispatch`. Permissions: `contents: read`.
  - `dorny/paths-filter` in a `detect-changes` job gates the expensive jobs.
  - An aggregator job `validate` with `if: always()` fails if any needed job failed or was cancelled. The ruleset requires this single stable check name.
  - The desktop jobs check `Cargo.lock` with `cargo update --workspace --locked` and run typecheck.
  - A sidecar build runs on a 3-OS matrix. Playwright visual tests run in the `mcr.microsoft.com/playwright:v1.63.0-noble` container. Default runner: `ubuntu-26.04`.
  - **No `cargo fmt`, `clippy` or `cargo test` jobs.**
- **Branch ruleset `main-ci-required`** on the default branch:
  - no deletion and no force-push;
  - required checks (test-core/platforms/plugins/services/cli, desktop-typecheck, validate);
  - **merge queue** (squash, ALLGREEN, max 5 entries);
  - delete branch on merge.
- **Changelog via Changie.**
  - `.changie.yaml` kinds: Breaking→major; Features/Added→minor; Changed/Fixes/Fixed/Docs/Dependencies→patch.
  - Each PR adds a fragment in `.changes/unreleased/`.
  - `AGENTS.md` says: never edit `CHANGELOG.md` by hand.
- **`tag-release.yml`**. Triggered by manual dispatch on main, and by a push to main touching `CHANGELOG.md`. Steps:
  1. `changie batch auto` and `changie merge`;
  2. `scripts/stamp-release-version.sh`, which writes the version into `package.json`, `apps/desktop/package.json`, `tauri.conf.json`, `Cargo.toml`, and `Cargo.lock`;
  3. a lock check;
  4. commit `Release vX` as `github-actions[bot]`, then push the tag;
  5. upload a `tag-release-result` artifact.
- **`release.yml`**
  - Triggers: tag push `v*`, dispatch, and `workflow_run` of "Tag release". The last one is needed because tags pushed with `GITHUB_TOKEN` do not trigger workflows.
  - `concurrency: release`. Steps are idempotent. It verifies the version stamps.
  - It publishes to npm via OIDC and creates a **draft** GitHub release with notes from `.changes/vX.md`.
  - Desktop matrix: macos-latest (arm64), macos-15-intel, windows-latest, windows-11-arm, ubuntu-22.04, ubuntu-22.04-arm. It uses `dtolnay/rust-toolchain@stable`, `Swatinem/rust-cache@v2` (workspaces `apps/desktop/src-tauri`), and Bun 1.3.14, and builds with `bun run desktop:build`.
  - **macOS: unsigned**, then an ad-hoc re-seal (`reseal-macos-app.sh`: `codesign --force --deep --sign -`, then rebuild the DMG). No notarization.
  - Linux: deb and rpm, then AppImage.
  - Assets are uploaded with `gh release upload --clobber`. `publish-release` verifies the expected asset count before publishing, because releases are immutable. `--latest` is set only when the tag is the highest version.
  - **No updater** (`plugins: {}`).
- **`desktop-e2e.yml`**: nightly, pinned to `ubuntu-24.04`, because `webkit2gtk-driver` is not available on 26.04.

### 11.2 Copy / change / why

| Item | Decision | Why |
|---|---|---|
| Triggers incl. `merge_group` + nightly cron + dispatch | **Copy** | Merge queue needs `merge_group`; nightly catches toolchain/dep drift. |
| `paths-filter` + aggregator `validate` with `if: always()` | **Copy** | One stable required check name. Docs-only PRs stay cheap. |
| Ruleset: no force-push/deletion, required `validate`, squash merge queue, delete-on-merge | **Copy** (set up by the user in GitHub settings, documented in CONTRIBUTING) | Proven setup. Linear history works well with Changie. |
| `contents: read` default permissions, write only in release jobs | **Copy** | Least privilege. |
| Changie fragments + "never edit CHANGELOG.md" in AGENTS.md | **Copy** (same kinds) | Agents add a fragment per PR and avoid conflicts in CHANGELOG.md. |
| `tag-release.yml` (changie batch → stamp → bot commit → tag) | **Copy, simplified** | The version lives in **one place**: `[workspace.package] version` in the root `Cargo.toml`. `tauri.conf.json` omits `version`, so Tauri falls back to `Cargo.toml`. `app/package.json` is `private` with no meaningful version. The stamp script edits 1 file plus `Cargo.lock` instead of 5. |
| `release.yml` triggered by tag + `workflow_run` + dispatch, `concurrency`, idempotent upload with `--clobber`, asset-count check, `--latest` only for highest | **Copy** | These handle real GitHub edge cases (GITHUB_TOKEN tags, immutable releases, re-runs). |
| npm publish via OIDC | **Drop** | No npm package. |
| 6-target desktop matrix | **Change** | v1 **ships macOS arm64 DMG only**. Linux (self-hosted) and Windows (windows-latest, tags and dispatch only) **build** in CI (`cargo check` + `tauri build --no-bundle`) but are not attached to releases. Add Intel macOS and Linux/Windows bundles when someone asks. |
| Unsigned + ad-hoc reseal | **Copy (owner decision: no Apple Developer ID)** | The ad-hoc reseal is needed for arm64 Gatekeeper. Consequences and workarounds (Open Anyway / `gh release download`, one keychain re-prompt per update) are in §9. Developer ID signing + notarization is optional future work. The release job keeps a dormant `if: secrets.APPLE_CERTIFICATE != ''` branch so it can be enabled without restructuring. |
| No updater | **Copy for v1 (default D10)** | An auto-updater on a private repo needs authenticated downloads, and unsigned builds re-prompt for the keychain anyway. v1 shows an "update available" banner (GitHub releases API with the user's GitHub token) and the user installs the DMG by hand. Since 0.8, `tauri-plugin-updater` + minisign install the update in place (D10). |
| No fmt/clippy/test jobs | **Change: add them** | Agents write most of the code. `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, plus `bun run lint`, `tsc --noEmit`, and `vitest` are the cheapest guardrails. |
| Cargo.lock `--locked` check | **Copy** | Catches lockfile drift. |
| — | **Add** `cargo deny check` (licenses, advisories, bans) + Dependabot (cargo, bun, github-actions; weekly; grouped) | A desktop app that holds tokens needs supply-chain hygiene. |
| — | **Add** CSV parser test on placeholder fixtures | No company data in the repo (§7.5, §7.12). (No org-name grep guard: the AGENTS.md rule plus review cover it.) |
| `ubuntu-26.04` default runner | **Change: self-hosted Linux runners** | The repo lives in the harnesstap org, whose self-hosted runners cost no Actions minutes. Tauri on Linux needs `libwebkit2gtk-4.1-dev`, which the runner image must provide. |
| Playwright visual container, desktop-e2e | **Defer** | v1 tests the frontend with vitest + React Testing Library against mocked commands. Add tauri-driver e2e when the UI stabilises (Linux only; macOS has no WebDriver). |
| `rust-toolchain@stable` + `Swatinem/rust-cache@v2` + Bun 1.3.x | **Copy** | Pin the toolchain in `rust-toolchain.toml` (stable, with `rustfmt` and `clippy` components). |

### 11.3 Target workflows

**`.github/workflows/ci.yml`** (`permissions: contents: read`; `concurrency: ci-${{ github.ref }}` with cancel-in-progress for PRs)

| Job | Runner | Steps |
|---|---|---|
| `changes` | ubuntu-latest (GitHub-hosted) | `dorny/paths-filter`: outputs `rust` (`crates/**`, `app/src-tauri/**`, `Cargo.*`), `web` (`app/**` excl. src-tauri), `ci` (`.github/**`) |
| `rust` | self-hosted Linux | webkit deps check; `cargo fmt --all --check`; `cargo update --workspace --locked`; `cargo clippy --workspace --all-targets --locked -- -D warnings`; `cargo nextest run --workspace` + doctests; `bun run tauri build --debug --no-bundle`. Dependencies from rust-cache; with `CI_CACHE_DIR` set, a persistent per-runner target dir (`.github/actions/persistent-cache`, capped by `CI_CACHE_MAX_GB`, default 14 GB; stale incremental/deps files go first) |
| `web` | self-hosted Linux | `bun install --frozen-lockfile`; `bun run lint`; `bun run typecheck`; `bun run test` |
| `desktop` | macos-latest, windows-latest (GitHub-hosted) | **Release tags `v*` and dispatch only.** macOS runs `cargo test` and builds the `.app` (7-day artifact); Windows runs `tauri build --no-bundle` |
| `deny` | ubuntu-latest (GitHub-hosted) | `cargo deny --all-features check` (prebuilt binary via `taiki-e/install-action`; no Docker needed) |
| `guards` | ubuntu-latest (GitHub-hosted) | actionlint (prebuilt binary; the runner runs in a container, so Docker actions cannot see the workspace); every `.changes/unreleased/*.yaml` fragment parses as YAML and has `kind`, `body`, and `time`, with `kind` one of the kinds in `.changie.yaml`, then `changie batch auto --dry-run` using the same `miniscruff/changie-action@v3` `version: latest` as Tag release; Changie fragment present unless the PR has the `no-changelog` label |
| `validate` | ubuntu-latest (GitHub-hosted), `if: always()` | fail if any needed job is `failure` or `cancelled` (skipped is fine); `desktop` is required on tags and dispatch |

**Runners.** Linux jobs run on the org's self-hosted runners: `runs-on: ${{ fromJSON(vars.LINUX_RUNNER_LABELS || '["self-hosted","Linux"]') }}`. The repository variable overrides the labels without a code change. The runners are shared, so `.github/actions/linux-tauri-deps` only **checks** the WebKitGTK headers there and fails with the `apt-get` command for a runner admin; it installs packages only on GitHub-hosted runners. Rust, Bun, Node 22 (`actions/setup-node`; the runner image ships an older Node), actionlint, and cargo-deny are installed per user by their setup actions, at pinned versions. `actions/checkout` cleans the workspace (`git clean -ffdx`) at the start of every job, so `target/` and `node_modules/` never leak between runs; Rust build caches come only from `Swatinem/rust-cache`.

**`nightly.yml`**: cron + dispatch. Linux jobs on the self-hosted runners; macOS and Windows builds on dispatch only. Runs the full CI with `cargo update` (no `--locked`) against the latest deps, plus `cargo deny`. It opens no issues. The status shows in the Actions tab.

**`tag-release.yml`**: `workflow_dispatch` on main.
1. Install Changie.
2. `changie batch auto`, then `changie merge`.
3. `scripts/stamp-release-version.sh <ver>`, which edits `[workspace.package] version` and runs `cargo update --workspace`.
4. Verify `--locked`.
5. Commit `Release vX.Y.Z` as `github-actions[bot]` and push the tag.

**`release.yml`**:
- Triggers: `push: tags: ['v*']`, `workflow_run` of "Tag release" (completed + success), and dispatch with a `tag` input. `concurrency: release`, no cancel.
- Jobs:
  1. `prepare`: resolve the tag, verify that `Cargo.toml` has the same version, create or reuse a **draft** release with notes from `.changes/<ver>.md`.
  2. `macos`: macos-latest, arm64.
     - Run `bun run tauri build --bundles app,dmg`.
     - Run `scripts/reseal-macos-app.sh` (ad-hoc, copied from harnesstap). The Developer ID path stays dormant until `APPLE_*` secrets exist (future).
     - `gh release upload --clobber`.
     - **Asset name.** The product name is "PR Nexus", so Tauri builds `PR Nexus.app` and `PR Nexus_<ver>_aarch64.dmg`. GitHub would turn the space into a dot, so the reseal and upload steps give the DMG a stable, space-free name: `PR-Nexus_<ver>_aarch64.dmg`. The bundle identifier `dev.pr-nexus` (data folder, database, keychain item), the crate and binary names, env vars and the repository keep the `pr-nexus` form. `app/src/brand-name.test.ts` checks that the dashed name appears nowhere else.
  3. `publish`: verify that the expected assets exist (`PR-Nexus_<ver>_aarch64.dmg`, plus `.app.tar.gz` and `.sig` once the updater lands), then `gh release edit --draft=false`, adding `--latest` only for the highest semver.

Release runbook (CONTRIBUTING.md):
1. Merge PRs with fragments.
2. Dispatch "Tag release".
3. Watch "Release".
4. Smoke-test the DMG on a clean user account: `gh release download` → first launch → add accounts (GitHub + two test Slack workspaces) → pick orgs → sync → install over the old version and confirm exactly one keychain prompt.

## 12. Milestones (each one is a mergeable PR series with acceptance criteria)

| # | Milestone | Acceptance criteria |
|---|---|---|
| **M0** | Bootstrap + CI | Workspace layout (§3) compiles. Tauri window shows "Hello". `ci.yml` is green with fmt/clippy/test/web/build-check on 3 OSes/deny/guards/validate. AGENTS.md, CONTRIBUTING.md, `.changie.yaml`, Dependabot, `rust-toolchain.toml`. The ruleset is documented. |
| **M1** | Release pipeline (unsigned) | `tag-release.yml` and `release.yml` produce a draft→published GitHub release `v0.1.0` with an ad-hoc-sealed arm64 DMG that launches on a clean Mac (via `gh release download`, or Open Anyway after a browser download; §9). Re-running the release is idempotent. |
| **M2** | Store | Migration 0001. Store actor (write thread + read pool) with WAL. Repository functions per table. Tests for migrations, enum round-trip, cascade deletes, the no-secret-column test, the `review_requests` constraints (one active row per (PR, workspace, channel); `close_reason` set iff closed), and `view_state` round-trip. |
| **M3** | Message builder | 12+ golden fixtures generated from the Python script pass byte for byte. Wire-escaping unit tests. |
| **M4** | CODEOWNERS + owner decision | The skill's `test_helpers.py` cases are ported and pass, and the Δ1–Δ4 tests pass. Readiness table (§7.1) implemented as a pure function with a test per row. `decide_owners` rules 1–9 tested with fixtures. |
| **M5** | Mapping | Empty mapping on first run. CSV import (replace, merge, dry-run diff, target-workspace picker for rows without a workspace; the skill's 5-column CSV accepted) and export (effective/user/imported, fixed header, sorted). Layer precedence and tombstone tests on placeholder fixtures. |
| **M6** | Wizard + GitHub sync | `ProviderRegistry` (§5.1) with `setup_steps` unit tests. Setup wizard shell (§8.3): one step per screen, progress indicator, Back/Next, `onboarding.state` persistence and resume (including re-validation of completed steps). Steps 1–4 and 7 (a single preselected provider card each, GitHub then Slack; Connect GitHub with gh token, PAT, device flow; orgs picker with personal-repos toggle; Done with first sync). Tracked-orgs picker also in Settings; empty state until orgs are picked. Search buckets scoped by `org:` qualifiers, client-side tracked-org filter, status and nodes refresh, polling scheduler, rate-limit pause. HTTP fixture tests via `wiremock`. Typed errors mapped (401, 403-SSO, 403-secondary, 404). |
| **M7** | List UI | Dark compact style (§8.2). Sidebar navigation with the sync-status footer and refresh button. Grouped, collapsible list with three-level tri-state selection (global, section, row) and no per-row action buttons. No header overflow button. Inline project rename by double-click. Minimal section `⋯` menu (auto-link rules, archive, delete). Floating bulk bar. Slack request indicator with link icon. Filter menu (Grouping, Ordering, Show, Filters with Reset), persisted per view in `view_state`. Search bar over project name, title, body, repo, and number. Keyboard shortcuts. vitest: tri-state derivation (none/partial/all) for section and global; parent toggle selects or deselects only visible children; a filter or search excludes hidden rows from parent toggles; checking a multi-project PR updates every section containing it; bulk count and planner input dedupe by `PrId`; hidden-selected count; inline rename (Enter saves, Esc cancels, empty or duplicate name rejected, Unassigned not editable); filter and search predicates; view-state restore. |
| **M8** | Projects | CRUD, rules with live preview, manual/rule/excluded semantics tested. Unassigned section. Manual links by drag and drop and from the project dialog (D21). Relink after every sync and rule change. Header counts (§8.2). Empty project sections. Window state and release context menu (§8.2 Desktop shell). |
| **M9** | Ownership inputs | Files (paginated, capped), CODEOWNERS lookup order, `rules/branches`, protection with 403→Unknown, reviews with onBehalfOf, team members cache. Detail view shows readiness, owners, and the rationale. |
| **M10** | Slack single request/bump | **Spike first** (throwaway branch, findings written into §7.11): create an app from the **Create your Slack app** link and prove the code exchange with its client secret plus PKCE. Keep the PKCE-only check: on an app with PKCE enabled, prove the exchange without a secret. Then confirm that `127.0.0.1` loopback redirects are accepted, read `team.id`/`authed_user.id` from the token response (or via `slack_read_user_profile`), confirm refresh behaviour, and snapshot `tools/list`; record the Markdown read-back result (§7.6; titles are now code spans). Then wizard steps 5 and 6 (connect workspaces one at a time; mapping import or skip) and the same flows in Settings. Slack onboarding for **any number of workspaces** through the Slack MCP server: the **Create your Slack app** link in wizard step 5 and Settings, which opens `https://api.slack.com/apps?new_app=1&manifest_json=…` prefilled with `assets/slack-app-manifest.json` and the configured redirect URI, plus its help text; client ID, optional client secret (keychain), and redirect URI settings (global, optional per-workspace override, no client ID committed or shipped); the manifest validated in CI against Slack's vendored JSON schema plus the structure and link tests (§13); browser OAuth with a loopback listener on the configured port, `state` check, 10-minute timeout (2 minutes originally; raised after the live test), port-in-use error; tokens and refresh in the keychain vault; per-workspace re-auth; Remove never revokes. `SlackMcpChatProvider` on `rmcp` with the tool mapping of §7.11, the pinned-schema check on connect, and the typed error mapping. Workspace-scoped channel cache and picker (`slack_list_user_channels`, `slack_search_channels`); mapping rows routed to the right workspace session. Archived refusal from the archive status. `review_requests` lifecycle: created on request; bump updates; closed on merge/close, dismiss, supersede, or archived channel. Discovery via the MCP search tools with `include_bots=true` (background with throttle and cooldown, plus before the preview) stores `source='discovered_via_search'`. The PR detail's contextual Request review / Bump request button. Preview modal with Request/Bump cards → refresh-before-write → `slack_send_message`; permalink parsed from the send result. Bump in thread with `reply_broadcast`. Request indicator deep link (`slack://` with https permalink fallback). Corrections saved as user rows. Optional GitHub team review request. Tested against `FakeChat`, MCP contract fixtures, and OAuth tests (§13), plus one manual run in a test channel. No client ID, workspace, or company name in code, fixtures, or docs. **Delivered in M10:** browser OAuth through rmcp (discovery, PKCE S256, static client ID, optional keychain secret, refresh, loopback on the configured redirect URI, `xdg-open` on Linux), `auth.test` identity, the spike result in §7.11; wizard step 5 and Settings → Slack (Connect, Cancel, connected workspaces, Remove); the request/bump lifecycle with the byte-exact message builder, `slack_send_message`, stored thread `ts` and permalink, bump in thread, and the Requested/Bumped indicator with elapsed time and ↗ link; the preview dialog from the PR detail, the `r` key, and the bulk bar with one PR selected, with targets from active requests and mapping rows plus manual channel ID entry. **Deferred to a later milestone:** the channel cache and picker, discovery via search, batch request/bump across several PRs, archived-channel refusal, per-workspace client override, correction rows, optional GitHub team review request, the `slack://` deep link (the https permalink is used), and the manual run in a test channel. |
| **M11** | Bulk | Single bulk action **Request / bump on Slack**. Per-channel grouping with request and bump sections per card, bulk bump grouping (§7.9), result report, retry failed. Planner unit tests for mixed cases (requested + never requested in one channel, 1/≤3/>3 roots, mixed workspaces, a closed request → new request). **Delivered in M11:** the bottom-bar button now works for any selection (one PR keeps the single preview; two or more open the bulk preview); the core planner `review::batch` (gate → owners → mapped channels → group by `(workspace, channel)`, bump per root up to `review.bulk_bump_max_threads` = 3, one remind above that with the old rows `superseded`, one request for never-requested PRs, per-card "One top-level request for all" switch, recent-bump warning); a preview with every message's exact text per channel card plus the skipped PRs and why; an optional "All to one channel" target that accepts a typed channel or DM ID (`C…`, `G…`, `D…`); refresh-before-write per card (a card whose plan changed since the preview is skipped with "Changed since the preview"); sequential sends spaced 1.1 s apart per channel, one wait-and-retry on `RateLimited` when Slack asks for 60 s or less, `send_attempts` under one `batch_id` (`bulk-<time>`), no rollback; the result table (PR, channel, outcome, detail, permalink) with **Retry failed**, which runs the gate again for the failed PRs only. **Deferred:** the toast after the dialog closes (the list indicators update in place), the optional GitHub team review request in bulk, and channel picking per PR inside the bulk preview (PRs without a mapped channel are skipped with a hint to request them alone or send all to one channel). |
| **M12** | Context panel | Threads for known messages, cache, user names, Mentions opt-in. **Delivered in M12:** the "Slack" panel beside the code owners in the PR detail (the dialog widens); roots from `review_requests` (active, then closed with the close reason) and `review_messages` (posted), newest first, deduplicated per `(channel, root)`; `slack_read_thread` with `limit` 50 and a "first 50 replies" note when Slack reports more; `chat_thread_cache` for 5 min with **Refresh** to bypass it; author names from `slack_read_user_profile`, cached per session and stored in the cached thread; per-message permalinks; Slack mrkdwn shown as plain text (never HTML); per-thread errors (signed out → "Reconnect in Settings → Slack", rate limited → retry time) never fail the panel, and the stale cached copy stays visible; a rejected token marks the workspace as needing sign-in. Settings → Slack → **Find mentions**: Off (default), Public channels (`slack_search_public`), or Public, private channels and DMs (`slack_search_public_and_private`); one search per signed-in workspace per click, phrase `"github.com/ORG/REPO/pull/N"`, `include_bots=true`, 20 results, newest first, messages PR Nexus already knows for the PR dropped. The read and search tools are not in the pinned-schema check (a change there only breaks the panel, never a send); emails in author fields are never kept. Demo mode returns a fake thread. |
| **M13** | Polish | Settings complete, log redaction test, "update available" banner (GitHub releases API with the user's token, manual DMG download), keychain re-prompt explainer, Settings → About → Re-run setup, the skipped-mapping hint, empty states. **Delivered in M13:** Settings as tabs (Accounts, Mappings, Review, Sync, About; arrow keys, Home and End move between tabs). Accounts holds the providers, the tracked orgs and Settings → Slack. Mappings lists every team with an Imported/Edited badge and a filter, edits a row inline (channel name or ID, workspace, Disabled) as a user row, adds a team, resets an edited row to the imported one, imports a CSV (merge or replace) with a dry-run diff (new, changed field by field, unchanged, and imported rows your edits still shadow) where **Apply** stays disabled until the same CSV, workspace and mode were previewed, and exports the effective, user or imported rows. Review and Sync edit the §7.12 keys with range checks in the backend (`save_preferences` validates every key before writing any; an empty ticket pattern restores the default); **Also post bumps to the channel** moved from Slack to Review. About shows the version, repository, database and log paths with Copy, the keychain explainer (one item; unsigned builds make macOS ask once after each update, choose Always Allow; a warning when tokens are in memory only), the unsigned-install note, **Check for updates** and **Re-run setup** (the wizard from step 1 with **Back to PR Nexus**; setup stays marked finished during a re-run). Logs: a daily file in the OS log folder, 7 kept, every line through `redact` (Authorization headers, OAuth `code`, `code_verifier`, `client_secret`, access and refresh tokens in JSON or query strings, `ghp_`/`github_pat_` and `xox?-` tokens become `[REDACTED]`), with unit tests. Update banner: on launch, `GET /repos/OWNER/REPO/releases/latest` with the user's GitHub token (never in demo mode, silent on failure), shown when the release is newer and not a draft or pre-release; it links the release page and copies `gh release download vX.Y.Z -R OWNER/REPO -p '*.dmg'`; dismissing hides that version only. The skipped-mapping hint shows above the list while no team is mapped and a workspace is connected, opens Settings → Mappings, and can be dismissed. The list shows loading and load-error states with **Try again**; an empty list says whether the view has no open PRs or the search and filters hide them, with **Clear search** and **Reset filters**. List polish against `docs/ui/list-view.jpg`: `N open PRs` beside the global checkbox, violet checkboxes, a focused-row accent, and the selection bar as a wide bar with `N selected`, **Request / bump on Slack** with the Slack mark, and **✕ Clear**. Keyboard and labels: the shortcuts above, `aria-current` on the focused row, row, list and selection-bar landmarks, a polite live count in the selection bar, and `aria-expanded` on the sync status. |

M0–M1 come first on purpose. Every later PR is then built, linted, and releasable from day one, which matters when coding agents produce most of the commits.

## 13. Testing strategy

- **core**: pure unit tests and golden files (messages, CODEOWNERS, decisions, mapping CSV). `insta` snapshots for `OwnerDecision` JSON. Property tests (`proptest`) for the CODEOWNERS matcher against a small reference implementation of gitignore-style matching. Unread, snooze and mute (`attention`) take an injected clock: a time snooze returns at the deadline and does not wake early, and an until-activity snooze wakes when any activity signal changes.
- **providers**: `wiremock` HTTP fixtures, recorded once from real responses and scrubbed of names, IDs, and tokens. Each GitHub fixture covers one shape: search page, PR fragment, 403 SSO, secondary rate limit.
- **Slack MCP contract tests**: recorded `initialize`, `tools/list`, and `tools/call` request/response pairs, replayed by `wiremock` on a fake Streamable HTTP endpoint. One fixture per shape:
  - send (top level, and in a thread with `reply_broadcast`), with permalink parsing;
  - the official result format (`slack-mcp-send-message.json`: JSON text with `message_context`; `slack-mcp-read-channel.json`: message blocks with escaped links and the "Sent using" attribution), an unreadable send result recovered from `slack_read_channel`, and one that ends as "sent, link unknown";
  - search hit, no hit, and a bot-posted hit;
  - `slack_search_channels` with an archived channel, and a `slack_list_user_channels` page;
  - `slack_read_thread`, `slack_read_user_profile`;
  - `isError` with `ratelimited`, `not_in_channel`, `missing_scope`;
  - 401 challenge, then refresh, then retry.
  Assertions check the exact tool arguments sent (`include_bots=true`, `reply_broadcast`, `thread_ts`, standard-Markdown `message`) and that the pinned schema rejects a `tools/list` with a renamed tool or a new required field. A scrubbing test fails if a fixture contains a real-looking client ID or team ID.
- **Slack OAuth tests**:
  - the discovery documents;
  - the authorize URL (PKCE S256, `state`, scopes, `redirect_uri` exactly as configured);
  - a callback with the wrong `state` is rejected;
  - token exchange with and without a client secret, and refresh; the secret is sent as `client_secret_post` only when configured and never appears in logs;
  - port-in-use error;
  - tokens land only in the (mock) keyring.
- **Slack app manifest** (runs in `cargo test`, so in CI, offline):
  - `assets/slack-app-manifest.json` validates against Slack's published JSON schema, vendored at `assets/schemas/slack-manifest.schema.1.0.0.json` from `slackapi/manifest-schema` (MIT), pinned to a tag (v0.6.0 includes `settings.is_mcp_enabled`, `oauth_config.pkce_enabled`, and `scopes.user_optional`), with the `jsonschema` crate (0.60);
  - a structure test checks that the name is `PR Nexus`; that `scopes.user` equals the scope list of §7.11 and `user_optional ⊆ user`; that there are no bot scopes and no bot user; that `is_mcp_enabled` is `true` and `pkce_enabled` is `false`; that `redirect_urls[0]` equals the `slack.mcp.redirect_uri` default; and that it contains no client ID, team ID, or company name;
  - a link test decodes the built URL, checks the `https://api.slack.com/apps?new_app=1&manifest_json=` prefix, round-trips the JSON, and checks the configured redirect URI replaced the default;
  - `apps.manifest.validate` needs an app configuration token, so it stays a manual pre-release step, not CI.
- **wizard**: core tests for `setup_steps` (order, only `ConnectChat` and `ChatMapping` skippable, kinds without a descriptor contribute no steps, v1 registers only GitHub and Slack) and for the resume logic (state round-trip, resume at the stored step, fall back to the first step whose re-validation fails). vitest: one step rendered at a time, Next disabled until the step's condition holds, Back disabled on step 1, Skip only on the Slack and mapping steps, steps 1 and 2 show only the GitHub and Slack card, preselected, Slack sign-in (custom redirect saved before connect, waiting state with Cancel, connected workspace name, Next enabled, cancel shows no error, errors inline, Remove), and adding a second Slack workspace.
- **review requests**: table-driven lifecycle tests in core: sync sees merged/closed → closed; dismiss → next action Request; new commits after approval → still Bump; reopened PR → Request; discovery hit on a closed root → ignored; `/pull/4` vs `/pull/42`; oldest root wins; thread replies count as bumps.
- **app**: command-level tests with `FakeVcs`/`FakeChat` and a temp DB. Frontend tests with vitest + Testing Library against a mocked `invoke`.
- **Manual pre-release checklist**: open **Create your Slack app**, confirm Slack shows the prefilled manifest (name, user scopes, redirect URL, MCP on), and run `apps.manifest.validate` on it; sign in to a test workspace through the Slack MCP server; request and bump in a private test channel; verify link rendering, Markdown-active characters in a title, thread plus channel broadcast, permalink, and that the row's ↗ opens the original message in the Slack app; run the pinned-schema check against the live server.
- There is no live-API test in CI.

## 14. Open questions: answered (A) and defaults chosen (D)

**Answered by the owner (2026-10-25)**
- **A1. No company names or data in the repo or spec.** GitHub orgs and Slack workspaces are chosen by the user in onboarding and Settings; nothing is hardcoded or defaulted. The team → channel mapping starts empty (no committed seed). Names stay out of code (§7.12).
- **A2. Multi-workspace Slack in v1 (N workspaces):** per-workspace OAuth grant and tokens in the keyring vault, `slack_workspace` on mapping rows, workspace-scoped channel cache and picker, `(workspace, channel)` grouping (§7.11).
- **A3. PR ↔ project is many-to-many** (§4.1, §8.1).
- **A4. GitHub BLOCKED with only reviews missing = Ready.** This is an intentional deviation from the skill (§7.1).
- **A5. No Apple Developer ID.** Unsigned/ad-hoc macOS builds. Gatekeeper workaround and one keychain re-prompt per update are documented (§9). Signing is optional future work (§11.2).

**Defaults chosen (change them by editing this spec)**
- **D1. GitHub auth:** the `gh` CLI token is the default, with PAT and then device flow as fallbacks. SSO errors show the authorization link.
- **D2. Readiness otherwise follows the skill:** `BEHIND`, pending CI, and failed CI block. Blocked cannot be overridden in v1.
- **D3. Ticket regex:** generic `([A-Z][A-Z0-9]+-\d+)` from branch and title. The user narrows it per project rule.
- **D4. "To review" filter ships in v1,** backed by the `review_requested` bucket. The Slack action is disabled for PRs you did not author, and they are skipped in bulk.
- **D5. Bulk bump with different threads:** one reply per thread (≤3 per channel), otherwise one top-level reminder. The preview can switch to a single top-level message.
- **D6. Requester suffix:** none by default (`review.requester = ""`), and never on reminders, as in the skill.
- **D7. GitHub team review request:** offered as a checkbox in the preview, off by default. It is the only GitHub write.
- **D8. The Slack MCP search tools discover requests posted outside the app** (`slack_search_public`, then `slack_search_public_and_private`, with `include_bots=true`; §7.4). Without the search scopes, only app-posted requests are known.
- **D9. CSV workspace:** the CSV may carry a `slack_workspace` column. Rows without one get the target workspace the user picks in the import dialog.
- **D10. In-app updates:** v1 had no auto-updater, only an "update available" notice and a manual install. Now:
  - **Check.** A few seconds after launch and every 6 h, the app asks the Tauri updater for `https://github.com/harnesstap/pr-nexus/releases/latest/download/latest.json` (Rust `in_app_update_check`; the webview still has no network access) and, in parallel, the GitHub releases API (`check_update`). Settings → App has **Check for updates**.
  - **Banner.** An accented bar across the top of the main pane: "PR Nexus vX.Y.Z is available", **What's new** (the release notes from `latest.json`, **Open release**, **Skip this version**), the primary button, and × (hidden until the next launch).
  - **Update & restart.** Packaged macOS, Windows and Linux AppImage builds download the platform artifact, check its minisign signature against the public key in `tauri.conf.json`, install it and restart (`install_app_update`, progress over an IPC channel: "Downloading vX.Y.Z… 48%" with a progress bar, then "Installing & restarting…"). On Windows the NSIS or MSI installer closes the app itself. A failure shows "Update failed: …" with **Retry** and **Open release**.
  - **Fallback.** Dev builds, deb and rpm installs (the package manager owns them), releases without `latest.json` (0.7.1 and older) and any updater error offer **Open release** instead; dev builds show how far they are behind `main` with the rebuild command.
  - **Release.** `release.yml` builds with `tauri.updater.conf.json` (`createUpdaterArtifacts: true`) and the `TAURI_SIGNING_PRIVATE_KEY` secret. macOS repacks and signs `PR-Nexus_<v>_aarch64.app.tar.gz` after the reseal; Linux signs the AppImages, Windows the setup.exe and MSI. The publish job checks every `.sig` (`scripts/check-release-assets.sh`), then writes `latest.json` (`scripts/render-updater-manifest.sh`: `darwin-aarch64`, `linux-x86_64`, `linux-aarch64`, `windows-x86_64`, plus `-app`, `-appimage`, `-nsis` and `-msi` variants) before the release becomes latest. Local and PR builds have no key and make no updater artifacts.
- **D11. Release assets per platform:** macOS Apple Silicon DMG; Linux x86_64 and arm64 AppImage, deb and rpm; Windows x64 NSIS setup.exe and MSI, plus `SHA256SUMS`. All are built on GitHub-hosted runners and smoke-launched before upload (Linux under xvfb, Windows by checking the process stays alive). Windows builds are unsigned (SmartScreen warns). The keyring uses the Secret Service on Linux and Credential Manager on Windows; without a Secret Service the keyring banner explains the missing backend instead of crashing.
- **D12. Bump interval:** a warning (not a block) below 24 h.
- **D13. No Slack drafts:** the in-app preview plus an explicit Send replaces the skill's draft-first flow.
- **D14. Review-request lifecycle:** a request is closed only by merge/close, explicit dismiss, being superseded by a new top-level message in the same channel, or an archived channel. Approvals and new commits do not close it, and there is no age expiry (§7.4).
- **D15. Discovery cadence:** background search at most once per PR per workspace every 24 h, ≤10 calls/min per workspace, plus a forced check before the preview (§7.4).
- **D16. List actions:** no per-row action buttons and no header overflow button; the bulk bar is the only list action, and the PR detail keeps a contextual button. Projects are renamed by double-clicking the title (§7.7, §8.2).
- **D21. Manual project links:** drag rows (or the selection) onto a sidebar project or a section header, or use the project dialog's Add pull request search. No per-row buttons and no extra bulk action (§8.1).
- **D22. Desktop shell:** first launch maximized, then the last window geometry is restored; no native context menu in release builds (§8.2).
- **D17. Selection:** three-level tri-state checkboxes over visible rows, keyed by `PrId` across sections, session-only (§8.2).
- **D18. Setup wizard:** separate screens, one step at a time, driven by the provider registry; GitHub and Slack are the only providers and the only ones shown (steps 1 and 2 keep a single preselected card so step numbering stays stable); no future provider appears in the UI; only the Slack connect and mapping steps are skippable; progress is persisted and resumable (§5.1, §8.3).
- **D19. Slack transport = the official Slack MCP server** (`https://mcp.slack.com/mcp`). PR Nexus is an `rmcp` client with OAuth 2.1 + PKCE and a loopback redirect. The client ID, client secret (keychain), and redirect URI are user configuration (global, or per workspace). Direct Web API with a per-workspace internal app is the documented fallback, not built in v1 (§7.11, §7.13).
- **D20. No default Slack client ID ships** in the app, the repo, fixtures, or docs. The client ID field starts empty. Users create their own app with the **Create your Slack app** link (a manifest committed at `assets/slack-app-manifest.json`), or paste the client ID of an MCP-enabled app their org already approved (§7.11).
