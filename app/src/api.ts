import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import type { PageDto, PageRequest } from "./list/paging";
import type { SidebarCollapse } from "./list/sidebarCollapse";
import type { SidebarView } from "./list/viewCatalog";
import type { StackPlace } from "./list/stack";

export type StepId = "choose_vcs" | "choose_chat" | "connect_vcs" | "choose_vcs_scope" | "connect_chat" | "chat_mapping" | "done";

export interface OnboardingState {
  step: StepId;
  completed: string[];
  mapping_skipped: boolean;
  slack_skipped: boolean;
  finished_at: string | null;
}

export interface SyncStatus {
  phase: string;
  message: string;
  synced_at: string | null;
  paused: boolean;
  /** Bumps only when a sync changed stored rows; re-read the list on a change (§6). */
  revision: number;
  /** Live updates from the notifications inbox (§6). */
  live?: LiveStatus;
  /** The lazy review-request sync of this session (§6). */
  reviews?: ReviewsStatus;
}

/** Review requests sync once To review opens, newest first (§6). */
export interface ReviewsStatus {
  state: "off" | "loading" | "ready" | "error";
  /** "Checking reviews… 20/100" while loading, else the last outcome. */
  message: string;
  /** Open review requests on GitHub, when known. */
  total: number | null;
  /** Open review requests stored locally. */
  loaded: number;
  /** How many of the newest the window reads. */
  window: number;
  /** The current GitHub-side filter's own window and total (§6), when one is on. */
  filtered?: FilteredReviews | null;
}

/** A filtered review query: "loaded of total" for the filter, not the bucket. */
export interface FilteredReviews {
  /** `remoteFilterKey` of the filter it answers. */
  key: string;
  state: "loading" | "ready" | "limited" | "error";
  message: string;
  total: number | null;
  loaded: number;
  window: number;
  /** While rate limited: when GitHub filtering resumes (RFC 3339). */
  retry_at: string | null;
}

/** The To review filters GitHub search can answer (§6); see `remoteReviewFilter`. */
export interface RemoteReviewFilter {
  orgs: string[];
  repos: string[];
  draft: boolean | null;
  review: "approved" | "changes_requested" | "required" | null;
  ci: "success" | "failure" | "pending" | null;
  /** Pending reviewer teams, `org/slug`. */
  teams: string[];
  /** Assignee logins, including `@me`. */
  assignees: string[];
  /** `no:assignee`. With assignees set, the remote query sends neither. */
  unassigned: boolean;
}

/** A GitHub pull-request query. `ok` is false when the sentence in `message` explains why it did not run. */
export interface GithubQueryResult {
  ok: boolean;
  message: string;
  ids: number[];
  total: number;
  openOnly: boolean;
}

export interface LiveStatus {
  /** `active`, `starting`, `off`, `unavailable`, or `demo`. */
  state: string;
  /** Last answered inbox poll. */
  checked_at: string | null;
  /** Why it is unavailable, or the last error. */
  detail: string | null;
}

/** The keychain state (§9). `waiting` usually means a system prompt is on screen. */
export type KeyringState = "ready" | "waiting" | "timed_out" | "denied" | "no_backend" | "error" | "disabled";

export interface KeyringStatus {
  state: KeyringState;
  /** Banner text; null when the keychain is ready. */
  message: string | null;
  /** Retry can help (timed out, denied, no keychain, error). */
  can_retry: boolean;
  /** Some tokens are only in memory, not in the keychain yet. */
  unsaved: boolean;
}

/** One profile: its own GitHub account, Slack workspaces, projects and activity. */
export interface ProfileDto {
  id: string;
  name: string;
  active: boolean;
  githubLogin: string | null;
  isDefault: boolean;
}

/** What an existing profile can share with a new one. */
export interface ReuseOptions {
  profile: string;
  githubLogin: string | null;
  slackTeams: { team: string; name: string }[];
  templates: number;
  projects: number;
  sendPolicy: boolean;
}

/** Items copied (never linked) from one profile into a new one. */
export interface ReuseItems {
  github: boolean;
  slackTeams: string[];
  templates: boolean;
  sendPolicy: boolean;
  projects: boolean;
}

export interface ReuseFrom {
  profile: string;
  items: ReuseItems;
}

export interface Bootstrap {
  /** Every profile, the active one flagged. Absent from older fixtures. */
  profiles?: ProfileDto[];
  onboarding: OnboardingState;
  resume_step: StepId;
  steps: StepId[];
  keyring: KeyringStatus;
  github_login: string | null;
  github_connected: boolean;
  tracked_orgs: string[];
  include_personal: boolean;
  org_choices: string[];
  orgs_needing_sso: string[];
  slack_client_id: string;
  slack_redirect_uri: string;
  slack_secret_saved: boolean;
  slack_workspaces: SlackWorkspace[];
  /** Mentions search in the PR detail's Slack panel (§7.10). */
  slack_mentions: MentionsScope;
  /** Bumps are also sent to the channel (Slack's reply_broadcast). */
  bump_broadcast: boolean;
  mapping_count: number;
  sync: SyncStatus;
  env_token: boolean;
  oauth_client_configured: boolean;
  gh_ready: boolean;
  gh_detail: string;
  /** False after setup: `gh_ready`/`gh_detail` were skipped; call `probeGh`. */
  gh_probed: boolean;
}

export interface GhStatus {
  gh_ready: boolean;
  gh_detail: string;
}

/** Settings → Review and Sync (§7.12). Intervals are seconds. */
export interface Preferences {
  review_requester: string;
  min_bump_interval_hours: number;
  bulk_bump_max_threads: number;
  bump_broadcast: boolean;
  blocked_review_required_is_ready: boolean;
  ticket_key_regex: string;
  focused_interval_s: number;
  unfocused_interval_s: number;
  keep_closed_days: number;
  live_updates: boolean;
  /** JIRA site, e.g. `https://acme-labs.atlassian.net`; turns bare keys into links. Empty: none. */
  jira_base_url: string;
  /** Desktop notifications (§8.5). New review threads stay off until turned on. */
  notify_enabled: boolean;
  notify_review_requested: boolean;
  notify_ci_red: boolean;
  notify_approved: boolean;
  notify_changes_requested: boolean;
  notify_comment: boolean;
  /** Hours after the last request or bump, with no review, before a bump is due. */
  bump_due_hours: number;
  /** Saturday and Sunday (UTC) do not count toward `bump_due_hours`. */
  bump_due_working_days: boolean;
  /** Hours before Review now. Separate from `bump_due_hours`. */
  review_sla_hours: number;
  /** When true, only weekday hours count toward `review_sla_hours`. */
  review_sla_working_days: boolean;
  /** Remaining review-wait hours when the request age turns amber. */
  review_request_warn_hours: number;
  /** Open pull requests in My PRs before a soft hint. Null means no cap. */
  my_prs_wip_limit: number | null;
  /** Extra GitHub logins treated as bots, one per entry. */
  bot_logins: string[];
}

/** One editable Slack review-request template (§7.6). */
export type TemplateKind = "single_request" | "batch_request" | "single_remind" | "batch_remind" | "item";

export interface MessageTemplate {
  kind: TemplateKind;
  text: string;
  default_text: string;
}

export interface MappingRow {
  github_org: string;
  team_slug: string;
  team_name: string;
  slack_workspace: string;
  /** Slack team (`T…`) that routes sends; empty until known (§7.11). */
  slack_team_id?: string;
  slack_channel_name: string;
  slack_channel_id: string;
}

export interface MappingEntry {
  row: MappingRow;
  /** `user`: edited in Settings or merged from a CSV; wins over `imported`. */
  source: "user" | "imported";
  disabled: boolean;
  has_imported: boolean;
}

export type ImportMode = "merge" | "replace";

/** A mapping CSV picked in the native file dialog and read by the backend. */
export interface MappingFile {
  path: string;
  name: string;
  csv: string;
}

export type ExportMode = "effective" | "user" | "imported";

export interface ImportPreview {
  added: MappingRow[];
  changed: { row: MappingRow; changes: { field: string; before: string; after: string }[] }[];
  unchanged: number;
  user_shadowed: MappingRow[];
}

export interface AppInfo {
  version: string;
  repository: string;
  db_path: string;
  log_dir: string;
  keyring_in_memory: boolean;
  os: string;
}

export interface UpdateInfo {
  /** `release`: a newer GitHub release; `dev`: a debug build behind `main`. */
  kind: "release" | "dev";
  /** Running version, or the short commit a dev build came from. */
  current: string;
  /** Newer version, or the short head of `main`. "Skip" stores this. */
  version: string;
  /** Release page, or the compare view for dev builds. */
  url: string;
  command: string;
  /** Dev only: commits on `main` this build lacks. */
  behind_by: number | null;
}

/**
 * What the in-app updater (Tauri, signed `latest.json` on GitHub Releases)
 * says. `unavailable`: this build cannot update in place or the check failed
 * (`reason`); the UI then offers the release page from `checkUpdate`.
 */
export interface InAppUpdate {
  status: "available" | "none" | "unavailable";
  current: string;
  version: string | null;
  notes: string | null;
  /** Release page for `version`. */
  url: string | null;
  reason: string | null;
}

/** Progress of "Update & restart". `total` is null when the size is unknown. */
export type UpdateProgress = { phase: "downloading"; downloaded: number; total: number | null } | { phase: "installing" };

/** `off` (default), `public` channels, or `all` (also private channels and DMs). */
export type MentionsScope = "off" | "public" | "all";

/** One message of a known thread, parent first (§7.10). */
export interface ContextMessage {
  ts: string;
  at: string | null;
  author: string;
  user_id: string | null;
  text: string;
  permalink: string | null;
  is_bot: boolean;
}

/** A review request PR Nexus posted in Slack for a pull request (Edit Slack request). */
export interface RequestMessage {
  /** Stored message ID, passed back to `editSlackRequest`. */
  id: number;
  /** Workspace team name, else its domain. */
  workspace: string;
  channel_id: string;
  channel_name: string;
  ts: string;
  /** The text as posted (or last edited), standard Markdown. */
  text: string;
  permalink: string | null;
  /** RFC 3339. */
  posted_at: string;
  /** Other pull requests the same message lists (a batch request). */
  other_prs: number;
  /** Why it cannot be edited right now (signed out, workspace off). */
  blocked: string | null;
}

/** A thread PR Nexus posted for this PR, with what Slack returned. */
export interface ContextThread {
  workspace: string;
  channel_id: string;
  channel_name: string;
  root_ts: string;
  permalink: string | null;
  status: "active" | "closed" | "posted";
  close_reason: string | null;
  requested_at: string | null;
  /** Stored with the request; shown even when Slack cannot be read. */
  last_bumped_at: string | null;
  bump_count: number;
  messages: ContextMessage[];
  has_more: boolean;
  fetched_at: string | null;
  from_cache: boolean;
  /** Could not read now; `messages` may still hold the cached copy. */
  error: string | null;
}

export interface SearchHit {
  channel_id: string;
  channel_name: string;
  ts: string;
  author: string | null;
  text: string;
  permalink: string | null;
  is_bot: boolean;
}

export interface MentionGroup {
  workspace: string;
  hits: SearchHit[];
  error: string | null;
}

/** A Slack workspace signed in through the Slack MCP server (§7.11). */
export interface SlackWorkspace {
  id: number;
  team_name: string;
  /** `acme` for acme.slack.com. */
  domain: string;
  user_name: string;
  /** The grant is saved and Slack has not rejected it. */
  signed_in: boolean;
  /** Was connected, but the token is gone or rejected: offer Reconnect. */
  needs_sign_in: boolean;
  /** Slack team (`T…`): the routing key (§7.11). */
  team_id: string;
  /** Off: the grant stays, but nothing searches, sends, bumps or reads here. */
  enabled: boolean;
  /** Scopes PR Nexus now asks for that this grant lacks; signing in again adds them. */
  scopes_missing?: string[];
  /** 0 is tried first. */
  priority: number;
  /**
   * Last grant check. Absent on older payloads: the row falls back to
   * `signed_in` and `needs_sign_in`.
   */
  check?: "connected" | "expired" | "missing" | "failed" | "unchecked";
  /** ISO time of that check. */
  checked_at?: string | null;
  /** Set when `check` is `failed`. Never a token. */
  check_error?: string;
}

export interface ReviewTarget {
  /** Domain; only a hint, since a pasted link can carry the org host. */
  workspace: string;
  /** Slack team (`T…`) when known; routes before the domain. */
  team_id?: string | null;
  /** Team name for display; empty when unknown. */
  workspace_name?: string;
  channel_id: string;
  channel_name: string;
}

export interface TargetChoice {
  target: ReviewTarget;
  teams: string[];
  /**
   * `previous`: an active request in a channel the teams are no longer mapped to.
   * `unresolved`: the mapping names a channel but has no ID yet; never preselected,
   * picking it searches Slack for the name.
   */
  source: "request" | "mapping" | "previous" | "unresolved";
}

/** A target picker search result (§7.11): a channel, or a member who gets a DM. */
/** A channel id to name, with the workspace that sees it. */
export interface ChannelRef {
  workspace: string;
  team_id?: string | null;
  channel_id: string;
}

export interface TargetMatch {
  target: ReviewTarget;
  kind: "channel" | "member";
}

/** A non-blocking warning about the PR itself, e.g. it is still a draft. */
export interface PrWarning {
  kind: "draft" | "checks" | "behind" | "pending";
  pr_id: number;
  number: number;
  message: string;
}

export interface ReviewPreview {
  target: ReviewTarget;
  action: "request" | "bump";
  text: string;
  warnings: string[];
  pr_warnings: PrWarning[];
  signed_in: boolean;
  bump_count: number;
  permalink: string | null;
  /** A bump is also sent to the channel. */
  broadcast: boolean;
}

export type SlackIndicator = NonNullable<ListRow["slack"]>;

export interface ChannelKey {
  workspace: string;
  channel_id: string;
}

/** Bulk request/bump (§7.9). `target` sends everything to one channel. */
export interface BulkRequest {
  pr_ids: number[];
  target: ReviewTarget | null;
  single_top_level: ChannelKey[];
  /** Name channels from the session cache only, so the first render is instant. */
  cached_names?: boolean;
  /** Team (`org/slug`) picked for a CODEOWNERS group. */
  group_choices?: GroupChoice[];
  /** Channel picked for a group, instead of or without a saved mapping. */
  group_channels?: GroupChannelChoice[];
  /** Groups left out of this send. */
  skipped_groups?: GroupRef[];
  /** Retarget a card that is not a CODEOWNERS group. The key is the channel it was routed to. */
  channel_moves?: ChannelMove[];
  /** Cards left out, by the channel they were routed to. */
  skipped_channels?: ChannelKey[];
  /** Appended to each message that includes the pull request. Blank notes are ignored. */
  notes?: { pr_id: number; text: string }[];
  /** Appended after a blank line to every message of the channel card it names. Blank notes are ignored. */
  channel_notes?: { workspace: string; channel_id: string; text: string }[];
  /** Include every PR whose only blocker is running checks (the batch dialog sets it). */
  include_pending?: boolean;
  /** With `include_pending`, PRs the user left out of the message. */
  exclude_pending?: number[];
  /** Mark draft PRs ready for review just before their messages are posted. */
  mark_ready?: boolean;
  /** PRs whose running checks the user chose to send past ("Send anyway"). Nothing else is let through. */
  allow_pending?: number[];
}

export interface GroupChannelChoice {
  pr_id: number;
  group_id: string;
  target: ReviewTarget;
}

export interface GroupRef {
  pr_id: number;
  group_id: string;
}

export interface ChannelMove {
  workspace: string;
  channel_id: string;
  target: ReviewTarget;
}

export interface GroupChoice {
  pr_id: number;
  group_id: string;
  team: string;
}

/** One CODEOWNERS line in a Slack preview, and the team this plan asks. */
export interface BulkGroup {
  pr_id: number;
  number: number;
  group_id: string;
  pattern: string;
  /** `org/slug`, in line order. */
  teams: string[];
  selected: string | null;
  /** The line has no channel yet, so it is a card the user can fill in and is not sent. */
  needs_channel?: boolean;
  /** Set when no team on the line has a Slack channel. Shown on that card. */
  hint: string | null;
  channel_id: string | null;
  workspace: string | null;
}

export interface BulkPr {
  pr_id: number;
  number: number;
  title: string;
  repo: string;
}

export interface BulkMessage {
  action: "request" | "bump" | "remind";
  prs: BulkPr[];
  text: string;
  permalink: string | null;
}

export interface BulkCard {
  target: ReviewTarget;
  messages: BulkMessage[];
  warnings: string[];
  signed_in: boolean;
  single_top_level: boolean;
  can_switch: boolean;
  fingerprint: string;
  /** E.g. "Channel changed since the last request": a new request here, not a bump. Absent in older fixtures. */
  notes?: string[];
}

export interface BulkPreview {
  cards: BulkCard[];
  /** `pending_checks` names the running checks when they are the only reason; the dialog offers "Send anyway". */
  skipped: { pr: BulkPr; detail: string; pending_checks?: string[] }[];
  /** Drafts and failing checks. Both are notes; the PR is still sent. */
  pr_warnings: PrWarning[];
  /** CODEOWNERS lines this plan covers, or explains with a hint. */
  groups?: BulkGroup[];
  /** With `cached_names`: a channel name may still change; preview again live before sending. */
  names_pending?: boolean;
  /** With `cached_names`: some owners came from the stored ownership cache; preview again live to confirm them. */
  owners_pending?: boolean;
}


export interface BulkOutcome {
  pr: BulkPr;
  target: ReviewTarget | null;
  outcome: "sent" | "skipped" | "failed";
  detail: string;
  permalink: string | null;
}

/** A pull request whose scheduled bump is due. The channel comes from the bulk preview. */
export interface DueBump {
  pr_id: number;
  number: number;
  title: string;
  repo: string;
  asked_at: string;
  quiet_hours: number;
  bump_count: number;
}

export interface BulkResult {
  batch_id: string;
  results: BulkOutcome[];
  indicators: { pr_id: number; indicator: SlackIndicator | null }[];
  /** Drafts this send took out of draft first. */
  marked_ready: number[];
}

export interface GithubSession {
  login: string;
  organizations: string[];
  organizations_needing_sso: string[];
}

export interface DevicePrompt {
  user_code: string;
  verification_uri: string;
  expires_in: number;
  interval: number;
}

/** A search-field pull request link: stored, fetched for the panel, or missing. */
export type PrLinkHit =
  | { status: "stored"; row: ListRow }
  | { status: "opened"; row: ListRow; overview: PrOverview }
  | { status: "missing"; message: string };

/** One check that did not pass, as the status rollup reported it. */
export interface FailingCheck {
  name: string;
  /** `failure`, `timed_out`, `cancelled`, or `action_required`. */
  conclusion: "failure" | "timed_out" | "cancelled" | "action_required";
  /** Log or details page. Absent when GitHub did not send one. */
  url?: string | null;
}

export interface ListRow {
  id: number;
  number: number;
  title: string;
  url: string;
  owner: string;
  repo: string;
  author_login: string;
  head_ref: string;
  /** Base branch. Omitted only by older fixtures; the list always sends it. */
  base_ref?: string;
  /** Set when this pull request is in a stack of two or more. */
  stack?: StackPlace | null;
  is_draft: boolean;
  state: string;
  checks: string;
  /**
   * Failing checks from the last status read: name, conclusion, and the
   * details URL. Absent until that read, which keeps the chip on "Fix CI".
   */
  failing_checks?: FailingCheck[] | null;
  review_decision: string | null;
  unresolved_threads: number;
  total_threads: number;
  involvement: number;
  updated_at: string;
  created_at: string;
  hidden: boolean;
  /** Starred by the user; pinned above the rest within the sort. */
  starred: boolean;
  /** New commits, comments, reviews, or CI since this detail was last opened. */
  unread: boolean;
  /** The unread dot is hidden and the row is left out of the unread count. */
  muted: boolean;
  /** Left out of the default list until the snooze ends. */
  snoozed: boolean;
  project_ids: number[];
  readiness: "ready" | "blocked" | "unknown";
  readiness_notes: string[];
  /** GitHub reports merge conflicts. */
  conflicts: boolean;
  /** GitHub's merge state, lower case. Absent on older list payloads. */
  merge_state?: string;
  /** Merge queue facts from the last status read. Absent until that read. */
  merge_queue?: MergeQueueInfo | null;
  /** At least one reviewer or team is requested on GitHub. */
  reviewers_requested: boolean;
  /** Who still has to review: users first, then teams, each by login. */
  pending_reviewers: PendingReviewer[];
  /** CODEOWNERS teams that own at least one changed file, as org/slug, drafts included. Empty until cached. */
  owner_teams?: string[];
  /** Users assigned on GitHub. Absent on older payloads. */
  assignees?: { login: string; name: string }[];
  slack: {
    requested_at: string;
    last_bumped_at: string | null;
    bump_count: number;
    workspace: string;
    /** Slack team (`T…`) the request lives in, when known. */
    team_id?: string | null;
    /** Team name of that workspace, else the domain. */
    workspace_name?: string;
    /** That workspace is turned off in Settings → Slack. */
    workspace_disabled?: boolean;
    channel_id: string;
    channel_name: string;
    permalink: string | null;
    root_ts: string;
    source: string;
  } | null;
  /**
   * Bot comments and reviews from the last time the detail was loaded.
   * Absent or 0 until then: the list sync does not fetch comment text.
   */
  bot_comments?: number;
  /**
   * When review was requested from the signed-in user. `exact` is false when
   * `at` is a fallback (ready for review, or when the pull request was opened).
   */
  review_wait?: ReviewWait | null;
  /**
   * Reviews dismissed and not given again, on the viewer's own open pull
   * requests (§7.15 "Ask to re-review"). Absent when there are none.
   */
  dismissed_reviews?: DismissedReview[];
}

/** A reviewer whose review was dismissed (for example by a new push) and who has not reviewed since. */
export interface DismissedReview {
  login: string;
  name: string | null;
  avatar_url: string | null;
  dismissed_at: string;
  /** `approved`, `changes_requested`, `commented`, or null when unknown. */
  previous_state: string | null;
  /** When the user asked this reviewer to re-review in Slack, after the dismissal. */
  asked_at: string | null;
}

/** The Slack member picked for a GitHub login in one workspace. */
export interface SlackPerson {
  github_login: string;
  team_id: string;
  member_id: string;
  display_name: string;
  workspace: string;
}

export interface RereviewSent {
  slack: SlackIndicator;
  person: SlackPerson;
}

/** A cached review-request time for the signed-in user. */
export interface ReviewWait {
  at: string;
  exact: boolean;
  basis: "request" | "ready" | "opened";
}

/** One pending review request on a list row. */
export interface PendingReviewer {
  kind: "user" | "team";
  /** User login, or `org/slug` for a team. */
  login: string;
  /** Display name or team name, when GitHub returned one. */
  name: string | null;
  /** Avatar URL with an explicit size; null falls back to initials. */
  avatar_url: string | null;
}

export interface ProjectDto {
  id: number;
  name: string;
  color: string;
  archived: boolean;
  description: string;
  sort_order: number;
  /** JIRA references in display order. */
  jira_links: JiraLinkDto[];
}

/** One JIRA reference on a project. */
export interface JiraLinkDto {
  id: number;
  /** `ACME-123`, or empty for a link without a key. */
  key: string;
  /** The link as entered, or empty for a bare key. */
  url: string;
  /** Where the chip opens; null for a bare key while no JIRA base URL is set. */
  href: string | null;
}

/** A link as the editor sends it: text to parse (a key or a URL). */
export interface JiraLinkInput {
  text: string;
}

export interface PrNoteDto {
  pr_id: number;
  /** Empty when there is no note. */
  note: string;
  updated_at: string | null;
}

export type RuleKind = "ticket_key_in_branch" | "branch_regex" | "label" | "repo" | "title_regex";

export interface ProjectRuleDto {
  id: number | null;
  project_id: number;
  kind: RuleKind;
  pattern: string;
  priority: number;
}

/** What one manual link replaced, so Undo can put it back (`before: null` = not linked). */
export interface ReplacedLinkDto {
  pr_id: number;
  before: "rule" | "excluded" | null;
  rule_id: number | null;
}

export interface LinkOutcomeDto {
  /** Rows that became manual links; PRs already linked by hand are not counted. */
  changed: number;
  undo: ReplacedLinkDto[];
}

export interface ProjectLinkDto {
  pr_id: number;
  source: "manual" | "rule" | "excluded";
  rule_id: number | null;
}

export interface TeamGap {
  team: string;
  reasons: string[];
}

export interface FileOwners {
  path: string;
  teams: string[];
}

export interface Explanation {
  tone: "good" | "warn" | "bad" | "info";
  text: string;
}

export type MergeMethod = "squash" | "merge" | "rebase";

export interface OverviewCheck {
  name: string;
  state: "passed" | "failed" | "pending" | "skipped";
  url: string | null;
  required: boolean;
}

/** A user or team; `login` is `org/slug` for a team. */
export interface Person {
  /** Bots are kept and marked, so a bot-authored PR still lists its author. */
  kind: "user" | "team" | "bot";
  login: string;
  name: string | null;
  avatar_url: string | null;
}

export interface OverviewReviewer extends Person {
  state: "approved" | "changes_requested" | "commented" | "pending" | "dismissed";
}

/** What the Branch card shows (`pr_nexus_core::branch::BranchState`). */
export type BranchState = "up_to_date" | "behind" | "update_required" | "conflicts" | "checking";

/** How Update branch brings the base in. */
export type UpdateMethod = "merge" | "rebase";

/** The Branch card: conflicts and how far behind the base the head is. */
export interface BranchStatus {
  state: BranchState;
  base_ref: string;
  head_ref: string;
  /** Null while unknown (not compared yet, or the compare failed). */
  behind_by: number | null;
  /** Commit authors on the head other than you; a rebase rewrites their commits too. */
  other_authors: string[];
  conflicts_url: string;
  head_sha: string;
}

export interface BranchUpdate {
  overview: PrOverview;
  branch: BranchStatus;
}

/** One pull request in a stack, bottom to top. */
export interface StackMemberDto {
  id: number;
  number: number;
  title: string;
  url: string;
  repo: string;
  base_ref: string;
  head_ref: string;
  state: string;
  is_draft: boolean;
  checks: string;
  review_decision: string | null;
  mergeable: "mergeable" | "conflicting" | "unknown";
  position: number;
  depth: number;
  blocking: boolean;
}

/** The stack containing one pull request. Null when it is not stacked. */
export interface PrStack {
  root_id: number;
  root_number: number;
  blocking_id: number;
  members: StackMemberDto[];
}

/** The detail panel's at-a-glance facts (§7.2), cached per PR. */
export interface PrOverview {
  state: "open" | "closed" | "merged";
  is_draft: boolean;
  base_ref: string;
  head_ref: string;
  /** Head and base tips and the head repository's owner; absent in old cached copies. */
  head_sha?: string;
  base_sha?: string;
  head_owner?: string;
  mergeable: "mergeable" | "conflicting" | "unknown";
  /** GitHub's mergeStateStatus, lower case. */
  merge_state: "clean" | "blocked" | "behind" | "dirty" | "unstable" | "has_hooks" | "draft" | "unknown";
  review_decision: "approved" | "changes_requested" | "review_required" | null;
  issue_comments: number;
  review_comments: number;
  checks: OverviewCheck[];
  checks_total: number;
  approvals: number;
  /** Null when the token cannot see the branch rules. */
  required_approvals: number | null;
  reviewers: OverviewReviewer[];
  /** Null for a deleted account. */
  author: Person | null;
  assignees: Person[];
  /** Authors of PR and review-thread comments, deduped. Bots are omitted. */
  commenters: Person[];
  /** Bot comments and reviews. Absent on overviews stored before this field. */
  bot_reviews?: BotReviews;
  viewer: {
    login: string;
    permission: "admin" | "maintain" | "write" | "triage" | "read" | null;
    can_merge_as_admin: boolean;
    can_enable_auto_merge: boolean;
    can_disable_auto_merge: boolean;
    /** Absent on overviews stored before the app asked GitHub. */
    can_close?: boolean | null;
  };
  merge_settings: { auto_merge_allowed: boolean; squash: boolean; merge: boolean; rebase: boolean };
  auto_merge: { method: MergeMethod; enabled_by: string | null; enabled_at: string | null } | null;
  /** Absent on overviews cached before the queue was read. */
  merge_queue?: MergeQueueInfo | null;
  fetched_at: string;
}

export interface BotReviewNote {
  login: string;
  kind: "issue" | "thread" | "review";
  snippet: string;
  url: string;
  unresolved: boolean;
  at: string;
}

export interface BotReviews {
  count: number;
  unresolved: number;
  latest_snippet: string | null;
  notes: BotReviewNote[];
}

/** Where a pull request sits in its base branch's merge queue. */
export interface MergeQueueInfo {
  required: boolean;
  phase: "queued" | "merging" | "failed" | "removed" | null;
  position: number | null;
  eta_seconds: number | null;
  reason: string | null;
}

/** What a bulk add to the merge queue did to one pull request. */
export type QueueOutcome = "added" | "skipped" | "failed";

export interface QueueReport {
  id: number;
  repo: string;
  number: number;
  title: string;
  outcome: QueueOutcome;
  message: string | null;
}

/** What happened to one pull request in a close. */
export type CloseOutcome = "closed" | "skipped" | "failed";

export interface CloseReport {
  id: number;
  repo: string;
  number: number;
  title: string;
  outcome: CloseOutcome;
  /** True when this close's comment is already on the pull request. */
  comment_posted: boolean;
  /** Why it was skipped or why it failed. Empty after a clean close. */
  message: string | null;
}

/** Why a batch approval leaves a pull request alone (§8.2 Approve pull requests). */
export type ApprovalSkipReason = "merged" | "closed" | "own_pr" | "already_approved" | "not_github" | "not_found";

/** One row of the approval confirmation, read fresh from GitHub. */
export interface ApprovalPreview {
  id: number;
  repo: string;
  number: number;
  title: string;
  action: "approve" | "skip";
  reason: ApprovalSkipReason | null;
  message: string | null;
  /** The head commit that will be approved. Empty when skipped. */
  head_sha: string;
  draft: boolean;
  /** You approved an older commit; this approves the new head. */
  approved_earlier: boolean;
}

export interface ApproveTarget {
  id: number;
  head_sha: string;
}

export type ApproveOutcome = "approved" | "skipped" | "failed";

export interface ApproveReport {
  id: number;
  repo: string;
  number: number;
  title: string;
  outcome: ApproveOutcome;
  reason: ApprovalSkipReason | null;
  /** Why it was skipped or failed. Empty after a clean approval. */
  message: string | null;
  draft: boolean;
}

/** One CODEOWNERS owner set on the changed files. */
export interface OwnerGroup {
  id: string;
  pattern: string;
  /** `org/slug`, in line order. */
  teams: string[];
  users: string[];
  /** An approval from any owner already covers this set. */
  satisfied: boolean;
}

/** Readiness, owners, and why for one PR (§6, §7.2). */
export interface PrDetail {
  id: number;
  readiness: "ready" | "blocked" | "unknown";
  readiness_notes: string[];
  head_sha: string;
  base_ref: string;
  codeowners_path: string | null;
  codeowners_error: string | null;
  codeowners_required: "true" | "false" | "unknown";
  code_owner_review_pending: boolean | null;
  mandatory_teams: string[];
  optional_teams: string[];
  approved_teams: string[];
  candidate_teams: string[];
  attribution_unknown: TeamGap[];
  requested_teams: string[];
  users_ignored: string[];
  /** Plain-language sentences for the Details expander, blockers first. */
  explanations: Explanation[];
  files: FileOwners[];
  /** Distinct CODEOWNERS lines on the changed files. Empty when the file did not load. */
  owner_groups: OwnerGroup[];
  files_truncated: boolean;
  rules_error: string | null;
  protection: string;
  from_cache: boolean;
}

/** Owners the review dialog can paint without calling GitHub. */
export interface StoredReviewTeams {
  teams: string[];
  owner_groups: OwnerGroup[];
  /** `session`, `cache`, or `requested`. */
  source: string;
}

/** Settings → Agents (MCP). */
export interface McpSettings {
  enabled: boolean;
  reads: boolean;
  local_writes: boolean;
  /** Agents propose Slack sends, drafts, schedules and cancelled schedules, reactions, canvases and message edits; you approve each one. */
  slack_sends: boolean;
  /** Search and read Slack in the workspaces listed in `slack_workspaces`. */
  slack_reads: boolean;
  slack_private_search: boolean;
  /** Team IDs (`T…`) agents may see. Empty: none. */
  slack_workspaces: string[];
  /** Qualified channel IDs (`<workspace>/C…`) where writes go out without approval. */
  slack_auto_send_channels: string[];
  /** approve_all: every write waits; automatic: every write goes out at once; allowlist: only `slack_auto_send_channels`. */
  slack_send_mode: SlackSendMode;
  /** Held writes are confirmed in the agent first when its client supports MCP elicitation. */
  slack_elicit: boolean;
  /** null: any free port, picked at each start. */
  port: number | null;
  /** Hostnames, optionally with a port, allowed besides 127.0.0.1, localhost and [::1]. */
  extra_allowed_hosts: string[];
  /** Tool names switched off. Empty: every tool that defaults on stays on. */
  disabled_tools: string[];
  /**
   * Kept for settings saved before every Slack send tool defaulted on. It no
   * longer changes anything: a tool is off only when in `disabled_tools`.
   */
  enabled_slack_send_tools: string[];
}

/** A capability in Settings → Agents → What agents may do. */
export type McpCapability = "reads" | "local_writes" | "slack_reads" | "slack_private_search" | "slack_sends";

/** One MCP tool, from the server registry (`mcp_tools`). */
export interface McpToolInfo {
  name: string;
  /** First sentence of the agent-facing description. */
  description: string;
  category: McpCapability;
  /**
   * True for every tool, Slack send tools included: a tool added in a later
   * release is on for existing installs too, and is off only when the user
   * switches it off (`disabled_tools`).
   */
  defaults_on: boolean;
}

export type SlackSendMode = "approve_all" | "automatic" | "allowlist";

export type SlackProposalStatus = "pending" | "sent" | "failed" | "rejected";

/** Why a proposal waited for approval. */
export type SlackProposalHeld =
  | { reason: "approve_all" }
  | { reason: "not_listed" }
  | { reason: "no_channel" }
  | { reason: "read_other_workspace"; workspaces: string[] };

/** One Slack write an agent proposed. */
export interface SlackProposal {
  id: number;
  created_at: string;
  client: string | null;
  tool: string;
  workspace: unknown;
  /** Qualified channel ID; `null` for a write with no channel (a canvas). */
  channel_id: string | null;
  arguments: Record<string, unknown>;
  status: SlackProposalStatus;
  held: SlackProposalHeld | null;
  auto_sent: boolean;
  result: unknown;
  error: unknown;
  decided_at: string | null;
  /** Client that confirmed or declined it through MCP elicitation. */
  decided_in?: string | null;
  /** Why the agent-side confirmation fell back to approval here. */
  unanswered?: string | null;
}

export interface McpStatus {
  state: "off" | "running" | "error";
  url: string | null;
  port: number | null;
  error: string | null;
}

export interface McpView {
  settings: McpSettings;
  status: McpStatus;
  /** `pnx_••••…abcd`, null until the token exists. */
  token_masked: string | null;
}

export type McpClientId = "claude-desktop" | "claude-code" | "cursor" | "vscode" | "codex" | "opencode";

/** Whether a client's config file has the pr-nexus entry, and whether it matches the port and token. */
export interface McpClientState {
  client: McpClientId;
  status: "not_added" | "added" | "outdated" | "unreadable";
  path: string;
  /** `path` with the home folder as `~`, for the help text. */
  display_path: string;
  exists: boolean;
}

export type McpOutcome = "allowed" | "denied" | "error";

/** One agent tool call in Settings → Agents → Activity. Never holds argument text. */
export interface McpActivityEntry {
  id: number;
  at: string;
  /** `clientInfo.name` the agent sent; empty when none. */
  client: string;
  tool: string;
  capability: string;
  outcome: McpOutcome;
  /** "starred acme/api#482". */
  summary: string;
  error: string | null;
  /** The Slack message a successful Slack write touched; absent on older rows. */
  link?: string | null;
}

/** Emitted after an agent changed local data, so the list reloads at once. */
export const DATA_CHANGED_EVENT = "pr-nexus://data-changed";

/** A tray menu item or a notification click. `pr_id` is set for a single pull request. */
export const OPEN_EVENT = "pr-nexus://open";

/** The Stats view's periods, in days. */
export type StatsPeriod = 7 | 30 | 90;

export interface StatsFilter {
  repo?: string | null;
  org?: string | null;
}

/** Who was asked: a GitHub user or team (`org/slug`), or a Slack channel. */
export type RequestTarget = { kind: "user"; name: string } | { kind: "team"; name: string } | { kind: "slack_channel"; name: string };

export interface DurationSummary {
  count: number;
  median_secs: number | null;
  average_secs: number | null;
}

export interface ReviewerStat {
  target: RequestTarget;
  requests: number;
  responded: number;
  /** 0..=1 */
  response_rate: number;
  median_response_secs: number | null;
}

export interface ReviewStats {
  period_days: number;
  since: string;
  opened: number;
  merged: number;
  waiting: number;
  reminders: number;
  first_review: DurationSummary;
  slack_to_first_review: DurationSummary;
  reviewers: ReviewerStat[];
  repos: string[];
}

export interface ReviewStatsView {
  stats: ReviewStats;
  fetched_at: string;
  /** The fetch stopped early (rate budget or size cap). */
  partial: boolean;
}

/** The view on screen. `pr_ids` are local ids, first visible first. */
export interface SyncHint {
  view_key: string;
  query: string;
  pr_ids: number[];
}

export interface Api {
  bootstrap(): Promise<Bootstrap>;
  /** Never waits on the keychain; poll it while the state is `waiting` or `timed_out`. */
  keyringStatus(): Promise<KeyringStatus>;
  /** Ask the keychain again and save what is only in memory. Returns before the answer. */
  keyringRetry(): Promise<KeyringStatus>;
  saveProviders(vcs: string, chat: string): Promise<void>;
  saveOnboarding(state: OnboardingState): Promise<void>;
  connectGithub(mode: "gh_cli" | "pat" | "gh_user", pat?: string, login?: string): Promise<GithubSession>;
  /** Removes this profile's GitHub accounts, their tokens and cached pull requests. */
  disconnectGithub(): Promise<void>;
  /** Profiles; absent in fakes that do not show them. */
  listProfiles?(): Promise<ProfileDto[]>;
  /** Makes `id` active; cancels the running sync. Resolves to the new list. */
  switchProfile?(id: string): Promise<ProfileDto[]>;
  profileReuseOptions?(id: string): Promise<ReuseOptions>;
  /** Creates the profile from copies of `reuse` and makes it active. */
  createProfile?(name: string, reuse: ReuseFrom[]): Promise<ProfileDto>;
  renameProfile?(id: string, name: string): Promise<ProfileDto[]>;
  /** Also removes the profile's keychain secrets. */
  deleteProfile?(id: string): Promise<ProfileDto[]>;
  /** github.com accounts `gh` is signed in to, the active one first. */
  ghAccounts?(): Promise<string[]>;
  startDevice(): Promise<DevicePrompt>;
  pollDevice(): Promise<{ status: "pending" | "connected"; login: string | null }>;
  saveOrgs(orgs: string[], includePersonal: boolean): Promise<void>;
  saveSlack(clientId: string, clientSecret: string, redirectUri: string): Promise<void>;
  slackManifestUrl(redirectUri: string): Promise<string>;
  /** Settings → Slack → Message templates. Absent in fakes that do not show them. */
  messageTemplates?(): Promise<MessageTemplate[]>;
  /** Validates and saves; `null` resets to the default. Rejects with the validation error. */
  saveMessageTemplate?(kind: TemplateKind, text: string | null): Promise<void>;
  /** The message `text` produces for a sample PR, rendered by the backend builder. */
  previewMessageTemplate?(kind: TemplateKind, text: string): Promise<string>;
  /**
   * Stored workspaces. `validate: false` returns at once and does not call Slack.
   * Omitted, the list waits on the grant check (Settings and startup).
   */
  slackWorkspaces(validate?: boolean): Promise<SlackWorkspace[]>;
  /** Opens the system browser and resolves after the redirect, a timeout, or cancel. */
  slackConnect(): Promise<SlackWorkspace>;
  slackCancelConnect(): Promise<void>;
  slackRemoveWorkspace(id: number): Promise<void>;
  /** Turn a workspace on or off for routing; returns the list in priority order. */
  slackSetWorkspaceEnabled(teamId: string, enabled: boolean): Promise<SlackWorkspace[]>;
  /** Save the routing priority, first to last; returns the list. */
  slackSetWorkspaceOrder(teamIds: string[]): Promise<SlackWorkspace[]>;
  /**
   * Re-run the Slack grant check for every workspace, or one account.
   * Absent in fakes that do not refresh.
   */
  slackRefreshWorkspaces?(accountId?: number): Promise<SlackWorkspace[]>;
  reviewTargets(prId: number, teams: string[], cachedNames?: boolean): Promise<TargetChoice[]>;
  reviewPreview(prId: number, target: ReviewTarget, cachedNames?: boolean): Promise<ReviewPreview>;
  /** `#term` channels, `@term` members, a bare term both; scoped to one workspace. */
  /** Searches every enabled workspace in priority order; merged and labeled. */
  searchSlackTargets(query: string): Promise<TargetMatch[]>;
  /** Current Slack name of each channel id, in order; null when Slack can't say. Read-only. */
  slackChannelNames(channels: ChannelRef[]): Promise<(string | null)[]>;
  /**
   * `note` is appended after a blank line; see `withNote`. `action` is what the
   * preview showed: the send refuses (`conflict`) when the plan no longer matches.
   * Running checks refuse with kind `checks_pending`; `allowPending` is the
   * "Send anyway" click and lets only that through.
   */
  sendReview(prId: number, target: ReviewTarget, teams: string[], note?: string, action?: string, markReady?: boolean, allowPending?: boolean): Promise<SlackIndicator>;
  /** DMs `target` (a Slack member) asking `login` to re-review; remembers the member for that login (§7.15). */
  sendRereviewDm(prId: number, login: string, target: ReviewTarget, text: string): Promise<RereviewSent>;
  /** Slack members saved for a GitHub login, newest first. */
  slackPeople(login: string): Promise<SlackPerson[]>;
  forgetSlackPerson(login: string, teamId: string): Promise<void>;
  bulkPreview(request: BulkRequest): Promise<BulkPreview>;
  sendBulk(request: BulkRequest, fingerprints: string[]): Promise<BulkResult>;
  /** Pull requests whose bump is due. Does not post. */
  dueBumps?(): Promise<DueBump[]>;
  /** Hide one due bump for 24 hours. Does not post. */
  snoozeBump?(prId: number): Promise<DueBump[]>;
  /** Hide one due bump until a newer request or bump. Does not post. */
  skipBump?(prId: number): Promise<DueBump[]>;
  importMapping(csv: string, workspace: string): Promise<{ rows: number }>;
  /** Native open dialog filtered to .csv (with All files); null when cancelled. */
  pickMappingFile(): Promise<MappingFile | null>;
  finish(): Promise<SyncStatus>;
  /** `hint` is the view on screen, so that sync reads those pull requests first. */
  syncNow(hint?: SyncHint): Promise<SyncStatus>;
  syncStatus(): Promise<SyncStatus>;
  /** Re-read every open pull request instead of only what changed (§6). */
  fullResync(hint?: SyncHint): Promise<SyncStatus>;
  /** Remembers the view on screen for a scheduled sync. */
  setSyncHint?(hint: SyncHint): Promise<void>;
  /** Starts the review-request sync of this session; returns at once (§6). */
  activateReviews?(): Promise<SyncStatus>;
  /** Reads the next window of review requests in the background. */
  loadMoreReviews?(): Promise<SyncStatus>;
  /** Searches GitHub for review requests matching `terms`; resolves when stored. */
  searchReviews?(terms: string): Promise<SyncStatus>;
  /** Searches GitHub for review requests matching a filter (`more` widens its window); resolves when stored. */
  filterReviews?(filter: RemoteReviewFilter, more: boolean): Promise<SyncStatus>;
  /**
   * Runs a GitHub pull-request query. `offsetMinutes` is the user's zone,
   * minutes east of UTC. A rejected query resolves with `ok: false`.
   */
  searchGithubQuery?(query: string, repos: string[], offsetMinutes: number, limit: number): Promise<GithubQueryResult>;
  /** One slice of the list with counts over every match (§8.2). */
  listPage(request: PageRequest): Promise<PageDto>;
  /** Rows by id in the order asked; unknown ids are skipped. */
  rowsById(ids: number[]): Promise<ListRow[]>;
  /** Open PRs matching `query` that the project does not link yet. */
  linkCandidates(projectId: number, query: string, limit: number): Promise<ListRow[]>;
  /** Whether the gh CLI has a token (wizard GitHub step). */
  probeGh(): Promise<GhStatus>;
  listProjects(): Promise<ProjectDto[]>;
  createProject(name: string): Promise<ProjectDto>;
  /** Creates a project and links the PRs by hand in one transaction. */
  createProjectWithPrs(name: string, prIds: number[]): Promise<ProjectDto>;
  renameProject(id: number, name: string): Promise<void>;
  archiveProject(id: number, archived: boolean): Promise<void>;
  deleteProject(id: number): Promise<void>;
  setProjectColor(id: number, color: string): Promise<ProjectDto>;
  /** Multi-line description; blank clears it. */
  setProjectDescription(projectId: number, description: string): Promise<ProjectDto>;
  addJiraLink(projectId: number, link: JiraLinkInput): Promise<JiraLinkDto>;
  removeJiraLink(linkId: number): Promise<void>;
  /** Replaces every link in order: adds, removes and reorders at once. */
  setJiraLinks(projectId: number, links: JiraLinkInput[]): Promise<JiraLinkDto[]>;
  prNote(prId: number): Promise<PrNoteDto>;
  /** Saves the note; blank deletes it. */
  setPrNote(prId: number, note: string): Promise<PrNoteDto>;
  /** Idempotent; resolves to the new state. */
  setPrStarred(prId: number, starred: boolean): Promise<boolean>;
  /** Records current activity as seen for these pull requests. */
  markPrsRead(ids: number[]): Promise<void>;
  /** `day`, `week`, `activity`, or `off`. */
  setPrsSnooze(ids: number[], choice: "day" | "week" | "activity" | "off"): Promise<void>;
  /** Hides unread until unmuted. */
  setPrsMuted(ids: number[], muted: boolean): Promise<void>;
  listProjectRules(projectId: number): Promise<ProjectRuleDto[]>;
  saveProjectRule(rule: ProjectRuleDto): Promise<ProjectRuleDto>;
  deleteProjectRule(id: number): Promise<void>;
  previewRule(kind: RuleKind, pattern: string): Promise<number>;
  listProjectLinks(projectId: number): Promise<ProjectLinkDto[]>;
  /** All or nothing; the outcome carries what Undo needs. */
  linkPrs(projectId: number, prIds: number[]): Promise<LinkOutcomeDto>;
  /** Reverts a `linkPrs` outcome; rows changed since then are left alone. */
  undoLinkPrs(projectId: number, undo: ReplacedLinkDto[]): Promise<number>;
  unlinkPr(projectId: number, prId: number): Promise<void>;
  restorePr(projectId: number, prId: number): Promise<void>;
  loadViewState(viewKey: string): Promise<string | null>;
  saveViewState(viewKey: string, stateJson: string): Promise<void>;
  /** Saved sidebar views. Missing means the three defaults, kept in memory. */
  listSidebarViews?(): Promise<SidebarView[]>;
  /** Stores the catalog and returns it repaired (built-ins restored, names unique). */
  saveSidebarViews?(views: SidebarView[]): Promise<SidebarView[]>;
  /** Which sidebar sections and parent views are collapsed. Missing means all open. */
  sidebarCollapse?(): Promise<SidebarCollapse>;
  saveSidebarCollapse?(collapse: SidebarCollapse): Promise<SidebarCollapse>;
  openExternal(url: string): Promise<void>;
  prDetail(id: number): Promise<PrDetail>;
  /** Stored owners for the review dialog. Never calls GitHub. Absent in fakes that still use `prDetail`. */
  reviewTeams?(id: number): Promise<StoredReviewTeams>;
  /** Live owner resolution after the dialog's first paint. Absent in fakes that do not refresh owners. */
  reviewOwners?(id: number): Promise<PrDetail>;
  /** The detail panel's cards. `refresh: false` reads only the cache (null when empty). */
  prOverview(id: number, refresh: boolean): Promise<PrOverview | null>;
  /**
   * A pull request URL from the search field. Stored rows come back as they are.
   * Anything else is read for the panel and is not written into the list.
   */
  lookupPullRequest?(owner: string, name: string, number: number): Promise<PrLinkHit>;
  /** The stack this pull request belongs to, from stored refs. Null when it is not stacked. */
  prStack?(id: number): Promise<PrStack | null>;
  /** Turns auto-merge on with `method`, or off with null; returns the fresh overview. */
  setAutoMerge(id: number, method: MergeMethod | null): Promise<PrOverview>;
  /** Converts to a draft (`true`) or marks ready for review (`false`); returns the fresh overview. */
  setPrDraft(id: number, draft: boolean): Promise<PrOverview>;
  /** Merges now with `method`; irreversible, so the UI confirms first. Returns the fresh overview. */
  mergePr(id: number, method: MergeMethod): Promise<PrOverview>;
  /** Adds one pull request to the merge queue. The UI confirms first. */
  enqueuePullRequest(id: number): Promise<PrOverview>;
  /** Removes one pull request from the merge queue. The UI confirms first. */
  dequeuePullRequest(id: number): Promise<PrOverview>;
  /**
   * Adds each pull request whose base branch requires a merge queue.
   * Ineligible ones are skipped. The UI confirms first.
   */
  enqueuePullRequests(ids: number[]): Promise<QueueReport[]>;
  /**
   * Closes these pull requests. A non-empty comment is posted on each open
   * one first. The branch stays. One failure does not stop the others.
   */
  closePullRequests(ids: number[], comment: string): Promise<CloseReport[]>;
  /** Which of `ids` would be approved, read fresh from GitHub. Sends nothing. */
  previewApprovals(ids: number[]): Promise<ApprovalPreview[]>;
  /** Approves each target's previewed head commit; `comment` is the review body when not blank. */
  approvePullRequests(targets: ApproveTarget[], comment: string): Promise<ApproveReport[]>;
  /** The Branch card; `refresh: false` reuses the cached overview. */
  prBranchStatus(id: number, refresh: boolean): Promise<BranchStatus>;
  /** Brings the base into the branch; the caller confirms a rebase first. */
  updatePrBranch(id: number, method: UpdateMethod): Promise<BranchUpdate>;
  prSlackContext(prId: number, refresh: boolean): Promise<ContextThread[]>;
  /** Review requests PR Nexus posted for `prId`, newest first. Reads only the local store. */
  slackRequestMessages(prId: number): Promise<RequestMessage[]>;
  /** Replaces the posted text in Slack (`chat.update`) and stores it. Slack marks it "(edited)". */
  editSlackRequest(messageId: number, text: string): Promise<RequestMessage>;
  prSlackMentions(prId: number): Promise<MentionGroup[]>;
  saveSlackMentions(scope: MentionsScope): Promise<void>;
  loadPreferences(): Promise<Preferences>;
  savePreferences(prefs: Preferences): Promise<Preferences>;
  listMappings(): Promise<MappingEntry[]>;
  saveMapping(row: MappingRow, disabled: boolean): Promise<void>;
  resetMapping(org: string, slug: string): Promise<boolean>;
  previewMappingImport(csv: string, workspace: string, mode: ImportMode): Promise<ImportPreview>;
  applyMappingImport(csv: string, workspace: string, mode: ImportMode): Promise<{ rows: number }>;
  exportMapping(mode: ExportMode): Promise<string>;
  /**
   * Saves an exported mapping CSV: the native save dialog in the desktop app
   * (null when cancelled), a browser download in a plain browser. Resolves to
   * where it was saved (a path, or the file name for a download).
   */
  saveMappingFile(csv: string, fileName: string): Promise<string | null>;
  appInfo(): Promise<AppInfo>;
  /** Latest GitHub release when it is newer than this build; null otherwise. */
  checkUpdate(): Promise<UpdateInfo | null>;
  /** Signed in-app update for this platform. Never rejects for a failed check. */
  inAppUpdateCheck?(): Promise<InAppUpdate>;
  /**
   * Download the update the last check found, install it and restart the app.
   * Resolves only if the app did not restart; rejects with the failure.
   */
  installUpdate?(onProgress: (progress: UpdateProgress) => void): Promise<void>;
  mcpSettings(): Promise<McpView>;
  /** Tools the Agents tab lists, from the server registry. */
  mcpTools(): Promise<McpToolInfo[]>;
  /** Saves and starts, stops or moves the local MCP server. */
  saveMcpSettings(settings: McpSettings): Promise<McpView>;
  /** The full bearer token, for copying. Created on first use. */
  mcpToken(): Promise<string>;
  regenerateMcpToken(): Promise<McpView>;
  /** Per client: config path and whether pr-nexus is in it. Fails while the server is off. */
  mcpClientStates(): Promise<McpClientState[]>;
  /** Adds or updates pr-nexus in one client's config; the token stays in Rust. */
  mcpAddToClient(client: McpClientId): Promise<McpClientState>;
  /** Opens the client's config file, or its folder when the file is missing. */
  mcpOpenClientConfig(client: McpClientId): Promise<void>;
  /** Newest first, at most 200; `outcome` narrows to one kind. */
  mcpActivity(outcome?: McpOutcome): Promise<McpActivityEntry[]>;
  /** Empties the Activity log; resolves to how many rows went. */
  clearMcpActivity(): Promise<number>;
  /** Review stats of the user's own PRs over `days` (7, 30 or 90); fetches only when stale or `refresh`. */
  reviewStats(days: StatsPeriod, filter: StatsFilter, refresh: boolean): Promise<ReviewStatsView>;
  /** Slack writes agents proposed this run, newest first. */
  mcpSlackProposals(): Promise<SlackProposal[]>;
  /** Approve (send now) or reject one pending proposal. */
  decideMcpSlackProposal(id: number, approve: boolean): Promise<SlackProposal>;
  /** Calls `onChange` after an agent write; returns the unsubscribe. Absent in fakes without a backend. */
  onDataChanged?(onChange: () => void): () => void;
  /** `granted`, `denied` or `prompt`. Absent in fakes that never ask. */
  notificationPermission?(): Promise<string>;
  /** Asks the operating system, when it still can. A denial is not an error. */
  requestNotificationPermission?(): Promise<string>;
  /** A notification or tray click. The payload is whatever the shell sent. */
  onOpenRequest?(onOpen: (payload: unknown) => void): () => void;
}

export const tauriApi: Api = {
  bootstrap: () => invoke("bootstrap"),
  keyringStatus: () => invoke("keyring_status"),
  keyringRetry: () => invoke("keyring_retry"),
  saveProviders: (vcs, chat) => invoke("save_providers", { vcs, chat }),
  saveOnboarding: (state) => invoke("save_onboarding", { patch: state }),
  connectGithub: (mode, pat, login) => invoke("connect_github", { mode, pat, login }),
  disconnectGithub: () => invoke("disconnect_github"),
  listProfiles: () => invoke("list_profiles"),
  switchProfile: (id) => invoke("switch_profile", { id }),
  profileReuseOptions: (id) => invoke("profile_reuse_options", { id }),
  createProfile: (name, reuse) => invoke("create_profile", { name, reuse }),
  renameProfile: (id, name) => invoke("rename_profile", { id, name }),
  deleteProfile: (id) => invoke("delete_profile", { id }),
  ghAccounts: () => invoke("gh_accounts"),
  startDevice: () => invoke("start_device_flow"),
  pollDevice: () => invoke("poll_device_flow"),
  saveOrgs: (orgs, includePersonal) => invoke("save_orgs", { orgs, includePersonal }),
  saveSlack: (clientId, clientSecret, redirectUri) =>
    invoke("save_slack_settings", {
      clientId,
      clientSecret: clientSecret || null,
      redirectUri,
    }),
  slackManifestUrl: (redirectUri) => invoke("slack_manifest_url", { redirectUri }),
  messageTemplates: () => invoke("load_message_templates"),
  saveMessageTemplate: (kind, text) => invoke("save_message_template", { kind, text }),
  previewMessageTemplate: (kind, text) => invoke("preview_message_template", { kind, text }),
  slackWorkspaces: (validate) => invoke("slack_workspaces", validate === undefined ? {} : { validate }),
  slackConnect: () => invoke("slack_connect"),
  slackCancelConnect: () => invoke("slack_cancel_connect"),
  slackRemoveWorkspace: (id) => invoke("slack_remove_workspace", { id }),
  slackSetWorkspaceEnabled: (teamId, enabled) => invoke("slack_set_workspace_enabled", { teamId, enabled }),
  slackSetWorkspaceOrder: (teamIds) => invoke("slack_set_workspace_order", { teamIds }),
  slackRefreshWorkspaces: (accountId) => invoke("slack_refresh_workspaces", { accountId: accountId ?? null }),
  reviewTargets: (prId, teams, cachedNames) =>
    invoke("review_targets", { prId, teams, ...(cachedNames === undefined ? {} : { cachedNames }) }),
  reviewPreview: (prId, target, cachedNames) =>
    invoke("review_preview", { prId, target, ...(cachedNames === undefined ? {} : { cachedNames }) }),
  searchSlackTargets: (query) => invoke("slack_search_targets", { query }),
  slackChannelNames: (channels) => invoke("slack_channel_names", { channels }),
  sendReview: (prId, target, teams, note, action, markReady, allowPending) =>
    invoke("send_review", { prId, target, teams, note: note?.trim() ? note : null, action: action ?? null, markReady: markReady ?? false, allowPending: allowPending ?? false }),
  sendRereviewDm: (prId, login, target, text) => invoke("send_rereview_dm", { prId, login, target, text }),
  slackPeople: (login) => invoke("slack_people", { login }),
  forgetSlackPerson: (login, teamId) => invoke("forget_slack_person", { login, teamId }),
  bulkPreview: (request) => invoke("bulk_preview", { request }),
  sendBulk: (request, fingerprints) => invoke("send_bulk", { request, fingerprints }),
  dueBumps: () => invoke("due_bumps"),
  snoozeBump: (prId) => invoke("snooze_bump", { prId }),
  skipBump: (prId) => invoke("skip_bump", { prId }),
  importMapping: (csv, workspace) => invoke("import_mapping", { csv, workspace }),
  pickMappingFile: async () => {
    const path = await open({
      title: "Choose a mapping CSV",
      multiple: false,
      directory: false,
      filters: [
        { name: "CSV", extensions: ["csv"] },
        { name: "All files", extensions: ["*"] },
      ],
    });
    return path ? invoke<MappingFile>("read_mapping_file", { path }) : null;
  },
  finish: () => invoke("finish_onboarding"),
  syncNow: (hint) => invoke("sync_now", { hint: hint ?? null }),
  syncStatus: () => invoke("sync_status"),
  fullResync: (hint) => invoke("full_resync", { hint: hint ?? null }),
  setSyncHint: (hint) => invoke("set_sync_hint", { hint }),
  activateReviews: () => invoke("activate_reviews"),
  loadMoreReviews: () => invoke("load_more_reviews"),
  searchReviews: (terms) => invoke("search_reviews", { terms }),
  filterReviews: (filter, more) => invoke("filter_reviews", { filter, more }),
  searchGithubQuery: (query, repos, offsetMinutes, limit) => invoke("search_github_query", { query, repos, offsetMinutes, limit }),
  listPage: (request) => invoke("list_page", { request }),
  rowsById: (ids) => invoke("rows_by_id", { ids }),
  linkCandidates: (projectId, query, limit) => invoke("link_candidates", { projectId, query, limit }),
  probeGh: () => invoke("probe_gh"),
  listProjects: () => invoke("list_projects"),
  createProject: (name) => invoke("create_project", { name }),
  createProjectWithPrs: (name, prIds) => invoke("create_project_with_prs", { name, prIds }),
  renameProject: (id, name) => invoke("rename_project", { id, name }),
  archiveProject: (id, archived) => invoke("archive_project", { id, archived }),
  deleteProject: (id) => invoke("delete_project", { id }),
  setProjectColor: (id, color) => invoke("set_project_color", { id, color }),
  setProjectDescription: (projectId, description) => invoke("set_project_description", { projectId, description }),
  addJiraLink: (projectId, link) => invoke("add_jira_link", { projectId, link }),
  removeJiraLink: (linkId) => invoke("remove_jira_link", { linkId }),
  setJiraLinks: (projectId, links) => invoke("set_jira_links", { projectId, links }),
  prNote: (prId) => invoke("pr_note", { prId }),
  setPrNote: (prId, note) => invoke("set_pr_note", { prId, note }),
  setPrStarred: (prId, starred) => invoke("set_pr_starred", { prId, starred }),
  markPrsRead: (ids) => invoke("mark_prs_read", { ids }),
  setPrsSnooze: (ids, choice) => invoke("set_prs_snooze", { ids, choice }),
  setPrsMuted: (ids, muted) => invoke("set_prs_muted", { ids, muted }),
  listProjectRules: (projectId) => invoke("list_project_rules", { projectId }),
  saveProjectRule: (rule) => invoke("save_project_rule", { rule }),
  deleteProjectRule: (id) => invoke("delete_project_rule", { id }),
  previewRule: (kind, pattern) => invoke("preview_rule", { kind, pattern }),
  listProjectLinks: (projectId) => invoke("list_project_links", { projectId }),
  linkPrs: (projectId, prIds) => invoke("link_prs", { projectId, prIds }),
  undoLinkPrs: (projectId, undo) => invoke("undo_link_prs", { projectId, undo }),
  unlinkPr: (projectId, prId) => invoke("unlink_pr", { projectId, prId }),
  restorePr: (projectId, prId) => invoke("restore_pr", { projectId, prId }),
  loadViewState: (viewKey) => invoke("load_view_state", { viewKey }),
  saveViewState: (viewKey, stateJson) => invoke("save_view_state", { viewKey, stateJson }),
  listSidebarViews: () => invoke("list_sidebar_views"),
  saveSidebarViews: (views) => invoke("save_sidebar_views", { views }),
  sidebarCollapse: () => invoke("sidebar_collapse"),
  saveSidebarCollapse: (collapse) => invoke("save_sidebar_collapse", { collapse }),
  openExternal: (url) => invoke("open_external", { url }),
  prDetail: (id) => invoke("pr_detail", { id }),
  reviewTeams: (id) => invoke("review_teams", { id }),
  reviewOwners: (id) => invoke("review_owners", { id }),
  prOverview: (id, refresh) => invoke("pr_overview", { id, refresh }),
  lookupPullRequest: (owner, name, number) => invoke("lookup_pull_request", { owner, name, number }),
  prStack: (id) => invoke("pr_stack", { id }),
  setAutoMerge: (id, method) => invoke("set_auto_merge", { id, method }),
  setPrDraft: (id, draft) => invoke("set_pr_draft", { id, draft }),
  mergePr: (id, method) => invoke("merge_pr", { id, method }),
  enqueuePullRequest: (id) => invoke("enqueue_pull_request", { id }),
  dequeuePullRequest: (id) => invoke("dequeue_pull_request", { id }),
  enqueuePullRequests: (ids) => invoke("enqueue_pull_requests", { ids }),
  closePullRequests: (ids, comment) => invoke("close_pull_requests", { ids, comment }),
  previewApprovals: (ids) => invoke("preview_approvals", { ids }),
  approvePullRequests: (targets, comment) => invoke("approve_pull_requests", { targets, comment }),
  prBranchStatus: (id, refresh) => invoke("pr_branch_status", { id, refresh }),
  updatePrBranch: (id, method) => invoke("update_pr_branch", { id, method }),
  prSlackContext: (prId, refresh) => invoke("pr_slack_context", { prId, refresh }),
  slackRequestMessages: (prId) => invoke("slack_request_messages", { prId }),
  editSlackRequest: (messageId, text) => invoke("edit_slack_request", { messageId, text }),
  prSlackMentions: (prId) => invoke("pr_slack_mentions", { prId }),
  saveSlackMentions: (scope) => invoke("save_slack_mentions", { scope }),
  loadPreferences: () => invoke("load_preferences"),
  savePreferences: (prefs) => invoke("save_preferences", { prefs }),
  listMappings: () => invoke("list_mappings"),
  saveMapping: (row, disabled) => invoke("save_mapping", { row, disabled }),
  resetMapping: (org, slug) => invoke("reset_mapping", { org, slug }),
  previewMappingImport: (csv, workspace, mode) => invoke("preview_mapping_import", { csv, workspace, mode }),
  applyMappingImport: (csv, workspace, mode) => invoke("apply_mapping_import", { csv, workspace, mode }),
  exportMapping: (mode) => invoke("export_mapping", { mode }),
  saveMappingFile: async (csv, fileName) => {
    if (!("__TAURI_INTERNALS__" in window)) {
      const url = URL.createObjectURL(new Blob([csv], { type: "text/csv;charset=utf-8" }));
      const link = document.createElement("a");
      link.href = url;
      link.download = fileName;
      link.click();
      URL.revokeObjectURL(url);
      return fileName;
    }
    return invoke<string | null>("save_mapping_file", { csv, fileName });
  },
  appInfo: () => invoke("app_info"),
  checkUpdate: () => invoke("check_update"),
  inAppUpdateCheck: () => invoke("in_app_update_check"),
  installUpdate: (onProgress) => {
    const channel = new Channel<UpdateProgress>();
    channel.onmessage = onProgress;
    return invoke("install_app_update", { onProgress: channel });
  },
  mcpSettings: () => invoke("mcp_settings"),
  mcpTools: () => invoke("mcp_tools"),
  saveMcpSettings: (settings) => invoke("save_mcp_settings", { settings }),
  mcpToken: () => invoke("mcp_token"),
  regenerateMcpToken: () => invoke("regenerate_mcp_token"),
  mcpClientStates: () => invoke("mcp_client_states"),
  mcpAddToClient: (client) => invoke("mcp_add_to_client", { client }),
  mcpOpenClientConfig: (client) => invoke("mcp_open_client_config", { client }),
  mcpActivity: (outcome) => invoke("mcp_activity", { outcome: outcome ?? null }),
  clearMcpActivity: () => invoke("clear_mcp_activity"),
  reviewStats: (days, filter, refresh) => invoke("review_stats", { days, repo: filter.repo ?? null, org: filter.org ?? null, refresh }),
  mcpSlackProposals: () => invoke("mcp_slack_proposals"),
  decideMcpSlackProposal: (id, approve) => invoke("decide_mcp_slack_proposal", { id, approve }),
  onDataChanged: (onChange) => {
    const stop = listen(DATA_CHANGED_EVENT, () => onChange());
    return () => void stop.then((unlisten) => unlisten());
  },
  notificationPermission: () => invoke("notification_permission"),
  requestNotificationPermission: () => invoke("request_notification_permission"),
  onOpenRequest: (onOpen) => {
    const stop = listen(OPEN_EVENT, (event) => onOpen(event.payload));
    return () => void stop.then((unlisten) => unlisten());
  },
};

/**
 * How a channel reads in the UI: `#reviews`, `DM` for a direct message
 * (IDs starting with D), or `@name` for a member (U or W), who gets a DM.
 * DM user names are not resolved: that needs im:read.
 */
export function channelLabel(target: { channel_id: string; channel_name: string }): string {
  const name = target.channel_name.trim().replace(/^[#@]/, "");
  if (/^[UW]/.test(target.channel_id)) {
    return `@${name || target.channel_id}`;
  }
  if (target.channel_id.startsWith("D")) {
    return name && name !== target.channel_id ? `DM · ${name}` : "DM";
  }
  return `#${name || target.channel_id}`;
}

/** A Slack channel, DM or member ID (`C…`, `G…`, `D…`, `U…`, `W…`). */
export const SLACK_ID_PATTERN = /^[CGDUW][A-Z0-9]{8,}$/i;

/** A target that can be previewed and sent to: it has a real Slack ID. */
export function isSendable(target: { channel_id: string }): boolean {
  return SLACK_ID_PATTERN.test(target.channel_id.trim());
}

export function errorMessage(err: unknown): string {
  if (typeof err === "string") {
    return err;
  }
  if (err && typeof err === "object" && "message" in err) {
    const message = (err as { message?: unknown }).message;
    if (typeof message === "string") {
      const sso = (err as { sso_url?: unknown }).sso_url;
      return typeof sso === "string" ? `${message} ${sso}` : message;
    }
  }
  return "Something went wrong";
}
