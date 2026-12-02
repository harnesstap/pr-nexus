import { expect, test } from "vitest";
import type { BulkResult, ProjectDto } from "../api";
import {
  bulkIds,
  bulkToast,
  sentToast,
  checkState,
  defaultFilters,
  filtersActive,
  slackStatus,
  threadsLabel,
  dragIds,
  parseDragIds,
  hiddenSelectedCount,
  toggleGlobal,
  visibleSelection,
  listHidesClosed,
  liveLabel,
  parseViewState,
  renameError,
  syncLabel,
  reviewsLabel,
  moreReviews,
  remoteFilterKey,
  remoteReviewFilter,
  reviewsFor,
  toggleParent,
} from "./model";

const auth: ProjectDto = { id: 1, name: "Auth", color: "#7c5cbf", archived: false, description: "", sort_order: 0 , jira_links: [] };
const billing: ProjectDto = {
  id: 2,
  name: "Billing",
  color: "#3f6f8f",
  archived: false,
  description: "",
  sort_order: 1, jira_links: [] };

test("section and global checkboxes derive none, partial, and all", () => {
  const ids = [1, 2, 3];
  expect(checkState(ids, new Set())).toBe("none");
  expect(checkState(ids, new Set([2]))).toBe("partial");
  expect(checkState(ids, new Set([1, 2, 3]))).toBe("all");
  expect(checkState([], new Set([1]))).toBe("none");
});

test("a parent toggle selects or clears only the visible children", () => {
  const visible = [1, 2];
  const selected = toggleParent(visible, new Set([9]));
  expect([...selected].sort()).toEqual([1, 2, 9]);
  const cleared = toggleParent(visible, selected);
  expect([...cleared]).toEqual([9]);
  const fromPartial = toggleParent(visible, new Set([1]));
  expect([...fromPartial].sort()).toEqual([1, 2]);
});

test("bulk ids dedupe and the hidden-selected count ignores visible rows", () => {
  const selected = new Set([4, 4, 9, 2]);
  expect(bulkIds(selected)).toEqual([2, 4, 9]);
  expect(hiddenSelectedCount(selected, [2, 4])).toBe(1);
});

test("rename rejects an empty or duplicate name and Unassigned is not a project", () => {
  expect(renameError("  ", [auth], auth.id)).toMatch(/empty/);
  expect(renameError("Billing", [auth, billing], auth.id)).toMatch(/already exists/);
  expect(renameError("  Auth v2  ", [auth, billing], auth.id)).toBeNull();
});

test("saved view state round-trips", () => {
  const saved = parseViewState(
    JSON.stringify({ grouping: "status", ordering: "number", direction: "asc", filters: { slack: ["bumped"] } }),
  );
  expect(saved.grouping).toBe("status");
  expect(saved.ordering).toBe("number");
  expect(saved.filters.slack).toEqual(["bumped"]);
  expect(saved.show.threads).toBe(true);
  expect(parseViewState("not json").grouping).toBe("project");
  expect(parseViewState(JSON.stringify({ filters: { quick: "ready" } })).filters.quick).toBe("ready");
  expect(parseViewState(JSON.stringify({ filters: { quick: "bogus" } })).filters.quick).toBeNull();
  expect(parseViewState(null).filters.quick).toBeNull();
  expect(parseViewState(JSON.stringify({ filters: { repos: [" acme/widgets ", "Acme/Widgets", "", "acme-labs/widgets"] } })).filters.repos).toEqual([
    "acme/widgets",
    "acme-labs/widgets",
  ]);
  const withQuery = parseViewState(JSON.stringify({ filters: { github: "  is:pr author:octocat  " } }));
  expect(withQuery.filters.search).toBe("is:pr author:octocat");
  expect(withQuery.filters.github).toBe("is:pr author:octocat");
  expect(filtersActive(withQuery.filters)).toBe(true);
  expect(parseViewState(JSON.stringify({ filters: { github: 4 } })).filters.github).toBe("");
  expect(parseViewState(JSON.stringify({ filters: { github: 4 } })).filters.search).toBe("");
  expect(listHidesClosed(null)).toBe(true);
  expect(listHidesClosed(true)).toBe(true);
  expect(listHidesClosed(false)).toBe(false);
  expect(parseViewState(null).filters.github).toBe("");
  expect(parseViewState(null).filters.search).toBe("");
  const long = `is:pr ${"a".repeat(1100)}`;
  const capped = parseViewState(JSON.stringify({ filters: { github: long } }));
  expect(capped.filters.search.length).toBe(1024);
  expect(capped.filters.github).toBe("is:pr");
});

test("a saved view merges the old GitHub query and local search into one field", () => {
  const legacyLocal = parseViewState(JSON.stringify({ filters: { github: "author:me", query: "passkeys" } }));
  expect(legacyLocal.filters.search).toBe("author:me passkeys");
  expect(legacyLocal.filters.github).toBe("author:me");
  const legacySearch = parseViewState(JSON.stringify({ query: "floor", filters: { github: "is:open" } }));
  expect(legacySearch.filters.search).toBe("is:open floor");
  expect(legacySearch.filters.github).toBe("is:open");
  const separate = parseViewState(JSON.stringify({ filters: { github: "author:me", search: "passkeys" } }));
  expect(separate.filters.search).toBe("author:me passkeys");
  expect(separate.filters.github).toBe("author:me");
  const already = parseViewState(JSON.stringify({ filters: { search: "author:me passkeys", github: "author:me" } }));
  expect(already.filters.search).toBe("author:me passkeys");
  expect(already.filters.github).toBe("author:me");
  expect(filtersActive(parseViewState(JSON.stringify({ filters: { search: "passkeys" } })).filters)).toBe(false);
  expect(filtersActive(already.filters)).toBe(true);
});

test("demo mode shows a neutral sync label instead of an error", () => {
  const now = new Date("2026-10-26T00:00:00Z");
  const demo = { phase: "demo", message: "Demo data · sync disabled", synced_at: null, paused: false, revision: 0 };
  expect(syncLabel(demo, now)).toBe("Demo data · sync off");
  expect(syncLabel({ ...demo, phase: "error", message: "Sync failed · boom" }, now)).toBe(
    "Sync failed · boom",
  );
});

test("syncing shows the running count once the first page is stored", () => {
  const now = new Date("2026-10-26T00:00:00Z");
  const base = { phase: "syncing", message: "Syncing…", synced_at: null, paused: false, revision: 0 };
  expect(syncLabel(base, now)).toBe("Syncing…");
  expect(syncLabel({ ...base, message: "Syncing… 340 so far" }, now)).toBe("Syncing… 340 so far");
  expect(syncLabel({ ...base, message: "Synced · 12 pull requests" }, now)).toBe("Syncing…");
});

test("an incremental pass keeps its updated count next to the age", () => {
  const now = new Date("2026-10-26T00:02:00Z");
  const base = { phase: "ok", message: "Synced · 3 updated", synced_at: "2026-10-26T00:00:00Z", paused: false, revision: 4 };
  expect(syncLabel(base, now)).toMatch(/^Synced · 3 updated · /);
  expect(syncLabel({ ...base, message: "Synced · 0 updated" }, now)).not.toMatch(/updated/);
  expect(syncLabel({ ...base, message: "Synced · 120 pull requests" }, now)).not.toMatch(/pull requests/);
});

test("slack status prefers the latest bump and threads label explains the count", () => {
  const now = new Date("2026-10-26T12:00:00Z");
  const slack = {
    workspace: "team",
    channel_id: "C1",
    channel_name: "reviews",
    permalink: null,
    root_ts: "1.0",
    source: "app",
    bump_count: 0,
    last_bumped_at: null,
    requested_at: "2026-10-24T12:00:00Z",
  };
  expect(slackStatus(null, now)).toBeNull();
  expect(slackStatus(slack, now)).toEqual({ label: "Requested · 2d ago", title: "team · #reviews · requested 2d ago", workspace: "team", disabled: false });
  // The team name wins over the domain, and a disabled workspace says so.
  const labs = { ...slack, workspace: "acme", team_id: "T0ACME0002", workspace_name: "Acme Labs", workspace_disabled: true };
  expect(slackStatus(labs, now)).toEqual({
    label: "Requested · 2d ago",
    title: "Acme Labs · #reviews · requested 2d ago · workspace disabled in Settings → Slack",
    workspace: "Acme Labs",
    disabled: true,
  });
  expect(sentToast({ ...labs, workspace_disabled: false })).toEqual({ text: "Review requested in Acme Labs · #reviews", link: null });
  expect(slackStatus({ ...slack, bump_count: 1, last_bumped_at: "2026-10-26T07:00:00Z" }, now)?.label).toBe("Bumped · 5h ago");
  expect(sentToast(slack)).toEqual({ text: "Review requested in team · #reviews", link: null });
  const dm = { ...slack, channel_id: "D0123456789", channel_name: "D0123456789", permalink: "https://acme.slack.com/archives/D0123456789/p1", bump_count: 1 };
  expect(sentToast(dm)).toEqual({ text: "Bumped in team · DM", link: "https://acme.slack.com/archives/D0123456789/p1" });
  expect(threadsLabel(2, 5)).toEqual({ text: "2", title: "2 unresolved of 5 review threads" });
  expect(threadsLabel(120, 130).text).toBe("100+");
});

test("dragging a selected row carries the selection", () => {
  expect(dragIds(3, new Set([2, 3]))).toEqual([2, 3]);
  expect(dragIds(4, new Set([2, 3]))).toEqual([4]);
  expect(parseDragIds("[1,2.5,\"x\",3]")).toEqual([1, 3]);
  expect(parseDragIds("nope")).toEqual([]);
});

test("bulk toast counts outcomes and drops zero counts", () => {
  const outcome = (value: "sent" | "skipped" | "failed") => ({ outcome: value }) as BulkResult["results"][number];
  const done = (...values: ("sent" | "skipped" | "failed")[]) => ({ batch_id: "b", results: values.map(outcome), indicators: [], marked_ready: [] });
  expect(bulkToast(done("sent", "sent", "failed"))).toBe("Slack: 2 sent · 1 failed");
  expect(bulkToast(done("skipped"))).toBe("Slack: 1 skipped");
  expect(bulkToast(done())).toBe("Slack: nothing sent");
});

test("the live line says active with its last check, off, or why it is unavailable", () => {
  const now = new Date("2026-10-26T00:05:00Z");
  const base = { phase: "ok", message: "Synced", synced_at: null, paused: false, revision: 0 };
  expect(liveLabel(base, now)).toBeNull();
  expect(liveLabel({ ...base, live: { state: "demo", checked_at: null, detail: null } }, now)).toBeNull();
  expect(liveLabel({ ...base, live: { state: "active", checked_at: "2026-10-26T00:02:00Z", detail: null } }, now)).toBe(
    "Live updates on · checked 3m ago",
  );
  expect(liveLabel({ ...base, live: { state: "off", checked_at: null, detail: null } }, now)).toBe("Live updates off");
  const reason = "Live updates unavailable with this token type: falls back to periodic sync";
  expect(liveLabel({ ...base, live: { state: "unavailable", checked_at: null, detail: reason } }, now)).toBe(reason);
});

test("the Starred filter counts as active and passes only starred rows", () => {
  const filters = { ...defaultFilters(), starred: true };
  expect(filtersActive(defaultFilters())).toBe(false);
  expect(filtersActive(filters)).toBe(true);
});

test("per-stage sync messages show as they are", () => {
  const now = new Date();
  const base = { phase: "syncing", message: "", synced_at: null, revision: 0 } as unknown as Parameters<typeof syncLabel>[0];
  for (const message of ["Syncing my PRs… 12", "Checking my PRs… 10/132", "Rechecking stale PRs… 3"]) {
    expect(syncLabel({ ...base, message }, now)).toBe(message);
  }
});

test("the reviews label tracks the lazy review sync", () => {
  const ready = { state: "ready" as const, message: "", total: 412, loaded: 100, window: 100 };
  expect(reviewsLabel(undefined)).toBeNull();
  expect(reviewsLabel({ ...ready, state: "off" })).toBeNull();
  expect(reviewsLabel({ ...ready, state: "loading", message: "Checking reviews… 20/100" })).toBe("Checking reviews… 20/100");
  expect(reviewsLabel({ ...ready, state: "loading", message: "" })).toBe("Loading reviews…");
  expect(reviewsLabel(ready)).toBe("100 of 412 loaded");
  expect(reviewsLabel({ ...ready, total: 100 })).toBeNull();
  expect(moreReviews(ready)).toBe(true);
  expect(moreReviews({ ...ready, loaded: 412 })).toBe(false);
});

test("the global toggle clears hidden selections when unchecked; visibleSelection drops them", () => {
  const selected = new Set([1, 2, 3]);
  expect([...visibleSelection(selected, [2, 3])]).toEqual([2, 3]);
  expect(toggleGlobal([2, 3], selected).size).toBe(0);
  expect([...toggleGlobal([2, 3, 4], selected)].sort()).toEqual([1, 2, 3, 4]);
});

test("To review filters with a GitHub qualifier go to GitHub; the rest stays local", () => {
  expect(remoteReviewFilter(defaultFilters())).toBeNull();
  // Local only: Slack, starred, archived, "None" choices, readiness, two choices, local quick filters.
  for (const local of [
    { slack: ["requested" as const] },
    { starred: true },
    { archived: true },
    { reviews: ["none" as const] },
    { ci: ["none" as const] },
    { reviews: ["approved" as const, "changes_requested" as const] },
    { ci: ["passing" as const, "failing" as const] },
    { quick: "no_review" as const },
    { quick: "ci_trouble" as const },
    { statuses: ["draft" as const, "ready" as const] },
  ]) {
    expect(remoteReviewFilter({ ...defaultFilters(), ...local })).toBeNull();
  }
  const people = { teams: [] as string[], assignees: [] as string[], unassigned: false };
  expect(remoteReviewFilter({ ...defaultFilters(), orgs: ["acme-labs"] })).toEqual({ orgs: ["acme-labs"], repos: [], draft: null, review: null, ci: null, ...people });
  expect(remoteReviewFilter({ ...defaultFilters(), repos: ["acme/widgets", "not a repo"] })).toEqual({
    orgs: [],
    repos: ["acme/widgets", "not a repo"],
    draft: null,
    review: null,
    ci: null,
    ...people,
  });
  expect(remoteReviewFilter({ ...defaultFilters(), teams: ["acme/web-platform"] })).toEqual({
    orgs: [],
    repos: [],
    draft: null,
    review: null,
    ci: null,
    teams: ["acme/web-platform"],
    assignees: [],
    unassigned: false,
  });
  // No team ORs with a named team locally; `team-review-requested:` alone would drop the no-team rows.
  expect(remoteReviewFilter({ ...defaultFilters(), teams: ["acme/web-platform"], no_team: true })).toBeNull();
  expect(remoteReviewFilter({ ...defaultFilters(), teams: ["acme/web-platform"], no_team: true, orgs: ["acme"] })?.teams).toEqual([]);
  expect(remoteReviewFilter({ ...defaultFilters(), assignees: ["ada"], unassigned: true })?.assignees).toEqual(["ada"]);
  expect(remoteReviewFilter({ ...defaultFilters(), statuses: ["draft"] })?.draft).toBe(true);
  expect(remoteReviewFilter({ ...defaultFilters(), statuses: ["ready", "blocked"] })?.draft).toBe(false);
  expect(remoteReviewFilter({ ...defaultFilters(), reviews: ["review_required"] })?.review).toBe("required");
  expect(remoteReviewFilter({ ...defaultFilters(), reviews: ["changes_requested"] })?.review).toBe("changes_requested");
  expect(remoteReviewFilter({ ...defaultFilters(), ci: ["failing"] })?.ci).toBe("failure");
  expect(remoteReviewFilter({ ...defaultFilters(), ci: ["pending"] })?.ci).toBe("pending");
  expect(remoteReviewFilter({ ...defaultFilters(), quick: "draft" })?.draft).toBe(true);
  expect(remoteReviewFilter({ ...defaultFilters(), quick: "declined" })?.review).toBe("changes_requested");
  expect(remoteReviewFilter({ ...defaultFilters(), quick: "ready" })).toEqual({
    orgs: [],
    repos: [],
    draft: false,
    review: "approved",
    ci: "success",
    teams: [],
    assignees: [],
    unassigned: false,
  });
  // A menu choice wins over the quick filter's: the local pass narrows further.
  expect(remoteReviewFilter({ ...defaultFilters(), reviews: ["approved"], quick: "declined" })?.review).toBe("approved");
});

test("the remote filter key mirrors the backend's", () => {
  const filter = {
    orgs: ["acme-labs", "Acme"],
    repos: ["Acme/Widgets", "acme/widgets"],
    draft: false,
    review: "approved" as const,
    ci: "success" as const,
    teams: ["acme/web-platform"],
    assignees: ["@me", "Sam"],
    unassigned: false,
  };
  expect(remoteFilterKey(filter)).toBe(
    "acme,acme-labs|acme/widgets|draft:false review:approved status:success team-review-requested:acme/web-platform assignee:@me assignee:sam",
  );
  expect(remoteFilterKey({ orgs: [], repos: [], draft: null, review: null, ci: "failure", teams: [], assignees: [], unassigned: false })).toBe(
    "||status:failure",
  );
  expect(
    remoteFilterKey({ orgs: [], repos: [], draft: null, review: null, ci: null, teams: [], assignees: ["ada"], unassigned: true }),
  ).toBe("||");
});

test("a GitHub-side filter reports its own window", () => {
  const ready = { state: "ready" as const, message: "", total: 412, loaded: 100, window: 100 };
  const filtered = { key: "||status:failure", state: "ready" as const, message: "", total: 57, loaded: 40, window: 100, retry_at: null };
  const reviews = reviewsFor({ ...ready, filtered }, "||status:failure");
  expect(reviewsLabel(reviews)).toBe("40 of 57 loaded");
  expect(moreReviews(reviews)).toBe(true);
  expect(reviewsLabel(reviewsFor({ ...ready, filtered: { ...filtered, loaded: 57 } }, "||status:failure"))).toBeNull();
  expect(reviewsLabel(reviewsFor({ ...ready, filtered: { ...filtered, state: "loading" } }, "||status:failure"))).toBe("Searching GitHub…");
  // An answer for another filter is ignored: the bucket's own window shows.
  expect(reviewsLabel(reviewsFor({ ...ready, filtered }, "|status:pending"))).toBe("100 of 412 loaded");
  expect(reviewsLabel(reviewsFor({ ...ready, filtered }, null))).toBe("100 of 412 loaded");
});

test("a rate-limited filter says it filters what is loaded, and offers no more", () => {
  const ready = { state: "ready" as const, message: "", total: 412, loaded: 100, window: 100 };
  const limited = {
    key: "k",
    state: "limited" as const,
    message: "GitHub rate limit · filtering loaded reviews only",
    total: null,
    loaded: 0,
    window: 100,
    retry_at: "2026-11-02T12:00:00Z",
  };
  const reviews = reviewsFor({ ...ready, filtered: limited }, "k");
  expect(reviewsLabel(reviews)).toMatch(/^GitHub rate limit · filtering loaded reviews only until /);
  expect(moreReviews(reviews)).toBe(false);
});
