import { targetWorkspaceName } from "../slack/workspaces";
import type { BulkOutcome, BulkResult, FilteredReviews, ListRow, ProjectDto, RemoteReviewFilter, ReviewsStatus, SlackIndicator, SyncStatus } from "../api";
import { channelLabel } from "../api";
import { applyFilterChange, applySearchChange } from "./filterQuery";
import { githubQueryOf, membershipQuery, splitSearch, SEARCH_FIELD_MAX } from "./searchText";
import { teamMatches } from "./teamFilter";

export const AUTHOR = 1;
export const REVIEW_REQUESTED = 2;
const BUMP_DUE_MS = 24 * 60 * 60 * 1000;

export type Grouping = "project" | "repository" | "org" | "status" | "updated" | "stack";
export type Ordering = "attention" | "updated" | "created" | "slack" | "readiness" | "number" | "waiting" | "bumped";
export const ORDERING_IDS: readonly Ordering[] = ["attention", "updated", "created", "slack", "readiness", "number", "waiting", "bumped"];
export type Direction = "asc" | "desc";
export type CheckState = "none" | "partial" | "all";
export type StatusFilter = "ready" | "unknown" | "blocked" | "draft";
export type ReviewFilter = "approved" | "changes_requested" | "review_required" | "none";
export type CiFilter = "passing" | "failing" | "pending" | "none";
export type SlackFilter = "none" | "requested" | "bumped" | "bump_due";
/** Quick status filters in the bar above the list; at most one is active. */
export type QuickFilter = "draft" | "no_review" | "ci_trouble" | "declined" | "ready";
export const QUICK_FILTERS: readonly QuickFilter[] = ["draft", "no_review", "ci_trouble", "declined", "ready"];

export interface ShowFlags {
  numberTitle: boolean;
  repo: boolean;
  ci: boolean;
  review: boolean;
  threads: boolean;
  teams: boolean;
  activity: boolean;
  badges: boolean;
  notRequested: boolean;
}

export interface Filters {
  orgs: string[];
  /** `owner/name` values. Empty means every repository. */
  repos: string[];
  statuses: StatusFilter[];
  reviews: ReviewFilter[];
  ci: CiFilter[];
  slack: SlackFilter[];
  archived: boolean;
  /** Only starred PRs; combines with every other filter. */
  starred: boolean;
  /** Only unread PRs; combines with every other filter. */
  unread: boolean;
  /** Only snoozed PRs. Off leaves them out of the list and its counts. */
  snoozed: boolean;
  quick: QuickFilter | null;
  /**
   * The search field: GitHub qualifiers and free text together. Saved with the view.
   * Empty, plus an empty `github`, keeps the usual list.
   */
  search: string;
  /** Qualifier tokens from `search` that replace view membership. Menu-owned tokens are left out. */
  github: string;
  /** Pending reviewer teams, `org/slug`. Any one match keeps the row. */
  teams: string[];
  /** No pending team reviewer. Combined with `teams` as OR. Stays in the menu. */
  no_team: boolean;
  /** Assignee logins, including the literal `@me`. Any one match keeps the row. */
  assignees: string[];
  /** Nobody assigned. Combined with `assignees` as OR. */
  unassigned: boolean;
  /**
   * Hide PRs the viewer wrote. `null` means never chosen (or saved before this
   * filter existed): on in To review and its sub-views, off everywhere else.
   */
  exclude_my_prs: boolean | null;
}

/** How long to hide a pull request, or `off` to bring it back. */
export type SnoozeChoice = "day" | "week" | "activity" | "off";

export interface SavedView {
  grouping: Grouping;
  ordering: Ordering;
  direction: Direction;
  show: ShowFlags;
  filters: Filters;
}

export interface Section {
  key: string;
  title: string;
  projectId: number | null;
  rows: ListRow[];
}

export function defaultShow(): ShowFlags {
  return {
    numberTitle: true,
    repo: true,
    ci: true,
    review: true,
    threads: true,
    teams: false,
    activity: false,
    badges: true,
    notRequested: true,
  };
}

export function defaultFilters(): Filters {
  return {
    orgs: [],
    repos: [],
    statuses: [],
    reviews: [],
    ci: [],
    slack: [],
    archived: false,
    starred: false,
    unread: false,
    snoozed: false,
    quick: null,
    search: "",
    github: "",
    teams: [],
    no_team: false,
    assignees: [],
    unassigned: false,
    exclude_my_prs: null,
  };
}

export function defaultView(): SavedView {
  return {
    grouping: "project",
    // New views (and new installs) start on "Needs attention"; a saved view keeps its own ordering.
    ordering: "attention",
    direction: "desc",
    show: defaultShow(),
    filters: defaultFilters(),
  };
}

export function parseViewState(json: string | null): SavedView {
  const base = defaultView();
  if (!json) {
    return base;
  }
  let raw: unknown;
  try {
    raw = JSON.parse(json);
  } catch {
    return base;
  }
  if (!raw || typeof raw !== "object") {
    return base;
  }
  const record = raw as Partial<SavedView> & { query?: unknown; filters?: Partial<Filters> & { query?: unknown } };
  const search = migratedSearch(record);
  const drafted: Filters = {
    ...base.filters,
    ...(record.filters ?? {}),
    orgs: stringList(record.filters?.orgs),
    repos: repoList(record.filters?.repos),
    statuses: pickList(record.filters?.statuses, ["ready", "unknown", "blocked", "draft"]),
    reviews: pickList(record.filters?.reviews, ["approved", "changes_requested", "review_required", "none"]),
    ci: pickList(record.filters?.ci, ["passing", "failing", "pending", "none"]),
    slack: pickList(record.filters?.slack, ["none", "requested", "bumped", "bump_due"]),
    archived: record.filters?.archived === true,
    starred: record.filters?.starred === true,
    unread: record.filters?.unread === true,
    snoozed: record.filters?.snoozed === true,
    quick: QUICK_FILTERS.includes(record.filters?.quick as QuickFilter) ? (record.filters?.quick as QuickFilter) : null,
    teams: stringList(record.filters?.teams),
    no_team: record.filters?.no_team === true,
    assignees: stringList(record.filters?.assignees),
    unassigned: record.filters?.unassigned === true,
    exclude_my_prs: typeof record.filters?.exclude_my_prs === "boolean" ? record.filters.exclude_my_prs : null,
    search,
    github: "",
  };
  const absorbed = applySearchChange(drafted, "", search);
  const blank = { ...absorbed, orgs: [], statuses: [], reviews: [], ci: [], teams: [], assignees: [], unassigned: false };
  const synced = applyFilterChange(search, blank, absorbed, "");
  return {
    grouping: pick(record.grouping, ["project", "repository", "org", "status", "updated", "stack"], base.grouping),
    ordering: pick(record.ordering, ORDERING_IDS, base.ordering),
    direction: pick(record.direction, ["asc", "desc"], base.direction),
    show: { ...base.show, ...(record.show ?? {}) },
    filters: { ...absorbed, search: synced, github: membershipQuery(synced) },
  };
}

/**
 * One search field. A view saved before that field existed has the GitHub
 * query in `filters.github` and, when it was stored, the local words in
 * `filters.query` or `filters.search`. Those are joined. A view that already
 * has the combined string in `filters.search` is kept.
 */
function migratedSearch(record: { query?: unknown; filters?: { github?: unknown; search?: unknown; query?: unknown } | null }): string {
  const github = githubQueryText(record.filters?.github);
  const search = githubQueryText(record.filters?.search);
  if (search) {
    if (!github || splitSearch(search).github === github) {
      return search;
    }
    return capJoin(github, search);
  }
  return capJoin(github, githubQueryText(record.filters?.query) || githubQueryText(record.query));
}

function capJoin(github: string, local: string): string {
  const joined = [github, local].filter((part) => part !== "").join(" ");
  return joined.length > SEARCH_FIELD_MAX ? joined.slice(0, SEARCH_FIELD_MAX) : joined;
}

/** Writes the search field, the menu filters it spells, and the membership query. */
export function withSearch(view: SavedView, raw: string): SavedView {
  const search = raw.length > SEARCH_FIELD_MAX ? raw.slice(0, SEARCH_FIELD_MAX) : raw;
  const filters = applySearchChange(view.filters, view.filters.search, search);
  return { ...view, filters: { ...filters, search, github: membershipQuery(search) } };
}

export function filtersActive(filters: Filters): boolean {
  return (
    filters.orgs.length > 0 ||
    filters.repos.length > 0 ||
    filters.statuses.length > 0 ||
    filters.reviews.length > 0 ||
    filters.ci.length > 0 ||
    filters.slack.length > 0 ||
    filters.archived ||
    filters.starred ||
    filters.unread ||
    filters.snoozed ||
    filters.quick !== null ||
    filters.teams.length > 0 ||
    filters.no_team ||
    filters.assignees.length > 0 ||
    filters.unassigned ||
    githubQueryOf(filters) !== ""
  );
}

/** A stored search string: trimmed, and capped so a paste cannot grow without limit. */
function githubQueryText(value: unknown): string {
  if (typeof value !== "string") {
    return "";
  }
  const trimmed = value.trim();
  return trimmed.length > SEARCH_FIELD_MAX ? trimmed.slice(0, SEARCH_FIELD_MAX) : trimmed;
}

/**
 * Whether merging or closing a pull request should drop it from the list.
 * A GitHub query that has not answered yet hides closed rows. A query that
 * asks for them keeps them, so the Merged or Closed badge can show.
 */
export function listHidesClosed(openOnly: boolean | null): boolean {
  return openOnly !== false;
}

/**
 * Whether a view belongs to To review: the built-in view, or a custom view
 * whose parent is To review. Only there does "Exclude my PRs" default to on.
 */
export function inReviewScope(viewKey: string, parent: string | null | undefined): boolean {
  return viewKey === "to_review" || (viewKey.startsWith("custom:") && parent === "to_review");
}

/** The checkbox state of "Exclude my PRs" for a view. */
export function excludeMyPrsOn(filters: Filters, reviewScope: boolean): boolean {
  return filters.exclude_my_prs ?? reviewScope;
}

/** Whether the viewer wrote this PR, by involvement or by login (case-insensitive). */
export function isOwnRow(row: { involvement: number; author_login: string }, viewer: string): boolean {
  return (row.involvement & 1) !== 0 || (viewer !== "" && row.author_login.toLowerCase() === viewer.toLowerCase());
}

export function resetFilters(view: SavedView): SavedView {
  return { ...view, filters: defaultFilters() };
}

export function checkState(visibleIds: readonly number[], selected: ReadonlySet<number>): CheckState {
  const unique = [...new Set(visibleIds)];
  if (unique.length === 0) {
    return "none";
  }
  const hits = unique.filter((id) => selected.has(id)).length;
  if (hits === 0) {
    return "none";
  }
  if (hits === unique.length) {
    return "all";
  }
  return "partial";
}

/** Selects every visible id, or clears them when they are already all selected. */
export function toggleParent(visibleIds: readonly number[], selected: ReadonlySet<number>): Set<number> {
  const next = new Set(selected);
  const visible = [...new Set(visibleIds)];
  if (checkState(visible, selected) === "all") {
    for (const id of visible) {
      next.delete(id);
    }
  } else {
    for (const id of visible) {
      next.add(id);
    }
  }
  return next;
}

export function hiddenSelectedCount(selected: ReadonlySet<number>, visibleIds: readonly number[]): number {
  const visible = new Set(visibleIds);
  let hidden = 0;
  for (const id of selected) {
    if (!visible.has(id)) {
      hidden += 1;
    }
  }
  return hidden;
}

/**
 * The selected ids that pass the current filters and search: what counts, the
 * bulk bar, bulk actions and drag act on. Selected rows a filter hides stay in
 * the set (they come back checked when the filter changes again) but are left
 * out here; collapsed sections still count, since their rows match.
 */
export function visibleSelection(selected: ReadonlySet<number>, visibleIds: readonly number[]): Set<number> {
  const visible = new Set(visibleIds);
  return new Set([...selected].filter((id) => visible.has(id)));
}

/**
 * The global checkbox: unchecking it (all visible rows selected) clears the
 * whole selection, hidden rows included; otherwise it selects every visible row.
 */
export function toggleGlobal(visibleIds: readonly number[], selected: ReadonlySet<number>): Set<number> {
  return checkState(visibleIds, selected) === "all" ? new Set() : toggleParent(visibleIds, selected);
}

export function bulkIds(selected: ReadonlySet<number>): number[] {
  return [...selected].sort((left, right) => left - right);
}

/**
 * Fold text for search the way `pr_nexus_core::search::fold` does: compatibility
 * forms and accents removed, dash variants turned into `-`, lower case.
 */
export function normalizeSearch(value: string): string {
  return value
    .normalize("NFKD")
    .replace(/\p{M}/gu, "")
    .replace(/[\u2010-\u2015\u2212\uFE58\uFE63\uFF0D]/g, "-")
    .toLowerCase();
}

export function passesMenu(row: ListRow, filters: Filters, now: Date, viewer = ""): boolean {
  if (filters.exclude_my_prs === true && isOwnRow(row, viewer)) {
    return false;
  }
  if (filters.starred && !row.starred) {
    return false;
  }
  if (filters.unread && !row.unread) {
    return false;
  }
  if (filters.orgs.length > 0 && !filters.orgs.some((org) => org.toLowerCase() === row.owner.toLowerCase())) {
    return false;
  }
  if (filters.repos.length > 0 && !filters.repos.some((repo) => repo.toLowerCase() === row.repo.toLowerCase())) {
    return false;
  }
  if (filters.statuses.length > 0 && !filters.statuses.some((status) => statusMatches(row, status))) {
    return false;
  }
  if (filters.reviews.length > 0 && !filters.reviews.includes(reviewBucket(row))) {
    return false;
  }
  if (filters.ci.length > 0 && !filters.ci.includes(ciBucket(row.checks))) {
    return false;
  }
  if (filters.slack.length > 0 && !filters.slack.some((kind) => slackKinds(row, now).includes(kind))) {
    return false;
  }
  if (filters.teams.length > 0 || filters.no_team) {
    const pending = (row.pending_reviewers ?? []).filter((reviewer) => reviewer.kind === "team");
    const named = filters.teams.some((team) => pending.some((have) => teamMatches(have.login, team, have.name)));
    const none = filters.no_team && pending.length === 0;
    if (!named && !none) {
      return false;
    }
  }
  if (filters.assignees.length > 0 || filters.unassigned) {
    const people = row.assignees ?? [];
    const named = filters.assignees.some((login) => people.some((person) => person.login.toLowerCase() === login.toLowerCase()));
    const none = filters.unassigned && people.length === 0;
    if (!named && !none) {
      return false;
    }
  }
  return true;
}

/**
 * Merged and closed PRs leave the open list at the sync that sees them. The
 * Archived filter brings them back until `sync.keep_closed_days` hides them.
 */
export function scopeRow(row: ListRow, projects: readonly ProjectDto[], filters: Filters, anyState = false): boolean {
  if (!anyState && row.hidden) {
    return false;
  }
  if (!anyState && !isOpen(row) && !filters.archived) {
    return false;
  }
  const live = new Set(displayedProjects(projects, filters).map((project) => project.id));
  const linkedLive = row.project_ids.filter((id) => live.has(id));
  const onlyArchived = row.project_ids.length > 0 && linkedLive.length === 0;
  return !(onlyArchived && !filters.archived);
}

export function projectIdOf(viewKey: string): number | null {
  if (!viewKey.startsWith("project:")) {
    return null;
  }
  const id = Number(viewKey.slice("project:".length));
  return Number.isFinite(id) ? id : null;
}

export function isOpen(row: ListRow): boolean {
  return row.state === "open";
}

/** MIME type carried by dragged PR rows. */
export const DRAG_MIME = "application/x-pr-nexus-prs";

/** Dragging a selected row drags the whole selection; otherwise just that row. */
export function dragIds(rowId: number, selected: ReadonlySet<number>): number[] {
  return selected.has(rowId) ? bulkIds(selected) : [rowId];
}

export function parseDragIds(data: string): number[] {
  try {
    const value: unknown = JSON.parse(data);
    return Array.isArray(value) ? value.filter((id): id is number => Number.isInteger(id)) : [];
  } catch {
    return [];
  }
}

export function renameError(name: string, projects: readonly ProjectDto[], id: number | null): string | null {
  const trimmed = name.trim();
  if (!trimmed) {
    return "Name cannot be empty";
  }
  if (projects.some((project) => project.id !== id && project.name === trimmed)) {
    return "A project with that name already exists";
  }
  return null;
}

export function ago(iso: string, now: Date): string {
  const minutes = Math.round((now.getTime() - new Date(iso).getTime()) / 60_000);
  if (minutes < 1) {
    return "just now";
  }
  if (minutes < 60) {
    return `${minutes}m ago`;
  }
  const hours = Math.round(minutes / 60);
  if (hours < 24) {
    return `${hours}h ago`;
  }
  const days = Math.round(hours / 24);
  if (days < 14) {
    return `${days}d ago`;
  }
  return `${Math.round(days / 7)}w ago`;
}

/** The live-updates line in the sync details panel (§6), or null to hide it. */
export function liveLabel(sync: SyncStatus, now: Date): string | null {
  const live = sync.live;
  if (!live || live.state === "demo") {
    return null;
  }
  switch (live.state) {
    case "off":
      return "Live updates off";
    case "unavailable":
      return live.detail ?? "Live updates unavailable: falls back to periodic sync";
    case "active":
      return live.checked_at ? `Live updates on · checked ${ago(live.checked_at, now)}` : "Live updates on";
    default:
      return "Live updates starting…";
  }
}

export function syncLabel(sync: SyncStatus, now: Date): string {
  if (sync.phase === "demo") {
    return "Demo data · sync off";
  }
  if (sync.phase === "syncing") {
    // "Syncing my PRs… 42", "Checking my PRs… 40/132", "Rechecking stale PRs… 3".
    return /^(Syncing|Checking|Rechecking)/.test(sync.message) ? sync.message : "Syncing…";
  }
  if (sync.paused || sync.phase === "paused") {
    return "Rate limited";
  }
  if (sync.phase === "error") {
    const reason = sync.message.replace(/^Sync failed · /, "");
    return `Sync failed · ${reason}`;
  }
  if (sync.synced_at) {
    // An incremental pass reports "Synced · 3 updated" (§6); keep that count.
    const updated = /^Synced · (\d+) updated$/.exec(sync.message);
    if (updated && updated[1] !== "0") {
      return `Synced · ${updated[1]} updated · ${ago(sync.synced_at, now)}`;
    }
    return `Synced · ${ago(sync.synced_at, now)}`;
  }
  return "Not synced yet";
}

export function ciLabel(checks: string): string {
  const bucket = ciBucket(checks);
  switch (bucket) {
    case "passing":
      return "Passing";
    case "failing":
      return "Failing";
    case "pending":
      return "Pending";
    case "none":
      return "No checks";
    default: {
      const unreachable: never = bucket;
      return unreachable;
    }
  }
}

export function reviewLabel(decision: string | null): string | null {
  switch (decision) {
    case "approved":
      return "Approved";
    case "changes_requested":
      return "Changes requested";
    case "review_required":
      return "Review pending";
    case null:
      return null;
    default:
      return decision;
  }
}

function displayedProjects(projects: readonly ProjectDto[], filters: Filters): ProjectDto[] {
  return projects
    .filter((project) => filters.archived || !project.archived)
    .slice()
    .sort((left, right) => left.sort_order - right.sort_order || left.name.localeCompare(right.name));
}

/** Mirrors `quick_matches` in `app/src-tauri/src/listing.rs`. */
export function quickMatches(row: ListRow, quick: QuickFilter): boolean {
  switch (quick) {
    case "draft":
      return row.is_draft;
    case "no_review":
      return !row.is_draft && !row.reviewers_requested && !row.slack && row.review_decision !== "approved" && row.review_decision !== "changes_requested";
    case "ci_trouble":
      return ciBucket(row.checks) === "failing" || row.conflicts;
    case "declined":
      return row.review_decision === "changes_requested";
    case "ready":
      return !row.is_draft && row.review_decision === "approved" && row.checks === "success" && !row.conflicts;
    default: {
      const unreachable: never = quick;
      return unreachable;
    }
  }
}

function statusMatches(row: ListRow, status: StatusFilter): boolean {
  switch (status) {
    case "draft":
      return row.is_draft;
    case "ready":
      return !row.is_draft && row.readiness === "ready";
    case "unknown":
      return !row.is_draft && row.readiness === "unknown";
    case "blocked":
      return !row.is_draft && row.readiness === "blocked";
    default: {
      const unreachable: never = status;
      return unreachable;
    }
  }
}

function reviewBucket(row: ListRow): ReviewFilter {
  switch (row.review_decision) {
    case "approved":
      return "approved";
    case "changes_requested":
      return "changes_requested";
    case "review_required":
      return "review_required";
    case null:
      return "none";
    default:
      return "none";
  }
}

export function ciBucket(checks: string): CiFilter {
  switch (checks) {
    case "success":
      return "passing";
    case "failure":
    case "error":
      return "failing";
    case "pending":
    case "expected":
      return "pending";
    default:
      return "none";
  }
}

function slackKinds(row: ListRow, now: Date): SlackFilter[] {
  if (!row.slack) {
    return ["none"];
  }
  const kinds: SlackFilter[] = [row.slack.last_bumped_at ? "bumped" : "requested"];
  const stamp = row.slack.last_bumped_at ?? row.slack.requested_at;
  if (now.getTime() - new Date(stamp).getTime() >= BUMP_DUE_MS) {
    kinds.push("bump_due");
  }
  return kinds;
}

function pick<T extends string>(value: unknown, allowed: readonly T[], fallback: T): T {
  return typeof value === "string" && allowed.includes(value as T) ? (value as T) : fallback;
}

function pickList<T extends string>(value: unknown, allowed: readonly T[]): T[] {
  if (!Array.isArray(value)) {
    return [];
  }
  return value.filter((item): item is T => typeof item === "string" && allowed.includes(item as T));
}

function stringList(value: unknown): string[] {
  if (!Array.isArray(value)) {
    return [];
  }
  return value.filter((item): item is string => typeof item === "string");
}

/** `owner/name` values: trimmed, non-empty, first casing kept. */
function repoList(value: unknown): string[] {
  if (!Array.isArray(value)) {
    return [];
  }
  const seen = new Set<string>();
  const names: string[] = [];
  for (const item of value) {
    if (typeof item !== "string") {
      continue;
    }
    const name = item.trim();
    const key = name.toLowerCase();
    if (!name || seen.has(key)) {
      continue;
    }
    seen.add(key);
    names.push(name);
  }
  return names;
}

export type Tone = "good" | "bad" | "warn" | "pending" | "muted";

export function reviewTone(decision: string | null): Tone {
  switch (decision) {
    case "approved":
      return "good";
    case "changes_requested":
      return "bad";
    case "review_required":
      return "pending";
    default:
      return "muted";
  }
}

export function ciTone(checks: string): Tone {
  switch (ciBucket(checks)) {
    case "passing":
      return "good";
    case "failing":
      return "bad";
    case "pending":
      return "warn";
    default:
      return "muted";
  }
}

/** Unresolved review-thread count as shown in a row, plus its accessible description. */
export function threadsLabel(unresolved: number, total: number): { text: string; title: string } {
  const text = unresolved >= 100 ? "100+" : String(unresolved);
  const noun = total === 1 ? "review thread" : "review threads";
  return { text, title: `${text} unresolved of ${total >= 100 ? "100+" : total} ${noun}` };
}

/** Row Slack indicator: the newest event (bump wins over the request) and its age. */
export function slackStatus(
  slack: ListRow["slack"],
  now: Date,
): { label: string; title: string; workspace: string; disabled: boolean } | null {
  if (!slack) {
    return null;
  }
  const action = requestAction(slack, now);
  const workspace = targetWorkspaceName(slack);
  const disabled = slack.workspace_disabled === true;
  const title = [workspace, channelLabel(slack), action.title, disabled ? "workspace disabled in Settings → Slack" : ""].filter(Boolean).join(" · ");
  return { label: action.label, title, workspace, disabled };
}

/**
 * The last thing done on a review request: `Bumped · 9h ago` or
 * `Requested · 2d ago`. Shared by the list row and the PR detail Slack card.
 */
export function requestAction(
  request: { requested_at: string; last_bumped_at: string | null; bump_count: number },
  now: Date,
): { label: string; title: string } {
  const requested = `requested ${ago(request.requested_at, now)}`;
  if (request.last_bumped_at) {
    const bumps = request.bump_count === 1 ? "1 bump" : `${request.bump_count} bumps`;
    return { label: `Bumped · ${ago(request.last_bumped_at, now)}`, title: `${requested} · ${bumps}` };
  }
  return { label: `Requested · ${ago(request.requested_at, now)}`, title: requested };
}

export const TOAST_MS = 6000;

export interface Toast {
  text: string;
  /** Opens the posted Slack message. */
  link?: string | null;
  /** Shows an Undo button; the toast closes when it is pressed. */
  undo?: () => void;
  /** Shows the toast as a failure. */
  error?: boolean;
}

/** Success toast for a single request or bump. */
export function sentToast(slack: SlackIndicator): Toast {
  const what = slack.bump_count > 0 ? "Bumped" : "Review requested";
  const workspace = targetWorkspaceName(slack);
  const where = workspace ? `${workspace} · ${channelLabel(slack)}` : channelLabel(slack);
  return { text: `${what} in ${where}`, link: slack.permalink };
}

/** One-line summary of a bulk run: `Slack: 2 sent · 1 skipped · 1 failed`. */
export function bulkToast(done: BulkResult): string {
  const count = (outcome: BulkOutcome["outcome"]) => done.results.filter((item) => item.outcome === outcome).length;
  const parts = (["sent", "skipped", "failed"] as const).filter((label) => count(label) > 0).map((label) => `${count(label)} ${label}`);
  return `Slack: ${parts.length > 0 ? parts.join(" · ") : "nothing sent"}`;
}

/**
 * The To review tab's own sync line (§6): progress while review requests
 * load, then how much of GitHub's total is loaded. Null before they were
 * asked for, or in demo mode.
 */
export function reviewsLabel(reviews: ReviewsStatus | undefined): string | null {
  if (!reviews || reviews.state === "off") {
    return null;
  }
  if (reviews.filtered) {
    return filteredLabel(reviews.filtered);
  }
  if (reviews.state === "loading") {
    return /^(Loading|Checking|Rechecking)/.test(reviews.message) ? reviews.message : "Loading reviews…";
  }
  if (reviews.state === "error") {
    return reviews.message || "Review sync failed";
  }
  return reviews.total !== null && reviews.total > reviews.loaded ? `${reviews.loaded} of ${reviews.total} loaded` : null;
}

function filteredLabel(filtered: FilteredReviews): string | null {
  switch (filtered.state) {
    case "loading":
      return "Searching GitHub…";
    case "limited": {
      const at = filtered.retry_at ? new Date(filtered.retry_at) : null;
      const until = at && !Number.isNaN(at.getTime()) ? ` until ${at.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}` : "";
      return `${filtered.message || "GitHub rate limit · filtering loaded reviews only"}${until}`;
    }
    case "error":
      return filtered.message || "GitHub filter failed";
    case "ready":
      return filtered.total !== null && filtered.total > filtered.loaded ? `${filtered.loaded} of ${filtered.total} loaded` : null;
    default: {
      const unreachable: never = filtered.state;
      return unreachable;
    }
  }
}

/** Whether GitHub has review requests past the loaded window (the filter's own one when a filter is on). */
export function moreReviews(reviews: ReviewsStatus | undefined): boolean {
  if (reviews?.filtered) {
    const filtered = reviews.filtered;
    return filtered.state === "ready" && filtered.total !== null && filtered.total > filtered.loaded;
  }
  return !!reviews && reviews.state === "ready" && reviews.total !== null && reviews.total > reviews.loaded;
}

/**
 * The part of the To review filters GitHub search can answer (§6), or null
 * when none can. Each qualifier returns a superset of what the local filter
 * keeps, and every filter still runs locally afterwards, so nothing is lost:
 * - Org: the chosen owners (searched instead of the whole tracked scope).
 * - Status / draft: only Draft is `draft:true`; any choice without Draft is `draft:false`.
 * - Review decision: one choice of Approved, Changes requested or Review required.
 * - CI: one choice of Passing, Failing or Pending (`status:`).
 * - Quick filters Draft, Review declined and Ready to merge.
 * - Repository: `repo:owner/name` for each chosen repository (GitHub ORs them).
 *   A name that is not `owner/name` of plain logins is dropped from the query
 *   and still applied locally.
 * Local only: projects, Slack request, starred, unread, snoozed, archived, the search box,
 * readiness (Ready / Unknown / Blocked), CI None, No team, several review or
 * CI choices, and the No review and CI or conflicts quick filters.
 * Reviewer teams and assignees are sent even when several are chosen: GitHub
 * ORs those repeated qualifiers. `no:assignee` together with `assignee:` is
 * not sent, because GitHub ANDs them and the menu ORs them. Teams are not
 * sent with No team, which GitHub cannot search.
 */
export function remoteReviewFilter(filters: Filters): RemoteReviewFilter | null {
  const remote: RemoteReviewFilter = {
    orgs: [...filters.orgs],
    repos: [...filters.repos],
    draft: null,
    review: null,
    ci: null,
    // GitHub has no "no team" qualifier, and `team-review-requested:` alone
    // would drop the rows No team keeps: send no team then.
    teams: filters.no_team ? [] : [...filters.teams],
    assignees: [...filters.assignees],
    unassigned: filters.unassigned,
  };
  if (filters.statuses.length > 0) {
    remote.draft = filters.statuses.length === 1 && filters.statuses[0] === "draft" ? true : filters.statuses.includes("draft") ? null : false;
  }
  if (filters.reviews.length === 1) {
    remote.review = reviewQualifier(filters.reviews[0]);
  }
  if (filters.ci.length === 1) {
    remote.ci = ciQualifier(filters.ci[0]);
  }
  switch (filters.quick) {
    case "draft":
      remote.draft ??= true;
      break;
    case "declined":
      remote.review ??= "changes_requested";
      break;
    case "ready":
      remote.draft ??= false;
      remote.review ??= "approved";
      remote.ci ??= "success";
      break;
    case "no_review":
    case "ci_trouble":
    case null:
      break;
    default: {
      const unreachable: never = filters.quick;
      return unreachable;
    }
  }
  const empty =
    remote.orgs.length === 0 &&
    remote.repos.length === 0 &&
    remote.draft === null &&
    remote.review === null &&
    remote.ci === null &&
    remote.teams.length === 0 &&
    remote.assignees.length === 0 &&
    !remote.unassigned;
  return empty ? null : remote;
}

function reviewQualifier(review: ReviewFilter): RemoteReviewFilter["review"] {
  switch (review) {
    case "approved":
      return "approved";
    case "changes_requested":
      return "changes_requested";
    case "review_required":
      return "required";
    case "none":
      return null;
    default: {
      const unreachable: never = review;
      return unreachable;
    }
  }
}

function ciQualifier(ci: CiFilter): RemoteReviewFilter["ci"] {
  switch (ci) {
    case "passing":
      return "success";
    case "failing":
      return "failure";
    case "pending":
      return "pending";
    case "none":
      return null;
    default: {
      const unreachable: never = ci;
      return unreachable;
    }
  }
}

/** Mirrors `RemoteReviewFilter::key`: owners, repositories, then the qualifiers. */
export function remoteFilterKey(filter: RemoteReviewFilter): string {
  const orgs = [...new Set(filter.orgs.map((org) => org.toLowerCase()))].sort();
  const repos = [...new Set(filter.repos.map((repo) => repo.trim().toLowerCase()).filter((repo) => repo.length > 0))].sort();
  const qualifiers: string[] = [];
  if (filter.draft !== null) {
    qualifiers.push(`draft:${filter.draft}`);
  }
  if (filter.review !== null) {
    qualifiers.push(`review:${filter.review}`);
  }
  if (filter.ci !== null) {
    qualifiers.push(`status:${filter.ci}`);
  }
  const teams = [...new Set(filter.teams.map((team) => teamTerm(team)).filter((team): team is string => team !== null))].sort();
  qualifiers.push(...teams);
  if (!(filter.unassigned && filter.assignees.length > 0)) {
    const people = [...new Set(filter.assignees.map((login) => assigneeTerm(login)).filter((login): login is string => login !== null))].sort();
    qualifiers.push(...people);
    if (filter.unassigned) {
      qualifiers.push("no:assignee");
    }
  }
  return `${orgs.join(",")}|${repos.join(",")}|${qualifiers.join(" ")}`;
}

function plainLogin(part: string): boolean {
  return part.length > 0 && /^[A-Za-z0-9._-]+$/u.test(part);
}

function teamTerm(team: string): string | null {
  const [org, slug, extra] = team.trim().split("/");
  if (!org || !slug || extra !== undefined || !plainLogin(org) || !plainLogin(slug)) {
    return null;
  }
  return `team-review-requested:${org.toLowerCase()}/${slug.toLowerCase()}`;
}

function assigneeTerm(login: string): string | null {
  const trimmed = login.trim();
  if (trimmed.toLowerCase() === "@me") {
    return "assignee:@me";
  }
  return plainLogin(trimmed) ? `assignee:${trimmed.toLowerCase()}` : null;
}

/** The review status as the list should read it: the filtered window only when it answers `key`. */
export function reviewsFor(reviews: ReviewsStatus | undefined, key: string | null): ReviewsStatus | undefined {
  if (!reviews) {
    return reviews;
  }
  const filtered = key !== null && reviews.filtered?.key === key ? reviews.filtered : null;
  return { ...reviews, filtered };
}
