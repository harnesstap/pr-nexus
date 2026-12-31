import type { ListRow, ProjectDto } from "../api";
import { attentionRank } from "./nextAction";
import { DEFAULT_REVIEW_SLA, type ReviewSla } from "./sla";
import { waitingSince } from "./rowCues";
import { stackIndex, type StackPlace, type StackState } from "./stack";
import {
  AUTHOR,
  REVIEW_REQUESTED,
  filtersActive,
  normalizeSearch,
  excludeMyPrsOn,
  inReviewScope,
  passesMenu,
  teamFilterCandidates,
  quickMatches,
  QUICK_FILTERS,
  projectIdOf,
  scopeRow,
  type Direction,
  type Filters,
  type Grouping,
  type Ordering,
  type QuickFilter,
} from "./model";
import { linkMatches, sortLocksOrder } from "./searchText";
import { teamMatches } from "./teamFilter";
import { analyzeViewRule, matchesBumpOnly, matchesLocalRule, matchesOwnerTeams } from "./viewRule";

/** Rows per `list_page` call. Bigger pages mean fewer round trips while scrolling. */
export const PAGE_SIZE = 50;

/**
 * One request for a slice of the list. The backend filters, searches, groups and
 * sorts every matching PR; only the slice after `cursor` comes back.
 */
export interface PageRequest {
  view_key: string;
  grouping: Grouping;
  ordering: Ordering;
  direction: Direction;
  filters: Filters;
  query: string;
  /** Section keys whose rows are skipped (the header still comes back). */
  collapsed: string[];
  cursor: string | null;
  limit: number;
  now: string;
  /** Local midnight and six days before it, for the Updated grouping. */
  day_start: string;
  week_start: string;
  /**
   * When set, these ids are the view. A `sort:` qualifier keeps this order,
   * with starred rows first. Any other query sorts these rows with `ordering`.
   * Null keeps Mine, To review, and project membership.
   */
  github_ids?: number[] | null;
  /** Show merged and closed rows in `github_ids`. Hidden rows come back too. */
  github_any_state?: boolean;
  /** `review_sla_hours`. Omitted until settings load; the server also fills it. */
  review_sla_hours?: number;
  /** `review_sla_working_days`. */
  review_sla_working_days?: boolean;
  /** Minutes east of UTC, so weekday hours match the machine zone. */
  tz_offset_minutes?: number;
  /** The sidebar view's query. Empty keeps Mine, To review, and project membership. */
  view_rule?: string;
  /** Pull requests whose bump is due. `bump:due` reads this and is not sent to GitHub. */
  due_ids?: number[];
  /** GitHub login for `assignee:@me`. */
  viewer_login?: string;
  /** Built-in parent of a custom view (`mine` or `to_review`), for the "Exclude my PRs" default. */
  view_parent?: string | null;
  /**
   * A pull request URL or `owner/repo#n` from the search field.
   * `exact` means the field is only that link, so the view rule does not apply.
   */
  pr_link?: { owner: string; name: string; number: number; exact: boolean } | null;
}

/** A section header (`row` null) or a row inside `section`. */
export interface PageEntry {
  section: string;
  row: ListRow | null;
}

export interface PageSection {
  key: string;
  title: string;
  project_id: number | null;
  /** Rows matching the filters and search in this section, loaded or not. */
  count: number;
  /** Every matching id, for select-all and the section checkbox. */
  ids: number[];
}

export interface PageSummary {
  open: number;
  finished: number;
  unassigned: number;
  live_projects: number;
}

export interface PageDto {
  entries: PageEntry[];
  /** Every section in order, including ones whose entries are not loaded yet. */
  sections: PageSection[];
  next_cursor: string | null;
  summary: PageSummary;
  /** Rows in the view before menu filters and search, for the empty state. */
  in_view: number;
  /** Org filter options with counts over every synced row. */
  orgs: { name: string; count: number }[];
  /** Repositories in this view, counted after the other menu filters, search, and the quick filter. */
  repos: { name: string; count: number }[];
  /** Reviewer teams in this view, ignoring the team filter itself. */
  teams: { slug: string; name: string; count: number }[];
  /** Rows in that set with no pending team reviewer. */
  no_team: number;
  /** Assignees in this view, ignoring the assignee filter itself. */
  assignees: { login: string; name: string; count: number }[];
  /** Rows in that set with nobody assigned. */
  unassigned: number;
  /** Rows per quick filter, over the menu filters and search but ignoring the quick filter. */
  quick: Record<QuickFilter, number>;
  /** Unread rows in this snooze scope after the other filters, including the quick filter. */
  attention: number;
  /** Snoozed rows that pass the other filters. Stable when the Snoozed chip toggles. */
  snoozed_count: number;
  /** Where else the search matches, so an empty result can point there. Null without a query. */
  elsewhere: Elsewhere | null;
}

export interface Elsewhere {
  /** Matches in the other nav views, same open/archived scope, before menu filters. */
  views: { view_key: string; count: number }[];
  /** Matches in this view hidden by the menu or quick filters. */
  filtered: number;
  /** Matches in this view that pass the filters but are merged, closed, or only in archived projects. */
  finished: number;
}

/** Nav views that list rows by involvement, in sidebar order. */
const NAV_VIEWS = ["mine", "to_review"] as const;

/** Row plus the fields only search needs. The backend keeps them in SQLite. */
export type SearchRow = ListRow & { body?: string };

interface Cursor {
  o: number;
  s: string;
  r: number | null;
}

export function encodeCursor(cursor: Cursor): string {
  return JSON.stringify(cursor);
}

function decodeCursor(value: string | null): Cursor | null {
  if (!value) {
    return null;
  }
  try {
    const raw = JSON.parse(value) as Partial<Cursor>;
    return typeof raw.o === "number" && typeof raw.s === "string" ? { o: raw.o, s: raw.s, r: typeof raw.r === "number" ? raw.r : null } : null;
  } catch {
    return null;
  }
}

/** Local day boundaries the backend uses for Today / This week / Older. */
export function dayBounds(now: Date): { day_start: string; week_start: string } {
  const start = new Date(now);
  start.setHours(0, 0, 0, 0);
  const week = new Date(start);
  week.setDate(week.getDate() - 6);
  return { day_start: start.toISOString(), week_start: week.toISOString() };
}

/**
 * The count beside Select all: the rows that checkbox selects.
 * `N open PRs` when every row is open, and `N PRs` when merged or closed rows
 * are in the selection. A selection reads `N of M selected`.
 */
export function selectionCountText(selectable: number, finished: number, selected: number, hiddenSelected: number): string {
  if (selected === 0 && hiddenSelected === 0) {
    const noun = selectable === 1 ? "PR" : "PRs";
    return finished > 0 ? `${selectable} ${noun}` : `${selectable} open ${noun}`;
  }
  return `${selected} of ${selectable} selected`;
}

/** Header subtitle (§8.2) from backend counts: "5 open PRs across 2 projects · 1 unassigned". */
export function summaryText(summary: PageSummary, viewKey: string, syncProgress: string | null = null, snoozed = false): string {
  const text = snoozed ? snoozedText(summary) : countsText(summary, viewKey);
  return syncProgress ? `${text} · ${syncProgress}` : text;
}

function snoozedText(summary: PageSummary): string {
  const count = summary.open + summary.finished;
  return `${count} snoozed ${count === 1 ? "PR" : "PRs"}`;
}

function countsText(summary: PageSummary, viewKey: string): string {
  const { open, finished, unassigned, live_projects: live } = summary;
  const extra = finished > 0 ? ` · ${finished} merged or closed` : "";
  const prs = `${open} open ${open === 1 ? "PR" : "PRs"}`;
  if (projectIdOf(viewKey) !== null) {
    return `${prs} in this project${extra}`;
  }
  if (open === 0 && finished === 0) {
    return viewKey === "to_review" ? "No reviews requested from you" : "No open PRs";
  }
  const base = `${prs} across ${live} ${live === 1 ? "project" : "projects"}${extra}`;
  return unassigned > 0 && live > 0 ? `${base} · ${unassigned} unassigned` : base;
}

/** Every id across sections, once. */
export function pageIds(sections: readonly PageSection[]): number[] {
  return [...new Set(sections.flatMap((section) => section.ids))];
}

/**
 * Reference implementation of the backend `list_page` command, used by the
 * browser preview and tests. `app/src-tauri/src/listing.rs` must agree.
 */
export function pageFromRows(rows: readonly SearchRow[], projects: readonly ProjectDto[], request: PageRequest): PageDto {
  const viewer = request.viewer_login ?? "";
  request = { ...request, viewer_login: viewer, filters: resolveViewer(request.filters, viewer) };
  const filters = { ...request.filters, exclude_my_prs: inReviewScope(request.view_key, request.view_parent) && excludeMyPrsOn(request.filters, true) };
  const now = new Date(request.now);
  const githubIds = request.github_ids ?? null;
  const rule = analyzeViewRule(request.view_rule ?? "");
  const toolbarGithub = request.filters.github.trim() !== "";
  const anyState = request.github_any_state === true || (!toolbarGithub && rule.showsFinished);
  const due = new Set(request.due_ids ?? []);
  const link = request.pr_link ?? null;
  const exact = link?.exact === true;
  const member = (row: SearchRow) => inMembership(row, request, githubIds, due, rule, toolbarGithub);
  const nav = exact ? rows.filter((row) => link !== null && linkMatches(row, link)) : rows.filter(member);
  const viewed = exact ? nav : nav.filter((row) => scopeRow(row, projects, filters, anyState));
  const scoped = exact ? viewed : viewed.filter((row) => inAttention(row, filters));
  const terms = exact ? [] : normalizeSearch(`${request.query} ${rule.text}`).split(/\s+/).filter((term) => term.length > 0);
  const matched = exact
    ? scoped
    : scoped.filter((row) => passesMenu(row, filters, now, viewer) && matchesTerms(row, projects, terms) && (link === null || linkMatches(row, link)) && matchesOwnerTeams(row, filters.search ?? ""));
  const quick = Object.fromEntries(QUICK_FILTERS.map((key) => [key, matched.filter((row) => quickMatches(row, key)).length])) as Record<QuickFilter, number>;
  const shown = !exact && filters.quick ? matched.filter((row) => quickMatches(row, filters.quick as QuickFilter)) : matched;

  const live = displayed(projects, filters);
  const liveIds = new Set(live.map((project) => project.id));
  const open = shown.filter((row) => row.state === "open").length;
  const summary: PageSummary = {
    open,
    finished: shown.length - open,
    unassigned: shown.filter((row) => !row.project_ids.some((id) => liveIds.has(id))).length,
    live_projects: live.length,
  };

  // Starred rows are pinned above the rest. `sort:` keeps GitHub's order.
  // Any other query sorts the returned rows with the view's ordering.
  const followQuery = githubIds !== null && sortLocksOrder(toolbarGithub ? filters.github : rule.github);
  const ordered = [...shown].sort((left, right) => {
    const starred = Number(right.starred) - Number(left.starred);
    if (starred !== 0) {
      return starred;
    }
    if (followQuery && githubIds) {
      return githubIds.indexOf(left.id) - githubIds.indexOf(right.id);
    }
    return compare(left, right, request.ordering, request.direction, {
      viewKey: request.view_key,
      now,
      sla: {
        hours: request.review_sla_hours ?? DEFAULT_REVIEW_SLA.hours,
        workingDays: request.review_sla_working_days ?? false,
      },
    });
  });
  const keepEmpty = keptEmpty(live, request.view_key, filters, terms.length > 0 || exact);
  const marks = stackMarks(rows);
  const groups = group(ordered, live, request, keepEmpty, marks);
  const collapsed = new Set(request.collapsed);
  const stream: PageEntry[] = [];
  for (const section of groups) {
    stream.push({ section: section.key, row: null });
    if (!collapsed.has(section.key)) {
      for (const row of section.rows) {
        const listed = listRow(row);
        stream.push({ section: section.key, row: { ...listed, stack: marks.get(row.id) ?? null } });
      }
    }
  }
  const start = resume(stream, decodeCursor(request.cursor));
  const limit = Math.max(1, request.limit);
  const entries = stream.slice(start, start + limit);
  const end = start + entries.length;
  const last = entries[entries.length - 1];
  const orgCounts = new Map<string, number>();
  for (const row of rows) {
    orgCounts.set(row.owner, (orgCounts.get(row.owner) ?? 0) + 1);
  }
  return {
    entries,
    sections: groups.map((section) => ({
      key: section.key,
      title: section.title,
      project_id: section.projectId,
      count: section.rows.length,
      ids: section.rows.map((row) => row.id),
    })),
    next_cursor: end < stream.length && last ? encodeCursor({ o: end, s: last.section, r: last.row?.id ?? null }) : null,
    summary,
    in_view: scoped.length,
    orgs: [...orgCounts.entries()].sort(([left], [right]) => (left < right ? -1 : left > right ? 1 : 0)).map(([name, count]) => ({ name, count })),
    repos: repoChoices(scoped, filters, projects, terms, now, viewer),
    ...peopleChoices(scoped, filters, projects, terms, now, viewer),
    quick,
    attention: attentionCount(scoped, filters, projects, terms, now, viewer),
    snoozed_count: snoozedCount(viewed, filters, projects, terms, now, viewer),
    elsewhere: !exact && terms.length > 0 ? elsewhereFor(rows, projects, request, terms, now, member, viewer) : null,
  };
}

/** Snoozed rows leave the default list. The Snoozed chip shows only those rows. */
function inAttention(row: ListRow, filters: Filters): boolean {
  return filters.snoozed ? row.snoozed : !row.snoozed;
}

function attentionCount(scoped: readonly SearchRow[], filters: Filters, projects: readonly ProjectDto[], terms: readonly string[], now: Date, viewer: string): number {
  const cleared = { ...filters, unread: false };
  return scoped.filter((row) => passesMenu(row, cleared, now, viewer) && matchesTerms(row, projects, terms) && (!filters.quick || quickMatches(row, filters.quick)) && row.unread).length;
}

function snoozedCount(viewed: readonly SearchRow[], filters: Filters, projects: readonly ProjectDto[], terms: readonly string[], now: Date, viewer: string): number {
  return viewed.filter((row) => row.snoozed && passesMenu(row, filters, now, viewer) && matchesTerms(row, projects, terms) && (!filters.quick || quickMatches(row, filters.quick))).length;
}

/** First casing wins. A selected repository missing from the view stays, at count 0. */
function resolveViewer(filters: Filters, viewer: string): Filters {
  if (!filters.assignees.some((login) => login.toLowerCase() === "@me")) {
    return filters;
  }
  return { ...filters, assignees: filters.assignees.map((login) => (login.toLowerCase() === "@me" ? viewer : login)) };
}

function peopleChoices(
  scoped: readonly SearchRow[],
  filters: Filters,
  projects: readonly ProjectDto[],
  terms: readonly string[],
  now: Date,
  viewer: string,
): Pick<PageDto, "teams" | "no_team" | "assignees" | "unassigned"> {
  const teamFilters = { ...filters, teams: [], no_team: false };
  const assigneeFilters = { ...filters, assignees: [], unassigned: false };
  const passes = (row: SearchRow, menu: Filters) => passesMenu(row, menu, now, viewer) && matchesTerms(row, projects, terms) && (!filters.quick || quickMatches(row, filters.quick));
  const teams = new Map<string, { slug: string; name: string; count: number }>();
  let noTeam = 0;
  for (const row of scoped) {
    if (!passes(row, teamFilters)) {
      continue;
    }
    const pending = teamFilterCandidates(row);
    if (pending.length === 0) {
      noTeam += 1;
    }
    for (const reviewer of pending) {
      const key = reviewer.login.toLowerCase();
      const current = teams.get(key);
      if (!current) {
        teams.set(key, { slug: reviewer.login, name: reviewer.name ?? "", count: 1 });
      } else {
        current.count += 1;
        if (current.name === "" && reviewer.name) {
          current.name = reviewer.name;
        }
      }
    }
  }
  // A chosen team stays in the menu with a zero count. A bare slug or name
  // that already matches a listed team does not add a second, empty choice.
  for (const team of filters.teams) {
    const key = team.toLowerCase();
    const listed = [...teams.values()].some((have) => teamMatches(have.slug, team, have.name));
    if (!teams.has(key) && !listed) {
      teams.set(key, { slug: team, name: "", count: 0 });
    }
  }
  const assignees = new Map<string, { login: string; name: string; count: number }>();
  let unassigned = 0;
  for (const row of scoped) {
    if (!passes(row, assigneeFilters)) {
      continue;
    }
    const people = row.assignees ?? [];
    if (people.length === 0) {
      unassigned += 1;
    }
    for (const person of people) {
      const key = person.login.toLowerCase();
      const current = assignees.get(key);
      if (!current) {
        assignees.set(key, { login: person.login, name: person.name ?? "", count: 1 });
      } else {
        current.count += 1;
        if (current.name === "" && person.name) {
          current.name = person.name;
        }
      }
    }
  }
  for (const login of filters.assignees) {
    if (login === "" || login.toLowerCase() === "@me") {
      continue;
    }
    const key = login.toLowerCase();
    if (!assignees.has(key)) {
      assignees.set(key, { login, name: "", count: 0 });
    }
  }
  const byName = (left: string, right: string) => left.toLowerCase().localeCompare(right.toLowerCase());
  return {
    teams: [...teams.values()].sort((left, right) => byName(left.slug, right.slug)),
    no_team: noTeam,
    assignees: [...assignees.values()].sort((left, right) => byName(left.login, right.login)),
    unassigned,
  };
}

function repoChoices(scoped: readonly SearchRow[], filters: Filters, projects: readonly ProjectDto[], terms: readonly string[], now: Date, viewer: string): { name: string; count: number }[] {
  const cleared = { ...filters, repos: [] };
  const counts = new Map<string, { name: string; count: number }>();
  const touch = (name: string, hit: boolean) => {
    const trimmed = name.trim();
    if (!trimmed) {
      return;
    }
    const key = trimmed.toLowerCase();
    const current = counts.get(key);
    if (!current) {
      counts.set(key, { name: trimmed, count: hit ? 1 : 0 });
    } else if (hit) {
      current.count += 1;
    }
  };
  for (const row of scoped) {
    const hit = passesMenu(row, cleared, now, viewer) && matchesTerms(row, projects, terms) && (!filters.quick || quickMatches(row, filters.quick));
    touch(row.repo, hit);
  }
  for (const name of filters.repos) {
    touch(name, false);
  }
  return [...counts.values()].sort((left, right) => left.name.toLowerCase().localeCompare(right.name.toLowerCase()) || (left.name < right.name ? -1 : left.name > right.name ? 1 : 0));
}

/** `member` is the view's own membership, the same test the page uses. */
function elsewhereFor(rows: readonly SearchRow[], projects: readonly ProjectDto[], request: PageRequest, terms: readonly string[], now: Date, member: (row: SearchRow) => boolean, viewer: string): Elsewhere {
  const filters = { ...request.filters, exclude_my_prs: inReviewScope(request.view_key, request.view_parent) && excludeMyPrsOn(request.filters, true) };
  const found = rows.filter((row) => !row.hidden && matchesTerms(row, projects, terms));
  const passes = (row: SearchRow) => passesMenu(row, filters, now, viewer) && (!filters.quick || quickMatches(row, filters.quick));
  const here = found.filter((row) => member(row) && inAttention(row, filters));
  return {
    views: NAV_VIEWS.filter((key) => key !== request.view_key).map((key) => ({
      view_key: key,
      count: rowsForView(found, key).filter((row) => scopeRow(row, projects, filters) && inAttention(row, filters)).length,
    })),
    filtered: here.filter((row) => scopeRow(row, projects, filters) && !passes(row)).length,
    finished: here.filter((row) => !scopeRow(row, projects, filters) && passes(row)).length,
  };
}

function parsePrLinkCandidate(raw: string): { owner: string; repo: string; number: number } | null {
  const trimmed = raw.trim();
  const urlMatch = /^(?:https?:\/\/)?github\.com\/([^/\s]+)\/([^/\s]+)\/pull\/(\d+)(?:[/?#].*)?$/i.exec(trimmed);
  if (urlMatch) {
    return { owner: urlMatch[1].toLowerCase(), repo: urlMatch[2].toLowerCase(), number: Number(urlMatch[3]) };
  }
  const refMatch = /^([^/\s]+)\/([^/\s#]+)#(\d+)$/.exec(trimmed);
  if (refMatch) {
    return { owner: refMatch[1].toLowerCase(), repo: refMatch[2].toLowerCase(), number: Number(refMatch[3]) };
  }
  return null;
}

/** Linked-PR candidates for a project: open, visible, not linked, matching (or newest when blank). */
export function candidatesFromRows(rows: readonly SearchRow[], projects: readonly ProjectDto[], linked: ReadonlySet<number>, query: string, limit: number): ListRow[] {
  const prLink = parsePrLinkCandidate(query);
  const terms = prLink ? [] : normalizeSearch(query).split(/\s+/).filter((term) => term.length > 0);
  const exact = prLink ? String(prLink.number) : query.trim().replace(/^#/, "");
  return rows
    .filter((row) => {
      if (linked.has(row.id) || row.hidden || row.state !== "open") {
        return false;
      }
      if (prLink) {
        return row.number === prLink.number && row.repo.toLowerCase() === `${prLink.owner}/${prLink.repo}`;
      }
      return terms.length === 0 || matchesTerms(row, projects, terms);
    })
    .sort((left, right) => Number(String(right.number) === exact) - Number(String(left.number) === exact) || compare(left, right, "updated", "desc"))
    .slice(0, limit)
    .map(listRow);
}

function listRow(row: SearchRow): ListRow {
  const { body: _body, ...rest } = row;
  void _body;
  return rest;
}

/** The same stack mark `list_page` and `rows_by_id` attach, from every stored row. */
export function rowWithStack(rows: readonly SearchRow[], row: SearchRow): ListRow {
  return { ...listRow(row), stack: stackMarks(rows).get(row.id) ?? null };
}

function resume(stream: readonly PageEntry[], cursor: Cursor | null): number {
  if (!cursor) {
    return 0;
  }
  const at = stream.findIndex((entry) => entry.section === cursor.s && (entry.row?.id ?? null) === cursor.r);
  return at >= 0 ? at + 1 : Math.min(cursor.o, stream.length);
}

function rowsForView(rows: readonly SearchRow[], viewKey: string): SearchRow[] {
  if (viewKey === "mine") {
    return rows.filter((row) => (row.involvement & AUTHOR) !== 0);
  }
  if (viewKey === "to_review") {
    return rows.filter((row) => (row.involvement & REVIEW_REQUESTED) !== 0);
  }
  const project = projectIdOf(viewKey);
  if (project !== null) {
    return rows.filter((row) => row.project_ids.includes(project));
  }
  return [...rows];
}

/** Title, description, repo, #number, author, branch, and linked project names. */
export function matchesTerms(row: SearchRow, projects: readonly ProjectDto[], terms: readonly string[]): boolean {
  if (terms.length === 0) {
    return true;
  }
  const text = normalizeSearch([row.title, `${row.repo}`, `#${row.number}`, row.author_login, row.head_ref, row.body ?? ""].join("\n"));
  const names = projects.filter((project) => row.project_ids.includes(project.id)).map((project) => normalizeSearch(project.name));
  return terms.every((term) => text.includes(term) || names.some((name) => name.includes(term)));
}

function displayed(projects: readonly ProjectDto[], filters: Filters): ProjectDto[] {
  return projects
    .filter((project) => filters.archived || !project.archived)
    .slice()
    .sort((left, right) => left.sort_order - right.sort_order || (left.name < right.name ? -1 : left.name > right.name ? 1 : 0));
}

function keptEmpty(live: readonly ProjectDto[], viewKey: string, filters: Filters, searching: boolean): Set<number> {
  if (searching || filtersActive(filters)) {
    return new Set();
  }
  const current = projectIdOf(viewKey);
  if (current !== null) {
    return new Set([current]);
  }
  // To review, Bumps due, and custom views list only matching PRs; empty projects are noise.
  if (viewKey === "to_review" || viewKey === "bumps_due" || viewKey.startsWith("custom:")) {
    return new Set();
  }
  return new Set(live.map((project) => project.id));
}

function inMembership(
  row: SearchRow,
  request: PageRequest,
  githubIds: number[] | null,
  due: ReadonlySet<number>,
  rule: ReturnType<typeof analyzeViewRule>,
  toolbarGithub: boolean,
): boolean {
  // A toolbar qualifier replaces membership once its ids arrive. Before that,
  // the list stays the view.
  if (toolbarGithub && githubIds) {
    return githubIds.includes(row.id) && matchesOwnerTeams(row, request.filters.search ?? "");
  }
  if (rule.empty) {
    return githubIds ? githubIds.includes(row.id) : rowsForView([row], request.view_key).length === 1;
  }
  if (rule.invalid) {
    return false;
  }
  if (rule.fullyLocal) {
    return matchesLocalRule(row, due.has(row.id), request.view_rule ?? "", request.viewer_login ?? "");
  }
  return (
    (githubIds?.includes(row.id) ?? false) &&
    matchesBumpOnly(due.has(row.id), request.view_rule ?? "") &&
    matchesOwnerTeams(row, request.view_rule ?? "")
  );
}

interface Group {
  key: string;
  title: string;
  projectId: number | null;
  rows: SearchRow[];
}

function stackMarks(rows: readonly SearchRow[]): Map<number, StackPlace> {
  const stateOf = (state: string): StackState => (state === "merged" || state === "closed" ? state : "open");
  return stackIndex(
    rows.map((row) => ({
      id: row.id,
      repo: row.repo,
      number: row.number,
      state: stateOf(row.state),
      head_ref: row.head_ref,
      base_ref: row.base_ref ?? "",
    })),
  ).places;
}

/** One section per stack, members bottom to top. Everything else is "Not stacked". */
function groupStacks(rows: readonly SearchRow[], marks: ReadonlyMap<number, StackPlace>): Group[] {
  const index = new Map(rows.map((row, at) => [row.id, at]));
  const buckets = new Map<number, SearchRow[]>();
  const plain: SearchRow[] = [];
  for (const row of rows) {
    const mark = marks.get(row.id);
    if (!mark) {
      plain.push(row);
      continue;
    }
    const bucket = buckets.get(mark.root_id);
    if (bucket) {
      bucket.push(row);
    } else {
      buckets.set(mark.root_id, [row]);
    }
  }
  const roots = [...buckets.keys()].sort((left, right) => {
    const rank = (root: number) => index.get(root) ?? Math.min(...(buckets.get(root) ?? []).map((row) => index.get(row.id) ?? Number.MAX_SAFE_INTEGER));
    return rank(left) - rank(right);
  });
  const groups: Group[] = roots.map((root) => {
    const members = [...(buckets.get(root) ?? [])].sort((left, right) => (marks.get(left.id)?.position ?? 0) - (marks.get(right.id)?.position ?? 0));
    const number = marks.get(root)?.root_number ?? members.map((row) => marks.get(row.id)?.root_number).find((value) => value !== undefined) ?? 0;
    return { key: `stack:${root}`, title: `Stack · #${number}`, projectId: null, rows: members };
  });
  if (plain.length > 0) {
    groups.push({ key: "unstacked", title: "Not stacked", projectId: null, rows: plain });
  }
  return groups;
}

function group(rows: readonly SearchRow[], live: readonly ProjectDto[], request: PageRequest, keepEmpty: ReadonlySet<number>, marks: ReadonlyMap<number, StackPlace>): Group[] {
  switch (request.grouping) {
    case "project": {
      const ids = new Set(live.map((project) => project.id));
      const sections: Group[] = live
        .map((project) => ({ key: `project:${project.id}`, title: project.name, projectId: project.id, rows: rows.filter((row) => row.project_ids.includes(project.id)) }))
        .filter((section) => section.rows.length > 0 || keepEmpty.has(section.projectId));
      const unassigned = rows.filter((row) => !row.project_ids.some((id) => ids.has(id)));
      if (unassigned.length > 0) {
        const section = { key: "unassigned", title: "Unassigned", projectId: null, rows: unassigned };
        // My PRs puts Unassigned first (PRs still to sort); other views keep it last (as `listing::page`).
        if (request.view_key === "mine") {
          sections.unshift(section);
        } else {
          sections.push(section);
        }
      }
      return sections;
    }
    case "repository":
      return groupBy(rows, (row) => row.repo);
    case "org":
      return groupBy(rows, (row) => row.owner);
    case "status":
      return groupBy(rows, (row) => statusTitle(row.readiness));
    case "stack":
      return groupStacks(rows, marks);
    case "updated": {
      const day = new Date(request.day_start).getTime();
      const week = new Date(request.week_start).getTime();
      const bucket = (row: SearchRow) => {
        const at = new Date(row.updated_at).getTime();
        return at >= day ? "Today" : at >= week ? "This week" : "Older";
      };
      return ["Today", "This week", "Older"]
        .map((title) => ({ key: title, title, projectId: null, rows: rows.filter((row) => bucket(row) === title) }))
        .filter((section) => section.rows.length > 0);
    }
    default: {
      const unreachable: never = request.grouping;
      return unreachable;
    }
  }
}

function groupBy(rows: readonly SearchRow[], keyOf: (row: SearchRow) => string): Group[] {
  const order: string[] = [];
  const buckets = new Map<string, SearchRow[]>();
  for (const row of rows) {
    const key = keyOf(row);
    const bucket = buckets.get(key);
    if (bucket) {
      bucket.push(row);
    } else {
      order.push(key);
      buckets.set(key, [row]);
    }
  }
  return order.map((key) => ({ key, title: key, projectId: null, rows: buckets.get(key) ?? [] }));
}

function statusTitle(readiness: ListRow["readiness"]): string {
  return readiness === "ready" ? "Ready" : readiness === "blocked" ? "Blocked" : "Unknown";
}

/** What the "Needs attention" rank depends on besides the row. */
interface RankContext {
  viewKey: string;
  now: Date;
  sla?: ReviewSla;
}

function compare(left: ListRow, right: ListRow, ordering: Ordering, direction: Direction, context: RankContext = { viewKey: "mine", now: new Date(0) }): number {
  const sign = direction === "asc" ? 1 : -1;
  const delta = rank(left, ordering, context) - rank(right, ordering, context);
  return delta !== 0 ? delta * sign : left.id - right.id;
}

function rank(row: ListRow, ordering: Ordering, context: RankContext): number {
  switch (ordering) {
    case "attention":
      // Descending: the most urgent next action first, the oldest PR first within it.
      return attentionRank(row, context.viewKey, context.now, context.sla);
    case "updated":
      return new Date(row.updated_at).getTime();
    case "created":
      return new Date(row.created_at).getTime();
    case "slack":
      return row.slack ? new Date(row.slack.requested_at).getTime() : 0;
    case "readiness":
      return row.readiness === "ready" ? 0 : row.readiness === "unknown" ? 1 : 2;
    case "number":
      return row.number;
    case "waiting": {
      // Descending: the longest wait first, rows not waiting last.
      const since = waitingSince(row);
      return since === null ? Number.MIN_SAFE_INTEGER : -since;
    }
    case "bumped":
      return row.slack ? new Date(row.slack.last_bumped_at ?? row.slack.requested_at).getTime() : 0;
    default: {
      const unreachable: never = ordering;
      return unreachable;
    }
  }
}
