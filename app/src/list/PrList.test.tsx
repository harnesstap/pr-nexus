import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useCallback, useState } from "react";
import { afterEach, expect, test, vi } from "vitest";
import { TOOLTIP_DELAY_MS } from "../Tooltip";

// A small page keeps the multi-page tests to a few dozen rows; rendering 130
// rows in dev-mode jsdom pushed them past the 5s timeout on busy CI runners.
vi.mock("./paging", async (importOriginal) => ({ ...(await importOriginal<typeof import("./paging")>()), PAGE_SIZE: 10 }));
import type { ListRow, ProjectDto } from "../api";
import { PAGE_SIZE, pageFromRows, type PageDto, type PageRequest, type SearchRow } from "./paging";
import { defaultView, parseViewState, type SavedView, type Toast } from "./model";
import { MINE_QUERY } from "./viewRule";
import { PrList, SEARCH_DEBOUNCE_MS, prRowRenderCountRef } from "./PrList";

afterEach(() => {
  vi.useRealTimers();
});

const auth: ProjectDto = { id: 1, name: "Auth", color: "#7c5cbf", archived: false, description: "", sort_order: 0 , jira_links: [] };
const billing: ProjectDto = { id: 2, name: "Billing", color: "#3f6f8f", archived: false, description: "", sort_order: 1 , jira_links: [] };
const now = new Date("2026-10-26T12:00:00Z");

function row(partial: Partial<SearchRow> & Pick<SearchRow, "id" | "title">): SearchRow {
  return {
    number: partial.number ?? partial.id,
    url: `https://github.com/acme/widgets/pull/${partial.id}`,
    body: "",
    owner: "acme",
    repo: "acme/widgets",
    author_login: "ada",
    head_ref: `feature/pr-${partial.id}`,
    is_draft: false,
    state: "open",
    checks: "success",
    review_decision: null,
    unresolved_threads: 0,
    total_threads: 2,
    involvement: 1,
    updated_at: "2026-10-26T11:00:00Z",
    created_at: "2026-10-20T11:00:00Z",
    hidden: false,
    project_ids: [1],
    readiness: "ready",
    readiness_notes: [],
    conflicts: false,
    reviewers_requested: false,
    pending_reviewers: [],
    slack: null,
    starred: false,
    unread: false,
    muted: false,
    snoozed: false,
    ...partial,
  };
}

function Harness({
  rows,
  projects = [auth, billing],
  loadPage,
  version = 0,
  onRename = () => Promise.resolve(),
  viewKey = "mine",
  onLinkPrs = () => undefined,
  onCreateProjectWithPrs = () => Promise.resolve(),
  onEditProject = () => undefined,
  onDetails = () => undefined,
  onExactLink,
  viewRule = "",
  onToggleStar,
  detailId = null,
  onRequestReview = () => undefined,
  onBulkReview = () => undefined,
  onOpen = () => undefined,
  onNotice,
  removedIds,
  githubError,
  initialView,
  githubIds = null,
  githubAnyState = false,
  githubSearching = false,
  githubCached = false,
  onRefreshView = null,
  refreshingView = false,
  wipLimit = null,
  onCopyStandup,
  viewerLogin,
  viewParent,
  onApprovePullRequests,
}: {
  rows: SearchRow[];
  projects?: ProjectDto[];
  /** Defaults to the TypeScript reference of `list_page` over `rows`. */
  loadPage?: (request: PageRequest) => Promise<PageDto>;
  version?: number;
  onRename?: (id: number, name: string) => Promise<void>;
  viewKey?: string;
  onLinkPrs?: (projectId: number, ids: number[]) => void;
  onCreateProjectWithPrs?: (name: string, ids: number[]) => Promise<void>;
  onEditProject?: (id: number) => void;
  onDetails?: (row: ListRow) => void;
  onExactLink?: (report: { link: { owner: string; name: string; number: number }; row: ListRow | null } | null) => void;
  viewRule?: string;
  onToggleStar?: (row: ListRow) => void;
  detailId?: number | null;
  onRequestReview?: (row: ListRow) => void;
  onBulkReview?: (ids: number[]) => void;
  onOpen?: (url: string) => void;
  onNotice?: (toast: Toast) => void;
  removedIds?: ReadonlySet<number>;
  githubError?: string;
  initialView?: SavedView;
  githubIds?: number[] | null;
  githubAnyState?: boolean;
  githubSearching?: boolean;
  githubCached?: boolean;
  onRefreshView?: (() => void) | null;
  refreshingView?: boolean;
  wipLimit?: number | null;
  onCopyStandup?: () => void;
  viewerLogin?: string;
  viewParent?: string | null;
  onApprovePullRequests?: (rows: { id: number; repo: string; number: number; title: string }[]) => void;
}) {
  const [view, setView] = useState<SavedView>(initialView ?? defaultView());
  const [currentView, setCurrentView] = useState(viewKey);
  const [reference] = useState(() => (request: PageRequest) => Promise.resolve(pageFromRows(rows, projects, request)));
  return (
    <PrList
      loadPage={loadPage ?? reference}
      version={version}
      projects={projects}
      viewKey={currentView}
      view={view}
      onViewChange={setView}
      onShowView={setCurrentView}
      now={now}
      onOpen={onOpen}
      onRename={onRename}
      onArchive={() => undefined}
      onDelete={() => undefined}
      onEditProject={onEditProject}
      onLinkPrs={onLinkPrs}
      onCreateProjectWithPrs={onCreateProjectWithPrs}
      onDetails={onDetails}
      onExactLink={onExactLink}
      viewRule={viewRule}
      onToggleStar={onToggleStar}
      detailId={detailId}
      onRequestReview={onRequestReview}
      onBulkReview={onBulkReview}
      onNotice={onNotice}
      removedIds={removedIds}
      githubError={githubError}
      githubIds={githubIds}
      githubAnyState={githubAnyState}
      githubSearching={githubSearching}
      githubCached={githubCached}
      onRefreshView={onRefreshView}
      refreshingView={refreshingView}
      wipLimit={wipLimit}
      onCopyStandup={onCopyStandup}
      viewerLogin={viewerLogin}
      viewParent={viewParent}
      onApprovePullRequests={onApprovePullRequests}
    />
  );
}

/** Lets pending `list_page` promises resolve and React commit. */
async function settle() {
  await act(async () => {
    for (let index = 0; index < 5; index += 1) {
      await Promise.resolve();
    }
  });
}

async function show(ui: React.ReactElement) {
  const result = render(ui);
  await settle();
  return result;
}

const rows = [
  row({ id: 1, number: 142, title: "Migrate login", project_ids: [1, 2] }),
  row({ id: 2, number: 138, title: "Add passkeys", project_ids: [1] }),
  row({ id: 3, number: 23, title: "Fix tax rounding", project_ids: [] }),
];

test("a refresh re-renders only the rows that changed", async () => {
  const rowsRef = { current: [row({ id: 1, title: "Latch the cache" }), row({ id: 2, title: "Add passkeys" })] };
  // IPC hands back fresh objects on every call.
  const loadPage = (request: PageRequest) =>
    Promise.resolve(JSON.parse(JSON.stringify(pageFromRows(rowsRef.current, [auth, billing], request))) as PageDto);
  const shown = await show(<Harness rows={[]} loadPage={loadPage} version={0} />);
  expect(screen.getByText("Add passkeys")).toBeInTheDocument();
  prRowRenderCountRef.current = 0;
  rowsRef.current = [rowsRef.current[0], row({ id: 2, title: "Rename passkeys" })];
  shown.rerender(<Harness rows={[]} loadPage={loadPage} version={1} />);
  await settle();
  expect(screen.getByText("Rename passkeys")).toBeInTheDocument();
  expect(prRowRenderCountRef.current).toBe(1);
});

test("the request age ticks without re-rendering the row", async () => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-10-26T12:00:00Z"));
  const asked = row({
    id: 7,
    number: 70,
    title: "Review the latch",
    involvement: 2,
    author_login: "lee",
    reviewers_requested: true,
    pending_reviewers: [{ kind: "user", login: "lee", name: "Lee", avatar_url: null }],
    created_at: "2026-10-26T11:59:15Z",
    review_wait: { at: "2026-10-26T11:59:15Z", exact: true, basis: "request" },
  });
  prRowRenderCountRef.current = 0;
  await show(<Harness rows={[asked]} viewKey="to_review" />);
  expect(screen.getByText("45s")).toBeInTheDocument();
  const rendered = prRowRenderCountRef.current;
  expect(rendered).toBeGreaterThan(0);
  act(() => {
    vi.advanceTimersByTime(1000);
  });
  expect(screen.getByText("46s")).toBeInTheDocument();
  expect(prRowRenderCountRef.current).toBe(rendered);
});

test("a project row shows the request age beside Review and keeps the Slack time", async () => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-10-26T12:00:00Z"));
  const slack = {
    workspace: "acme",
    channel_id: "C1",
    channel_name: "web-reviews",
    permalink: "https://acme.slack.example/archives/C1/p1",
    root_ts: "1.0",
    source: "app",
    bump_count: 0,
    last_bumped_at: null,
    requested_at: "2026-10-25T16:00:00Z",
  };
  const asked = row({
    id: 2,
    number: 479,
    title: "Add address autocomplete to checkout",
    project_ids: [1],
    involvement: 2,
    reviewers_requested: true,
    pending_reviewers: [{ kind: "user", login: "sam", name: "Sam", avatar_url: null }],
    slack,
    created_at: "2026-10-24T08:00:00Z",
    updated_at: "2026-10-26T11:00:00Z",
    review_wait: { at: "2026-10-24T08:00:00Z", exact: true, basis: "request" },
  });
  await show(<Harness rows={[asked]} viewKey="to_review" projects={[auth]} />);
  const article = screen.getByRole("article", { name: /Add address autocomplete/ });
  const age = within(article).getByText("2d 4h");
  expect(age).toHaveAttribute("data-review-age", "late");
  expect(within(article).queryByText(/^Waiting/)).not.toBeInTheDocument();
  const slackTime = within(article).getByRole("button", { name: /Open Slack request/ });
  expect(slackTime).toHaveTextContent("20h ago");
  expect(slackTime.contains(age)).toBe(false);
  expect(screen.getByText("1 open PR across 1 project")).toBeInTheDocument();
});

test("a clock tick updates relative time without re-rendering the row", async () => {
  const prior = globalThis.ResizeObserver;
  class SilentObserver {
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  globalThis.ResizeObserver = SilentObserver as unknown as typeof ResizeObserver;
  const rowsRef = {
    current: [row({ id: 1, number: 42, title: "Latch the cache", updated_at: "2026-10-26T11:59:00Z" })],
  };
  const initialView: SavedView = { ...defaultView(), show: { ...defaultView().show, activity: true } };
  function ClockHarness({ now: at, version }: { now: Date; version: number }) {
    const [view, setView] = useState(initialView);
    const loadPage = useCallback(
      (request: PageRequest) => Promise.resolve(pageFromRows(rowsRef.current, [auth], request)),
      [],
    );
    return (
      <PrList
        loadPage={loadPage}
        version={version}
        projects={[auth]}
        viewKey="mine"
        view={view}
        onViewChange={setView}
        onShowView={() => undefined}
        now={at}
        onOpen={() => undefined}
        onRename={() => Promise.resolve()}
        onArchive={() => undefined}
        onDelete={() => undefined}
        onEditProject={() => undefined}
        onLinkPrs={() => undefined}
        onCreateProjectWithPrs={() => Promise.resolve()}
        onDetails={() => undefined}
        onRequestReview={() => undefined}
        onBulkReview={() => undefined}
      />
    );
  }
  try {
    prRowRenderCountRef.current = 0;
    const shown = await show(<ClockHarness now={new Date("2026-10-26T12:00:00Z")} version={0} />);
    expect(screen.getByText("Latch the cache")).toBeInTheDocument();
    expect(screen.getByText(/updated 1m ago/)).toBeInTheDocument();
    const rendered = prRowRenderCountRef.current;
    expect(rendered).toBeGreaterThan(0);
    shown.rerender(<ClockHarness now={new Date("2026-10-26T12:02:00Z")} version={0} />);
    await settle();
    expect(prRowRenderCountRef.current).toBe(rendered);
    expect(screen.getByText(/updated 3m ago/)).toBeInTheDocument();
    expect(screen.queryByText(/updated 1m ago/)).not.toBeInTheDocument();

    rowsRef.current = [row({ id: 1, number: 42, title: "Renamed latch", updated_at: "2026-10-26T11:59:00Z" })];
    shown.rerender(<ClockHarness now={new Date("2026-10-26T12:02:00Z")} version={1} />);
    await settle();
    expect(prRowRenderCountRef.current).toBeGreaterThan(rendered);
    expect(screen.getByText("Renamed latch")).toBeInTheDocument();
  } finally {
    if (prior) {
      globalThis.ResizeObserver = prior;
    } else {
      Reflect.deleteProperty(globalThis, "ResizeObserver");
    }
  }
});

test("a GitHub query counts every row Select all checks, and Sort says the query sets the order", async () => {
  const initialView: SavedView = {
    ...defaultView(),
    filters: { ...defaultView().filters, github: "is:pr author:octocat sort:updated-desc" },
  };
  const merged = row({ id: 4, number: 90, title: "Ship the widget", state: "merged", project_ids: [], involvement: 0 });
  await show(<Harness rows={[...rows, merged]} initialView={initialView} githubIds={[4, 1]} githubAnyState />);
  const toolbar = screen.getByRole("toolbar", { name: "List toolbar" });
  expect(within(toolbar).getByText("2 PRs")).toBeInTheDocument();
  expect(within(toolbar).queryByText(/open PRs?/)).toBeNull();
  expect(screen.getByText(/1 open PR/)).toBeInTheDocument();
  expect(within(toolbar).queryByRole("combobox")).toBeNull();
  expect(within(toolbar).getByRole("textbox", { name: "Search" })).toHaveValue("is:pr author:octocat sort:updated-desc");
  fireEvent.click(screen.getByRole("button", { name: "Filter menu" }));
  expect(screen.getByRole("button", { name: /Sort/ })).toHaveTextContent("From query");
  fireEvent.click(screen.getByRole("button", { name: /^Sort/ }));
  expect(screen.getByText("sort: in the search sets this order. Remove it to choose another.")).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Needs attention" })).toBeNull();

  fireEvent.click(within(toolbar).getByRole("button", { name: "Clear search" }));
  await settle();
  // Clearing the field is a click outside the menu, so the menu closes.
  if (!screen.queryByRole("menu")) {
    fireEvent.click(screen.getByRole("button", { name: "Filter menu" }));
  }
  expect(screen.getByRole("button", { name: /Sort/ })).toHaveTextContent("Needs attention");
});

test("a rejected GitHub query shows GitHub's sentence", async () => {
  const message =
    "GitHub could not run that query. The listed users and repositories cannot be searched either because the resources do not exist or you do not have permission to view them.";
  await show(<Harness rows={rows} githubError={message} />);
  expect(screen.getByText(/cannot be searched/).getAttribute("role")).toBe("status");
  expect(screen.queryByText(/422/)).toBeNull();
  expect(screen.queryByRole("alert")).toBeNull();
});

test("a PR merged in the app leaves the list and its selection, even if a lagging reload still lists it", async () => {
  // The page source keeps returning the merged PR as open, like a stale search.
  const { rerender } = await show(<Harness rows={rows} />);
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Add passkeys" }));
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Fix tax rounding" }));
  expect(screen.getByText("2 selected")).toBeInTheDocument();
  rerender(<Harness rows={rows} removedIds={new Set([2])} />);
  await settle();
  expect(screen.queryByText("Add passkeys")).toBeNull();
  expect(screen.getByText("1 selected")).toBeInTheDocument();
  rerender(<Harness rows={rows} removedIds={new Set([2])} version={1} />);
  await settle();
  expect(screen.queryByText("Add passkeys")).toBeNull();
  expect(screen.getAllByText("Migrate login").length).toBeGreaterThan(0);
});

test("section and global tri-state checkboxes select only visible rows", async () => {
  await show(<Harness rows={rows} />);
  const section = screen.getByRole("checkbox", { name: "Select Auth" });
  expect(section).not.toBeChecked();
  fireEvent.click(section);
  for (const box of screen.getAllByRole("checkbox", { name: "Select Migrate login" })) {
    expect(box).toBeChecked();
  }
  expect(screen.getByRole("checkbox", { name: "Select Add passkeys" })).toBeChecked();
  expect(screen.getByRole("checkbox", { name: "Select Fix tax rounding" })).not.toBeChecked();
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Add passkeys" }));
  expect(screen.getByRole("checkbox", { name: "Select Auth" })).toBePartiallyChecked();
  expect(screen.getByRole("checkbox", { name: "Select all" })).toBePartiallyChecked();
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Auth" }));
  expect(screen.getByRole("checkbox", { name: "Select Add passkeys" })).toBeChecked();
});

test("a pull request in two projects is selected in both and counted once", async () => {
  const requested: number[] = [];
  const bulk: number[][] = [];
  await show(<Harness rows={rows} onRequestReview={(row) => requested.push(row.id)} onBulkReview={(ids) => bulk.push(ids)} />);
  const copies = screen.getAllByRole("checkbox", { name: "Select Migrate login" });
  expect(copies).toHaveLength(2);
  fireEvent.click(copies[0]!);
  expect(copies[1]).toBeChecked();
  expect(screen.getByRole("checkbox", { name: "Select Billing" })).toBeChecked();
  expect(screen.getByText("1 selected")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Request / bump on Slack" }));
  expect(requested).toEqual([1]);
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Add passkeys" }));
  fireEvent.click(screen.getByRole("button", { name: "Request / bump on Slack" }));
  expect(requested).toEqual([1]);
  expect(bulk.map((ids) => [...ids].sort())).toEqual([[1, 2]]);
});

test("search excludes hidden rows from the parent toggle and keeps a hidden selection", async () => {
  vi.useFakeTimers();
  await show(<Harness rows={rows} />);
  fireEvent.click(screen.getByRole("checkbox", { name: "Select all" }));
  fireEvent.change(screen.getByRole("textbox", { name: "Search" }), { target: { value: "passkeys" } });
  await act(async () => {
    vi.advanceTimersByTime(200);
  });
  await settle();
  expect(screen.queryByText("Migrate login")).not.toBeInTheDocument();
  expect(screen.getByText("1 selected · 2 hidden by filters, not included")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Auth" }));
  expect(screen.getByRole("checkbox", { name: "Select Add passkeys" })).not.toBeChecked();
  fireEvent.change(screen.getByRole("textbox", { name: "Search" }), { target: { value: "" } });
  await act(async () => {
    vi.advanceTimersByTime(200);
  });
  await settle();
  expect(screen.getAllByRole("checkbox", { name: "Select Migrate login" })[0]).toBeChecked();
  expect(screen.getByRole("checkbox", { name: "Select Add passkeys" })).not.toBeChecked();
});

test("the funnel resets filters and leaves grouping in place", async () => {
  await show(<Harness rows={rows} />);
  fireEvent.click(screen.getByRole("button", { name: "Filter menu" }));
  fireEvent.click(screen.getByRole("button", { name: /Grouping/ }));
  fireEvent.click(screen.getByRole("button", { name: "Org" }));
  fireEvent.click(screen.getByRole("button", { name: /Status \/ draft/ }));
  fireEvent.click(screen.getByRole("checkbox", { name: "ready" }));
  expect(screen.getByLabelText("Filters active")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Reset" }));
  expect(screen.queryByLabelText("Filters active")).not.toBeInTheDocument();
  expect(screen.getByRole("button", { name: /Grouping/ })).toHaveTextContent("Org");
});

test("inline rename saves, cancels, and rejects an empty or duplicate name", async () => {
  const onRename = vi.fn(() => Promise.resolve());
  await show(<Harness rows={rows} onRename={onRename} />);
  fireEvent.doubleClick(within(screen.getByRole("region", { name: "Unassigned" })).getByText("Unassigned"));
  expect(screen.queryByRole("textbox", { name: "Rename Unassigned" })).not.toBeInTheDocument();
  fireEvent.doubleClick(within(screen.getByRole("region", { name: "Auth" })).getByText("Auth"));
  const input = screen.getByRole("textbox", { name: "Rename Auth" });
  fireEvent.change(input, { target: { value: "   " } });
  fireEvent.keyDown(input, { key: "Enter" });
  expect(screen.getByText(/empty/)).toBeInTheDocument();
  expect(onRename).not.toHaveBeenCalled();
  fireEvent.change(input, { target: { value: "Billing" } });
  fireEvent.keyDown(input, { key: "Enter" });
  expect(screen.getByText(/already exists/)).toBeInTheDocument();
  fireEvent.change(input, { target: { value: "Auth v2" } });
  fireEvent.keyDown(input, { key: "Enter" });
  expect(onRename).toHaveBeenCalledWith(1, "Auth v2");
});

test("the funnel button sits right of search and its menu closes on Escape and outside click", async () => {
  await show(<Harness rows={rows} />);
  const search = screen.getByRole("textbox", { name: "Search" });
  const funnel = screen.getByRole("button", { name: "Filter menu" });
  expect(search.compareDocumentPosition(funnel) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  expect(funnel.querySelector("svg")).not.toBeNull();
  expect(funnel).not.toHaveTextContent("▾");
  fireEvent.click(funnel);
  expect(screen.getByRole("menu")).toBeInTheDocument();
  fireEvent.keyDown(document, { key: "Escape" });
  expect(screen.queryByRole("menu")).not.toBeInTheDocument();
  fireEvent.click(funnel);
  fireEvent.mouseDown(screen.getByRole("menu"));
  expect(screen.getByRole("menu")).toBeInTheDocument();
  fireEvent.mouseDown(document.body);
  expect(screen.queryByRole("menu")).not.toBeInTheDocument();
});

test("rows show labelled threads, a next-action badge, and the Slack request status", async () => {
  const slack = {
    workspace: "acme-team",
    channel_id: "C1",
    channel_name: "reviews",
    permalink: "https://acme-team.slack.com/archives/C1/p1",
    root_ts: "1.0",
    source: "app",
    bump_count: 0,
    last_bumped_at: null,
    requested_at: "2026-10-24T12:00:00Z",
  };
  const onOpen = vi.fn();
  await show(
    <Harness
      onOpen={onOpen}
      rows={[
        row({ id: 1, title: "Requested one", review_decision: "approved", unresolved_threads: 1, total_threads: 3, slack }),
        row({
          id: 2,
          title: "Bumped one",
          review_decision: "changes_requested",
          slack: { ...slack, bump_count: 2, last_bumped_at: "2026-10-26T07:00:00Z" },
        }),
        row({ id: 3, title: "Quiet one", total_threads: 0 }),
        row({
          id: 4,
          title: "Labs one",
          slack: { ...slack, team_id: "T0ACME0002", workspace_name: "Acme Labs", workspace_disabled: true, requested_at: "2026-10-25T12:00:00Z" },
        }),
      ]}
    />,
  );
  const requested = screen.getByRole("button", { name: /^Open Slack request for Requested one/ });
  expect(requested).toHaveTextContent(/^2d ago$/);
  expect(requested).toHaveAccessibleDescription("acme-team · #reviews · requested 2d ago");
  expect(requested.querySelector("svg")).toHaveAttribute("data-variant", "color");
  expect(screen.getByRole("button", { name: /^Open Slack request for Bumped one/ })).toHaveTextContent(/^5h ago$/);
  const labs = screen.getByRole("button", { name: /^Open Slack request for Labs one/ });
  expect(labs).toHaveAccessibleDescription("Acme Labs · #reviews · requested 1d ago · workspace disabled in Settings → Slack");
  expect(labs).toHaveAccessibleName("Open Slack request for Labs one: Acme Labs · #reviews · requested 1d ago · workspace disabled in Settings → Slack");
  expect(screen.queryByText(/Requested ·|Not requested$|· Acme Labs/)).not.toBeInTheDocument();
  const missing = screen.getByRole("img", { name: "Not requested on Slack" });
  expect(missing).toHaveTextContent("");
  expect(missing.querySelector("svg")).toHaveAttribute("data-variant", "mono");
  expect(screen.getByLabelText("1 unresolved of 3 review threads")).toBeInTheDocument();
  expect(screen.queryByLabelText("0 unresolved of 0 review threads")).not.toBeInTheDocument();
  expect(screen.queryByText("0/0")).not.toBeInTheDocument();
  expect(screen.getByRole("button", { name: /^Ready to merge: / })).toHaveClass("cursor-pointer");
  expect(screen.getByRole("button", { name: /^Address review: / })).toBeInTheDocument();
  fireEvent.click(requested);
  expect(onOpen).toHaveBeenCalledWith(slack.permalink);
  expect(screen.queryByRole("button", { name: /^Open Slack request for Quiet one/ })).not.toBeInTheDocument();
});

test("a row with bot comments shows a quiet bot mark", async () => {
  await show(<Harness rows={[row({ id: 1, title: "Reviewed by a bot", bot_comments: 2 })]} />);
  expect(screen.getByLabelText("2 bot comments")).toHaveTextContent("bot");
  expect(screen.queryByLabelText("1 bot comment")).not.toBeInTheDocument();
});

function dataTransfer() {
  const store = new Map<string, string>();
  return {
    get types() {
      return [...store.keys()];
    },
    setData: (type: string, value: string) => store.set(type, value),
    getData: (type: string) => store.get(type) ?? "",
    dropEffect: "none",
    effectAllowed: "all",
    setDragImage: vi.fn((image: Element) => void badges.push(image.textContent ?? "")),
  };
}

const badges: string[] = [];

test("the header counts existing projects, and a project view counts its own PRs", async () => {
  const { unmount } = await show(<Harness rows={rows} />);
  expect(screen.getByText("3 open PRs across 2 projects · 1 unassigned")).toBeInTheDocument();
  unmount();
  await show(<Harness rows={rows.filter((item) => item.project_ids.includes(2))} viewKey="project:2" />);
  expect(screen.getByRole("heading", { level: 1, name: "Billing" })).toBeInTheDocument();
  expect(screen.getByText("1 open PR in this project")).toBeInTheDocument();
});

test("an empty project keeps its section, renames on double-click, and opens its dialog", async () => {
  const empty: ProjectDto = { id: 3, name: "Search", color: "#2f855a", archived: false, description: "", sort_order: 2 , jira_links: [] };
  const onRename = vi.fn(() => Promise.resolve());
  const onEditProject = vi.fn();
  await show(<Harness rows={rows} projects={[auth, billing, empty]} onRename={onRename} onEditProject={onEditProject} />);
  const section = screen.getByRole("region", { name: "Search" });
  expect(within(section).getByText(/Drag PRs onto this project/)).toBeInTheDocument();
  fireEvent.doubleClick(within(section).getByText("Search"));
  const input = screen.getByRole("textbox", { name: "Rename Search" });
  fireEvent.change(input, { target: { value: "Discovery" } });
  fireEvent.keyDown(input, { key: "Enter" });
  await act(async () => undefined);
  expect(onRename).toHaveBeenCalledWith(3, "Discovery");

  fireEvent.change(screen.getByRole("textbox", { name: "Search" }), { target: { value: "passkeys" } });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 250));
  });
  expect(screen.queryByRole("region", { name: "Search" })).not.toBeInTheDocument();
  fireEvent.change(screen.getByRole("textbox", { name: "Search" }), { target: { value: "" } });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 250));
  });
  fireEvent.click(within(screen.getByRole("region", { name: "Search" })).getByRole("button", { name: "Actions for Search" }));
  fireEvent.click(screen.getByRole("button", { name: "Edit auto-link rules" }));
  expect(onEditProject).toHaveBeenCalledWith(3);
});

test("the project view title renames on double-click", async () => {
  const onRename = vi.fn(() => Promise.resolve());
  await show(<Harness rows={rows.filter((item) => item.project_ids.includes(2))} viewKey="project:2" onRename={onRename} />);
  fireEvent.doubleClick(screen.getByRole("heading", { level: 1, name: "Billing" }));
  const input = screen.getByRole("textbox", { name: "Rename Billing" });
  fireEvent.change(input, { target: { value: "Payments" } });
  fireEvent.keyDown(input, { key: "Enter" });
  await act(async () => undefined);
  expect(onRename).toHaveBeenCalledWith(2, "Payments");
});

test("dragging a selected row onto a project section links the whole selection", async () => {
  const onLinkPrs = vi.fn();
  await show(<Harness rows={rows} onLinkPrs={onLinkPrs} />);
  fireEvent.click(screen.getByRole("checkbox", { name: /Select Add passkeys/ }));
  fireEvent.click(screen.getByRole("checkbox", { name: /Select Fix tax rounding/ }));
  const transfer = dataTransfer();
  const dragged = screen.getAllByText("Fix tax rounding")[0].closest("article")!;
  fireEvent.dragStart(dragged, { dataTransfer: transfer });
  expect(badges.at(-1)).toBe("2 PRs");
  const billingSection = screen.getByRole("region", { name: "Billing" });
  fireEvent.dragOver(billingSection, { dataTransfer: transfer });
  fireEvent.drop(billingSection, { dataTransfer: transfer });
  expect(onLinkPrs).toHaveBeenCalledWith(2, [2, 3]);

  const single = dataTransfer();
  fireEvent.dragStart(screen.getAllByText("Migrate login")[0].closest("article")!, { dataTransfer: single });
  expect(badges.at(-1)).toBe("1 PR");
  fireEvent.drop(billingSection, { dataTransfer: single });
  expect(onLinkPrs).toHaveBeenLastCalledWith(2, [1]);
});

test("a long title's tooltip shows the full title, and Enter only on the focused row", async () => {
  const long = "Rename the checkout session token so the receipt page can show the full order reference without wrapping";
  await show(
    <Harness
      onToggleStar={() => undefined}
      rows={[
        row({ id: 1, number: 142, title: "Migrate login", project_ids: [1] }),
        row({ id: 2, number: 8801, title: long, project_ids: [1] }),
      ]}
    />,
  );
  vi.useFakeTimers();
  const articles = screen.getAllByRole("article");
  const focused = articles.find((article) => article.getAttribute("aria-current") === "true");
  const other = articles.find((article) => article !== focused);
  expect(focused).toBeTruthy();
  expect(other).toBeTruthy();
  const titleOf = (article: HTMLElement) =>
    within(article)
      .getAllByRole("button")
      .find((button) => button.className.includes("truncate") || button.className.includes("line-clamp-2"))!;

  const openTip = (target: HTMLElement) => {
    fireEvent.mouseEnter(target);
    act(() => {
      vi.advanceTimersByTime(TOOLTIP_DELAY_MS);
    });
    return screen.getByRole("tooltip");
  };
  const closeTip = (target: HTMLElement) => {
    fireEvent.mouseLeave(target);
  };

  const longArticle = articles.find((article) => article.getAttribute("aria-label")?.includes(long));
  expect(longArticle).toBeTruthy();
  const longTip = openTip(titleOf(longArticle!));
  expect(longTip).toHaveTextContent(`#8801 ${long}`);
  expect(longTip).toHaveTextContent("Click for readiness and code owners");
  expect(longTip.className).toContain("max-w-[420px]");
  if (longArticle === focused) {
    expect(longTip.querySelector("kbd")).toHaveTextContent("Enter");
  } else {
    expect(longTip.querySelector("kbd")).toBeNull();
  }
  closeTip(titleOf(longArticle!));

  const idle = openTip(titleOf(other!));
  expect(idle).toHaveTextContent("Click for readiness and code owners");
  expect(idle.querySelector("kbd")).toBeNull();
  closeTip(titleOf(other!));

  const current = openTip(titleOf(focused!));
  expect(current).toHaveTextContent(focused!.getAttribute("aria-label") ?? "");
  expect(current).toHaveTextContent("Click for readiness and code owners");
  expect(current.querySelector("kbd")).toHaveTextContent("Enter");
  closeTip(titleOf(focused!));

  const idleStar = openTip(within(other!).getByRole("button", { name: /^Star / }));
  expect(idleStar.querySelector("kbd")).toBeNull();
  closeTip(within(other!).getByRole("button", { name: /^Star / }));
  const currentStar = openTip(within(focused!).getByRole("button", { name: /^Star / }));
  expect(currentStar.querySelector("kbd")).toHaveTextContent("Shift+s");
  closeTip(within(focused!).getByRole("button", { name: /^Star / }));

  const idleGitHub = openTip(within(other!).getByRole("button", { name: /^Open / }));
  expect(idleGitHub.querySelector("kbd")).toBeNull();
  closeTip(within(other!).getByRole("button", { name: /^Open / }));
  const currentGitHub = openTip(within(focused!).getByRole("button", { name: /^Open / }));
  expect(currentGitHub.querySelector("kbd")).toHaveTextContent("o");
});

test("the title button and Enter open a row's details", async () => {
  const onDetails = vi.fn();
  await show(<Harness rows={rows} onDetails={onDetails} />);
  fireEvent.click(screen.getByRole("button", { name: /^(?!Star |Open )[^]*Fix tax rounding/ }));
  expect(onDetails).toHaveBeenLastCalledWith(expect.objectContaining({ id: 3 }));
  fireEvent.keyDown(window, { key: "Enter" });
  expect(onDetails).toHaveBeenCalledTimes(2);
});

test("clicking anywhere on a row opens it, but not its controls or a text selection", async () => {
  const onDetails = vi.fn();
  await show(<Harness rows={rows} onDetails={onDetails} />);
  const article = screen.getByRole("article", { name: /Fix tax rounding/ });
  fireEvent.click(article);
  expect(onDetails).toHaveBeenLastCalledWith(expect.objectContaining({ id: 3 }));
  expect(onDetails).toHaveBeenCalledTimes(1);
  fireEvent.click(within(article).getByRole("checkbox"));
  expect(onDetails).toHaveBeenCalledTimes(1);
  for (const link of within(article).queryAllByRole("link")) {
    link.addEventListener("click", (event) => event.preventDefault());
    fireEvent.click(link);
  }
  expect(onDetails).toHaveBeenCalledTimes(1);
  const text = within(article).getByText(/acme\//);
  const selecting = vi.spyOn(window, "getSelection").mockReturnValue({ isCollapsed: false } as Selection);
  fireEvent.click(text);
  expect(onDetails).toHaveBeenCalledTimes(1);
  selecting.mockRestore();
  fireEvent.click(text);
  expect(onDetails).toHaveBeenCalledTimes(2);
});

test("with the detail panel open, arrows and clicks switch the PR it shows", async () => {
  const onDetails = vi.fn();
  const { rerender } = await show(<Harness rows={rows} onDetails={onDetails} />);
  const order = Array.from(document.querySelectorAll("article"));
  const idOf = (element: Element) => rows.find((item) => element.getAttribute("aria-label") === `#${item.number} ${item.title}`)?.id;
  // Closed panel: the arrows are left to the page.
  fireEvent.keyDown(window, { key: "ArrowDown" });
  expect(focused()).toBe(order[0].getAttribute("aria-label"));
  expect(onDetails).not.toHaveBeenCalled();

  rerender(<Harness rows={rows} onDetails={onDetails} detailId={999} />);
  fireEvent.keyDown(window, { key: "ArrowDown" });
  expect(focused()).toBe(order[1].getAttribute("aria-label"));
  expect(onDetails).toHaveBeenLastCalledWith(expect.objectContaining({ id: idOf(order[1]) }));
  fireEvent.keyDown(window, { key: "k" });
  expect(focused()).toBe(order[0].getAttribute("aria-label"));
  fireEvent.mouseDown(order[2]);
  fireEvent.click(order[2]);
  expect(onDetails).toHaveBeenLastCalledWith(expect.objectContaining({ id: idOf(order[2]) }));
  expect(onDetails).toHaveBeenCalledTimes(3);
});

test("keys inside an open menu or popover dialog do not move the list", async () => {
  const onDetails = vi.fn();
  await show(<Harness rows={rows} onDetails={onDetails} detailId={999} />);
  const start = focused();
  for (const role of ["menu", "dialog"]) {
    // A sidebar context menu or popover lives outside the list and handles its own arrows.
    const popup = document.createElement("div");
    popup.setAttribute("role", role);
    const item = document.createElement("button");
    popup.append(item);
    document.body.append(popup);
    item.focus();
    fireEvent.keyDown(item, { key: "ArrowDown" });
    fireEvent.keyDown(item, { key: "Escape" });
    popup.remove();
  }
  expect(focused()).toBe(start);
  expect(onDetails).not.toHaveBeenCalled();
});

function focused(): string | null {
  return document.querySelector('article[aria-current="true"]')?.getAttribute("aria-label") ?? null;
}

test("j and k move the focused row, x and Shift+x select, Esc clears", async () => {
  await show(<Harness rows={rows} />);
  const order = Array.from(document.querySelectorAll("article")).map((element) => element.getAttribute("aria-label"));
  expect(focused()).toBe(order[0]);
  fireEvent.keyDown(window, { key: "j" });
  expect(focused()).toBe(order[1]);
  fireEvent.keyDown(window, { key: "k" });
  fireEvent.keyDown(window, { key: "k" });
  expect(focused()).toBe(order[0]);
  fireEvent.keyDown(window, { key: "x" });
  expect(screen.getByText("1 selected")).toBeInTheDocument();
  fireEvent.keyDown(window, { key: "Escape" });
  expect(screen.queryByRole("region", { name: "Selection actions" })).not.toBeInTheDocument();
  // A browser reports Shift+x as "X": it toggles the focused row's section (Unassigned comes first in My PRs).
  fireEvent.keyDown(window, { key: "X", shiftKey: true });
  const unassigned = screen.getByRole("region", { name: "Unassigned" });
  expect(within(unassigned).getByRole("checkbox", { name: "Select Unassigned" })).toBeChecked();
  expect(within(screen.getByRole("region", { name: "Auth" })).getByRole("checkbox", { name: "Select Auth" })).not.toBeChecked();
  fireEvent.keyDown(window, { key: "a", metaKey: true });
  expect(screen.getByRole("checkbox", { name: "Select all" })).toBeChecked();
});

test("Esc clears the selection from a focused row checkbox, but not from the search field", async () => {
  await show(<Harness rows={rows} />);
  const first = screen.getAllByRole("checkbox", { name: "Select Migrate login" })[0];
  const second = screen.getByRole("checkbox", { name: "Select Add passkeys" });
  fireEvent.click(first);
  fireEvent.click(second);
  second.focus();
  expect(screen.getByRole("region", { name: "Selection actions" })).toBeInTheDocument();
  fireEvent.keyDown(second, { key: "Escape" });
  expect(screen.queryByRole("region", { name: "Selection actions" })).not.toBeInTheDocument();

  fireEvent.click(second);
  const search = screen.getByRole("textbox", { name: "Search" });
  fireEvent.change(search, { target: { value: "passkeys" } });
  fireEvent.keyDown(search, { key: "Escape" });
  expect(search).toHaveValue("");
  expect(screen.getByRole("region", { name: "Selection actions" })).toBeInTheDocument();
});

test("a merged PR is not listed as open and shows its state under the Archived filter", async () => {
  await show(<Harness rows={[...rows, row({ id: 4, number: 19, title: "Ship sync", state: "merged", project_ids: [1] })]} />);
  expect(screen.queryByRole("article", { name: /Ship sync/ })).not.toBeInTheDocument();
  expect(screen.getAllByText(/^3 open PRs across/)[0]).not.toHaveTextContent("merged");
  fireEvent.click(screen.getByRole("button", { name: "Filter menu" }));
  fireEvent.click(screen.getByRole("checkbox", { name: "Archived and closed" }));
  await settle();
  const merged = screen.getByRole("article", { name: /Ship sync/ });
  expect(within(merged).getAllByText("Merged").length).toBeGreaterThan(0);
  expect(within(merged).getByRole("img", { name: /^Merged: / })).toBeInTheDocument();
  expect(screen.getAllByText(/3 open PRs .*· 1 merged or closed/).length).toBeGreaterThan(0);
  expect(within(screen.getByRole("toolbar", { name: "List toolbar" })).getByText("4 PRs")).toBeInTheDocument();
});

test("r requests the selection or the focused row, and system shortcuts are left alone", async () => {
  const onRequestReview = vi.fn();
  const onBulkReview = vi.fn();
  const onOpen = vi.fn();
  await show(<Harness rows={rows} onRequestReview={onRequestReview} onBulkReview={onBulkReview} onOpen={onOpen} />);
  fireEvent.keyDown(window, { key: "r", metaKey: true });
  fireEvent.keyDown(window, { key: "r", ctrlKey: true });
  fireEvent.keyDown(window, { key: "o", ctrlKey: true });
  expect(onRequestReview).not.toHaveBeenCalled();
  expect(onOpen).not.toHaveBeenCalled();
  fireEvent.keyDown(window, { key: "r" });
  expect(onRequestReview).toHaveBeenCalledTimes(1);
  fireEvent.keyDown(window, { key: "o" });
  expect(onOpen).toHaveBeenCalledWith(expect.stringMatching(/^https:\/\/github.com\/acme\/widgets\/pull\//));
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Add passkeys" }));
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Fix tax rounding" }));
  fireEvent.keyDown(window, { key: "r" });
  expect(onBulkReview).toHaveBeenCalledWith(expect.arrayContaining([2, 3]));
  expect(onRequestReview).toHaveBeenCalledTimes(1);
});

test("Enter on a button keeps its own action instead of opening the focused row", async () => {
  const onDetails = vi.fn();
  await show(<Harness rows={rows} onDetails={onDetails} />);
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Add passkeys" }));
  const clear = screen.getByRole("button", { name: "Clear selection" });
  fireEvent.keyDown(clear, { key: "Enter" });
  expect(onDetails).not.toHaveBeenCalled();
});

test("the empty list says why and offers the way out", async () => {
  vi.useFakeTimers();
  const { unmount } = await show(<Harness rows={[]} projects={[]} />);
  expect(screen.getByText("No open PRs in your tracked orgs")).toBeInTheDocument();
  unmount();
  await show(<Harness rows={rows} />);
  fireEvent.change(screen.getByRole("textbox", { name: "Search" }), { target: { value: "zzz-nothing" } });
  await act(async () => {
    vi.advanceTimersByTime(200);
  });
  await settle();
  expect(screen.getByText("No pull requests in My PRs match your search.")).toBeInTheDocument();
  expect(screen.queryByText(/Matches elsewhere/)).not.toBeInTheDocument();
  const empty = screen.getByText("No pull requests in My PRs match your search.").parentElement as HTMLElement;
  fireEvent.click(within(empty).getByRole("button", { name: "Clear search" }));
  await act(async () => {
    vi.advanceTimersByTime(200);
  });
  await settle();
  expect(screen.getAllByRole("article")).toHaveLength(4);
});

async function search(value: string) {
  fireEvent.change(screen.getByRole("textbox", { name: "Search" }), { target: { value } });
  await act(async () => {
    vi.advanceTimersByTime(SEARCH_DEBOUNCE_MS);
  });
  await settle();
}

const sspRows = [
  row({ id: 11, number: 123, title: "fix(bids): v2.1 time-outs", repo: "acme/service-ssp", url: "https://github.com/acme/service-ssp/pull/123", project_ids: [] }),
  row({ id: 12, number: 124, title: "Tune the floor", repo: "acme/service-ssp", involvement: 2, project_ids: [] }),
  row({ id: 13, number: 125, title: "Drop the old floor", repo: "acme/service-ssp", state: "merged", project_ids: [] }),
  ...rows,
];

test("a pull request URL shows that pull request even from another view", async () => {
  vi.useFakeTimers();
  const onExactLink = vi.fn();
  const review = row({
    id: 20,
    number: 124,
    title: "Review the latch",
    repo: "acme/widgets",
    owner: "acme",
    involvement: 2,
    url: "https://github.com/acme/widgets/pull/124",
  });
  const mine = row({ id: 21, number: 8, title: "Add passkeys" });
  await show(<Harness rows={[mine, review]} viewRule={MINE_QUERY} onExactLink={onExactLink} />);
  expect(screen.queryByText("Review the latch")).not.toBeInTheDocument();
  await search("https://github.com/ACME/Widgets/pull/124/files?w=1#diff");
  expect(screen.getByText("Review the latch")).toBeInTheDocument();
  expect(screen.queryByText("Add passkeys")).not.toBeInTheDocument();
  expect(onExactLink).toHaveBeenCalledWith(expect.objectContaining({ row: expect.objectContaining({ id: 20, number: 124 }) }));
  await search("");
  expect(screen.getByText("Add passkeys")).toBeInTheDocument();
  expect(screen.queryByText("Review the latch")).not.toBeInTheDocument();
  expect(onExactLink).toHaveBeenLastCalledWith(null);
});

test("searching a hyphenated repository name finds its PRs and select-all follows", async () => {
  vi.useFakeTimers();
  await show(<Harness rows={sspRows} />);
  for (const query of ["service-ssp", "acme/service-ssp", "ssp", "SERVICE-S", "#123", "v2.1"]) {
    await search(query);
    const shown = screen.getAllByRole("article");
    expect(shown, query).toHaveLength(1);
    expect(shown[0]).toHaveTextContent("fix(bids): v2.1 time-outs");
  }
  fireEvent.click(screen.getByRole("checkbox", { name: "Select all" }));
  expect(screen.getByRole("region", { name: "Selection actions" })).toHaveTextContent("1 selected");
});

test("an empty search points to the view and the closed rows that match", async () => {
  vi.useFakeTimers();
  await show(<Harness rows={sspRows} />);
  await search("floor");
  expect(screen.getByText("No pull requests in My PRs match your search.")).toBeInTheDocument();
  expect(screen.getByText("Matches elsewhere: 1 in To review, 1 merged, closed or archived.")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Include archived and closed (1)" }));
  await settle();
  expect(screen.getAllByRole("article")).toHaveLength(1);
  expect(screen.getByText("Drop the old floor")).toBeInTheDocument();
  await search("tune floor");
  fireEvent.click(screen.getByRole("button", { name: "Show in To review (1)" }));
  await settle();
  expect(screen.getByText("Tune the floor")).toBeInTheDocument();
  expect(screen.getByRole("textbox", { name: "Search" })).toHaveValue("tune floor");
});

test("the header and the bulk bar follow the mockup wording", async () => {
  await show(<Harness rows={rows} />);
  expect(screen.getByText("3 open PRs")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Add passkeys" }));
  const bar = screen.getByRole("region", { name: "Selection actions" });
  expect(within(bar).getByText("1 selected")).toBeInTheDocument();
  expect(within(bar).getByRole("button", { name: "Request / bump on Slack" })).toBeEnabled();
});

/** Open PRs in Auth: more than two pages of `PAGE_SIZE`. */
const MANY = PAGE_SIZE * 2 + 6;
function many(count = MANY): SearchRow[] {
  return Array.from({ length: count }, (_, index) =>
    row({ id: index + 1, number: 1000 + index, title: `Change ${index + 1}`, project_ids: [1], updated_at: new Date(Date.UTC(2026, 9, 26, 11, 0, 0) - index * 60_000).toISOString() }),
  );
}

// Billing first, so its empty section header is in the first page and can take a drop.
const billingFirst = { ...billing, sort_order: -1 , jira_links: [] };

test("header counts, select-all and drag cover the full result, not just the loaded page", async () => {
  const onLinkPrs = vi.fn();
  const all = many();
  await show(<Harness rows={all} projects={[auth, billingFirst]} onLinkPrs={onLinkPrs} />);
  expect(screen.getAllByRole("article").length).toBeLessThan(PAGE_SIZE + 1);
  expect(screen.getByText(`${MANY} open PRs`)).toBeInTheDocument();
  const authSection = screen.getByRole("region", { name: "Auth" });
  expect(within(authSection).getByText(`(${MANY})`)).toBeInTheDocument();

  fireEvent.click(screen.getByRole("checkbox", { name: "Select all" }));
  const bar = screen.getByRole("region", { name: "Selection actions" });
  expect(within(bar).getByText(new RegExp(`^${MANY} selected`))).toBeInTheDocument();
  expect(screen.getByRole("checkbox", { name: "Select all" })).toBeChecked();

  const transfer = dataTransfer();
  fireEvent.dragStart(screen.getByText("Change 1").closest("article")!, { dataTransfer: transfer });
  const target = screen.getByRole("region", { name: "Billing" });
  fireEvent.dragOver(target, { dataTransfer: transfer });
  fireEvent.drop(target, { dataTransfer: transfer });
  expect(onLinkPrs).toHaveBeenCalledTimes(1);
  const [projectId, ids] = onLinkPrs.mock.calls[0] as [number, number[]];
  expect(projectId).toBe(2);
  expect([...ids].sort((a, b) => a - b)).toEqual(all.map((item) => item.id));
});

test("the section checkbox selects every PR in the section, loaded or not", async () => {
  await show(<Harness rows={many()} />);
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Auth" }));
  expect(within(screen.getByRole("region", { name: "Selection actions" })).getByText(new RegExp(`^${MANY} selected`))).toBeInTheDocument();
});

test("infinite scroll loads the next page when the sentinel comes into view", async () => {
  const observers: Array<(items: Array<{ isIntersecting: boolean }>) => void> = [];
  vi.stubGlobal(
    "IntersectionObserver",
    class {
      constructor(callback: (items: Array<{ isIntersecting: boolean }>) => void) {
        observers.push(callback);
      }
      observe() {}
      disconnect() {}
    },
  );
  try {
    const all = many();
    const requests: PageRequest[] = [];
    let release: (() => void) | null = null;
    const loadPage = (request: PageRequest) => {
      requests.push(request);
      const page = pageFromRows(all, [auth, billing], request);
      if (request.cursor === null) {
        return Promise.resolve(page);
      }
      return new Promise<PageDto>((resolve) => {
        release = () => resolve(page);
      });
    };
    await show(<Harness rows={all} loadPage={loadPage} />);
    const first = screen.getAllByRole("article").length;
    expect(first).toBeLessThan(MANY);
    expect(screen.queryByText(`Change ${MANY}`)).not.toBeInTheDocument();

    await act(async () => observers.at(-1)!([{ isIntersecting: true }]));
    expect(screen.getByText("Loading more…")).toBeInTheDocument();
    expect(requests.at(-1)!.cursor).not.toBeNull();
    expect(requests.at(-1)!.limit).toBe(PAGE_SIZE);
    // The sentinel scrolls away, so no read-ahead follows this page.
    observers.at(-1)!([{ isIntersecting: false }]);
    await act(async () => release!());
    await settle();
    expect(requests).toHaveLength(2);
    expect(screen.getAllByRole("article").length).toBeGreaterThan(first);
    expect(screen.queryByText(`Change ${MANY}`)).not.toBeInTheDocument();

    // The last page removes the loading row.
    await act(async () => observers.at(-1)!([{ isIntersecting: true }]));
    observers.at(-1)!([{ isIntersecting: false }]);
    await act(async () => release!());
    await settle();
    expect(requests).toHaveLength(3);
    expect(screen.getByText(`Change ${MANY}`)).toBeInTheDocument();
    expect(screen.getAllByRole("article")).toHaveLength(MANY);
    expect(screen.queryByText("Loading more…")).not.toBeInTheDocument();
    // Each page reports counts over the full set, so the header never jumps.
    expect(screen.getByText(`${MANY} open PRs`)).toBeInTheDocument();
  } finally {
    vi.unstubAllGlobals();
  }
});

test("a scroll near the bottom also loads more, as a fallback for the observer", async () => {
  await show(<Harness rows={many()} />);
  const region = screen.getByText("Change 1").closest("[aria-busy]") as HTMLElement;
  const before = screen.getAllByRole("article").length;
  fireEvent.scroll(region);
  await settle();
  expect(screen.getAllByRole("article").length).toBeGreaterThan(before);
});

test("a slow search response that lands after a newer one is dropped", async () => {
  vi.useFakeTimers();
  const pending = new Map<string, () => void>();
  const loadPage = (request: PageRequest) => {
    const page = pageFromRows(rows, [auth, billing], request);
    if (!request.query) {
      return Promise.resolve(page);
    }
    return new Promise<PageDto>((resolve) => pending.set(request.query, () => resolve(page)));
  };
  await show(<Harness rows={rows} loadPage={loadPage} />);
  const search = screen.getByRole("textbox", { name: "Search" });

  fireEvent.change(search, { target: { value: "login" } });
  await act(async () => {
    vi.advanceTimersByTime(SEARCH_DEBOUNCE_MS);
  });
  expect(screen.getByText("Searching…")).toBeInTheDocument();
  fireEvent.change(search, { target: { value: "tax" } });
  await act(async () => {
    vi.advanceTimersByTime(SEARCH_DEBOUNCE_MS);
  });
  expect([...pending.keys()]).toEqual(["login", "tax"]);

  await act(async () => pending.get("tax")!());
  await settle();
  expect(screen.getByText("Fix tax rounding")).toBeInTheDocument();
  expect(screen.queryByText("Searching…")).not.toBeInTheDocument();

  // The older "login" answer arrives last and must not replace the list.
  await act(async () => pending.get("login")!());
  await settle();
  expect(screen.getByText("Fix tax rounding")).toBeInTheDocument();
  expect(screen.queryByText("Migrate login")).not.toBeInTheDocument();
});

test("typing waits for the debounce before it asks the backend", async () => {
  vi.useFakeTimers();
  const loadPage = vi.fn((request: PageRequest) => Promise.resolve(pageFromRows(rows, [auth, billing], request)));
  await show(<Harness rows={rows} loadPage={loadPage} />);
  const calls = loadPage.mock.calls.length;
  const search = screen.getByRole("textbox", { name: "Search" });
  for (const value of ["p", "pa", "pas", "pass"]) {
    fireEvent.change(search, { target: { value } });
    await act(async () => {
      vi.advanceTimersByTime(SEARCH_DEBOUNCE_MS - 50);
    });
  }
  expect(loadPage.mock.calls.length).toBe(calls);
  await act(async () => {
    vi.advanceTimersByTime(SEARCH_DEBOUNCE_MS);
  });
  await settle();
  expect(loadPage.mock.calls.length).toBe(calls + 1);
  expect(loadPage.mock.calls.at(-1)![0].query).toBe("pass");
});

test("a sync refresh re-reads what is loaded in place, without a loading state", async () => {
  const all = many();
  const loadPage = vi.fn((request: PageRequest) => Promise.resolve(pageFromRows(all, [auth, billing], request)));
  const { rerender } = await show(<Harness rows={all} loadPage={loadPage} version={0} />);
  fireEvent.scroll(screen.getByText("Change 1").closest("[aria-busy]") as HTMLElement);
  await settle();
  const loaded = screen.getAllByRole("article").length;
  rerender(<Harness rows={all} loadPage={loadPage} version={1} />);
  expect(screen.queryByText("Loading pull requests…")).not.toBeInTheDocument();
  expect(screen.getAllByRole("article").length).toBe(loaded);
  await settle();
  const refresh = loadPage.mock.calls.at(-1)![0];
  expect(refresh.cursor).toBeNull();
  expect(refresh.limit).toBeGreaterThan(PAGE_SIZE);
  expect(screen.getAllByRole("article").length).toBe(loaded);
});

test("Add to project links the selection to a picked project", async () => {
  const onLinkPrs = vi.fn();
  const archived: ProjectDto = { ...billing, id: 4, name: "Old work", archived: true };
  await show(<Harness rows={rows} projects={[auth, billing, archived]} onLinkPrs={onLinkPrs} />);
  fireEvent.click(screen.getByRole("checkbox", { name: /Select Fix tax rounding/ }));
  fireEvent.click(screen.getByRole("button", { name: "Add to project" }));
  const menu = screen.getByRole("menu", { name: "Add 1 PR to project" });
  expect(within(menu).queryByRole("menuitem", { name: /Old work/ })).not.toBeInTheDocument();
  fireEvent.click(within(menu).getByRole("menuitem", { name: /Billing/ }));
  expect(onLinkPrs).toHaveBeenCalledWith(2, [3]);
  expect(screen.queryByRole("menu", { name: /to project/ })).not.toBeInTheDocument();
});

test("New project from selection creates the project with the selected PRs", async () => {
  const onCreate = vi.fn((name: string) =>
    name === "Auth" ? Promise.reject(new Error("A project with that name already exists")) : Promise.resolve(),
  );
  await show(<Harness rows={rows} onCreateProjectWithPrs={onCreate} />);
  fireEvent.click(screen.getByRole("checkbox", { name: /Select Add passkeys/ }));
  fireEvent.click(screen.getByRole("checkbox", { name: /Select Fix tax rounding/ }));
  fireEvent.click(screen.getByRole("button", { name: "Add to project" }));
  fireEvent.click(screen.getByRole("menuitem", { name: /New project from selection/ }));
  const input = screen.getByRole("textbox", { name: "New project name" });
  expect(screen.getByText(/Enter to create with 2 PRs/)).toBeInTheDocument();

  fireEvent.change(input, { target: { value: "Auth" } });
  fireEvent.submit(input);
  expect(screen.getByText("A project with that name already exists")).toBeInTheDocument();
  expect(onCreate).not.toHaveBeenCalled();

  fireEvent.change(input, { target: { value: "Checkout" } });
  fireEvent.submit(input);
  await settle();
  expect(onCreate).toHaveBeenCalledWith("Checkout", [2, 3]);
  expect(screen.queryByRole("menu", { name: /to project/ })).not.toBeInTheDocument();
});

test("p opens Add to project for the focused row when nothing is selected", async () => {
  const onLinkPrs = vi.fn();
  await show(<Harness rows={rows} onLinkPrs={onLinkPrs} />);
  fireEvent.keyDown(window, { key: "p" });
  await settle();
  const menu = screen.getByRole("menu", { name: "Add 1 PR to project" });
  expect(within(menu).getAllByRole("menuitem")[0]).toHaveFocus();
  fireEvent.keyDown(within(menu).getAllByRole("menuitem")[0], { key: "ArrowDown" });
  expect(within(menu).getAllByRole("menuitem")[1]).toHaveFocus();
  fireEvent.keyDown(within(menu).getAllByRole("menuitem")[1], { key: "Escape" });
  expect(screen.queryByRole("menu", { name: /to project/ })).not.toBeInTheDocument();
  fireEvent.keyDown(window, { key: "p" });
  fireEvent.click(within(screen.getByRole("menu", { name: /to project/ })).getByRole("menuitem", { name: /Auth/ }));
  expect(onLinkPrs).toHaveBeenCalledTimes(1);
  expect(onLinkPrs.mock.calls[0][1]).toHaveLength(1);
});

test("quick filters show counts, filter one at a time and clear on a second click", async () => {
  const quickRows = [
    row({ id: 1, number: 1, title: "Draft work", is_draft: true, project_ids: [1] }),
    row({ id: 2, number: 2, title: "Ship it", review_decision: "approved", project_ids: [1] }),
    row({ id: 3, number: 3, title: "Broken build", checks: "failure", project_ids: [2] }),
  ];
  await show(<Harness rows={quickRows} />);
  const group = screen.getByRole("group", { name: "Quick filters" });
  const ready = within(group).getByRole("button", { name: "Ready (1)" });
  expect(within(group).getByRole("button", { name: "Draft (1)" })).toHaveAttribute("aria-pressed", "false");
  expect(within(group).getByRole("button", { name: "Changes requested (0)" })).toBeInTheDocument();

  fireEvent.click(ready);
  await settle();
  expect(ready).toHaveAttribute("aria-pressed", "true");
  expect(screen.getByRole("checkbox", { name: "Select Ship it" })).toBeInTheDocument();
  expect(screen.queryByRole("checkbox", { name: "Select Draft work" })).not.toBeInTheDocument();
  expect(screen.queryByRole("checkbox", { name: "Select Broken build" })).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("checkbox", { name: "Select all" }));
  expect(screen.getByText("1 selected")).toBeInTheDocument();

  fireEvent.click(within(group).getByRole("button", { name: "CI or conflicts (1)" }));
  await settle();
  expect(ready).toHaveAttribute("aria-pressed", "false");
  expect(screen.getByRole("checkbox", { name: "Select Broken build" })).toBeInTheDocument();
  expect(screen.queryByRole("checkbox", { name: "Select Ship it" })).not.toBeInTheDocument();

  fireEvent.click(within(group).getByRole("button", { name: "CI or conflicts (1)" }));
  await settle();
  expect(screen.getByRole("checkbox", { name: "Select Draft work" })).toBeInTheDocument();
  expect(screen.getByRole("checkbox", { name: "Select Ship it" })).toBeInTheDocument();

  // Reset in the filter menu turns chips off; there is no chip-only Clear.
  fireEvent.click(within(group).getByRole("button", { name: "Draft (1)" }));
  await settle();
  expect(within(group).queryByRole("button", { name: /Clear/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Filter menu" }));
  fireEvent.click(screen.getByRole("button", { name: "Reset" }));
  await settle();
  expect(within(group).getByRole("button", { name: "Draft (1)" })).toHaveAttribute("aria-pressed", "false");
  expect(screen.queryByRole("button", { name: "Clear filters" })).toBeNull();
});

test("a row shows who still has to review, and a row without requests shows no stack", async () => {
  const reviewers = [
    { kind: "user" as const, login: "ada", name: "Ada Example", avatar_url: null },
    { kind: "user" as const, login: "bo", name: null, avatar_url: null },
    { kind: "team" as const, login: "acme/web", name: "Web Team", avatar_url: null },
    { kind: "team" as const, login: "acme/api", name: null, avatar_url: null },
  ];
  await show(
    <Harness
      rows={[
        row({ id: 1, title: "Needs eyes", project_ids: [1], reviewers_requested: true, pending_reviewers: reviewers }),
        row({ id: 2, title: "Nobody asked", project_ids: [1] }),
      ]}
    />,
  );
  const asked = screen.getByRole("article", { name: "#1 Needs eyes" });
  const stack = within(asked).getByRole("group", { name: "Waiting on 4 reviewers" });
  expect(within(stack).getByTestId("reviewer-more")).toHaveTextContent("+1");
  expect(within(screen.getByRole("article", { name: "#2 Nobody asked" })).queryByTestId("reviewer-avatars")).toBeNull();
});

test("with the panel open, rows go compact: wrapped title, status dot and Slack icon with tooltips, no avatars", async () => {
  await show(<Harness rows={rows} detailId={999} />);
  const article = screen.getAllByRole("article")[0];
  const title = within(article).getAllByRole("button").find((button) => button.className.includes("line-clamp-2"));
  expect(title).toBeDefined();
  expect(title).toHaveAccessibleDescription(/^#\d+ /);
  for (const pill of ["Review pending", "Approved", "Changes requested"]) {
    expect(within(screen.getByRole("region", { name: "Pull requests" })).queryByText(pill)).not.toBeInTheDocument();
  }
  const reviewedRow = rows.find((item) => item.review_decision !== null);
  if (reviewedRow) {
    const article = screen.getByRole("article", { name: `#${reviewedRow.number} ${reviewedRow.title}` });
    expect(within(article).getByRole("img", { name: /Review pending|Approved|Changes requested/ })).toBeInTheDocument();
  }
  expect(screen.queryByText("Not requested")).not.toBeInTheDocument();
  expect(document.querySelector("[data-testid='reviewer-avatars']")).toBeNull();
});

test("list commands stay in the toolbar, and the header keeps the title and Refresh this view", async () => {
  const { container } = await show(<Harness rows={rows} />);
  const toolbar = screen.getByRole("toolbar", { name: "List toolbar" });
  const inToolbar = within(toolbar);
  expect(inToolbar.getByRole("checkbox", { name: "Select all" })).toBeInTheDocument();
  expect(inToolbar.getByText("3 open PRs")).toBeInTheDocument();
  expect(inToolbar.getByRole("textbox", { name: "Search" })).toBeInTheDocument();
  expect(inToolbar.queryByRole("combobox")).toBeNull();
  expect(inToolbar.queryByRole("textbox", { name: "GitHub query" })).toBeNull();
  expect(inToolbar.getByRole("group", { name: "Quick filters" }).className).toContain("flex-nowrap");
  expect(inToolbar.getByRole("button", { name: "Repository" })).toBeInTheDocument();
  expect(inToolbar.getByRole("button", { name: "Filter menu" })).toBeInTheDocument();
  expect(toolbar.className).toContain("flex-wrap");
  expect(toolbar.className).not.toContain("flex-nowrap");
  const header = container.querySelector("header") as HTMLElement;
  expect(within(header).getByRole("heading", { name: "My PRs" })).toBeInTheDocument();
  expect(within(header).queryByRole("textbox")).toBeNull();
  expect(within(header).getAllByRole("button").map((button) => button.getAttribute("aria-label"))).toEqual(["Refresh this view"]);
});

test("searching GitHub shows a pill at the top and never the empty state; cached rows stay", async () => {
  const source = { rows: [] as SearchRow[] };
  const loadPage = (request: PageRequest) => Promise.resolve(pageFromRows(source.rows, [auth, billing], request));
  const ui = (version: number, flags: { searching?: boolean; cached?: boolean }) => (
    <Harness
      rows={[]}
      loadPage={loadPage}
      version={version}
      githubIds={source.rows.map((item) => item.id)}
      githubSearching={flags.searching}
      githubCached={flags.cached}
    />
  );
  const { rerender } = await show(ui(0, { searching: true }));
  const region = screen.getByRole("region", { name: "Pull requests" });
  const pill = within(region).getByRole("status");
  expect(pill).toHaveTextContent("Searching GitHub…");
  expect(pill.className).toContain("searching-pill");
  // The pill is the list's first child, so it sits at the top.
  expect(region.firstElementChild).toContainElement(pill);
  expect(region.querySelector("[data-list-placeholder]")).not.toBeNull();
  expect(screen.queryByText(/No open PRs in your tracked orgs/)).toBeNull();

  source.rows = rows;
  rerender(ui(1, { searching: true, cached: true }));
  await settle();
  expect(region.querySelector("[data-list-placeholder]")).toBeNull();
  expect(within(region).getByRole("status")).toHaveTextContent("Searching GitHub…");
  expect(screen.getAllByText(rows[0].title).length).toBeGreaterThan(0);

  rerender(ui(1, { cached: true }));
  await settle();
  expect(within(region).queryByRole("status")).toBeNull();
  expect(screen.getAllByText(rows[0].title).length).toBeGreaterThan(0);
});

test("a view with no cache and nothing found shows the empty state only after the search ends", async () => {
  const { rerender } = await show(<Harness rows={[]} githubIds={[]} githubSearching />);
  expect(screen.queryByText(/No open PRs in your tracked orgs/)).toBeNull();
  rerender(<Harness rows={[]} githubIds={[]} />);
  await settle();
  expect(screen.getByText(/No open PRs in your tracked orgs/)).toBeInTheDocument();
});

test("Refresh this view runs the view's own search, and is disabled while it runs or when the view has none", async () => {
  const onRefreshView = vi.fn();
  const { rerender } = await show(<Harness rows={rows} onRefreshView={onRefreshView} />);
  const button = screen.getByRole("button", { name: "Refresh this view" });
  expect(button).toBeEnabled();
  fireEvent.click(button);
  expect(onRefreshView).toHaveBeenCalledTimes(1);

  rerender(<Harness rows={rows} onRefreshView={onRefreshView} refreshingView />);
  await settle();
  expect(screen.getByRole("button", { name: "Refresh this view" })).toBeDisabled();
  expect(screen.getByRole("button", { name: "Refresh this view" })).toHaveAttribute("aria-busy", "true");

  rerender(<Harness rows={rows} onRefreshView={null} />);
  await settle();
  expect(screen.getByRole("button", { name: "Refresh this view" })).toBeDisabled();
});

test("the search field keeps a minimum width and stays with the filter button", async () => {
  await show(<Harness rows={rows} />);
  const toolbar = screen.getByRole("toolbar", { name: "List toolbar" });
  const search = within(toolbar).getByRole("textbox", { name: "Search" });
  const frame = search.closest("label")?.parentElement;
  expect(frame?.className).toContain("min-w-32");
  const cluster = frame?.parentElement;
  expect(cluster?.className).toContain("min-w-52");
  expect(cluster?.className).toContain("flex-1");
  expect(within(cluster as HTMLElement).getByRole("button", { name: "Filter menu" })).toBeInTheDocument();
  expect(within(cluster as HTMLElement).getByRole("button", { name: "More" })).toBeInTheDocument();
});


const filterRows = [
  row({ id: 1, title: "Migrate login", repo: "acme/dbt-queries", project_ids: [1] }),
  row({ id: 2, title: "Add passkeys", repo: "acme/dbt-queries", project_ids: [1] }),
  row({ id: 3, title: "Fix tax rounding", repo: "acme/planning", project_ids: [2] }),
  row({ id: 4, title: "Tax report", repo: "acme/planning", project_ids: [2] }),
];

test("the repository picker filters by owner and name and clears back to every repository", async () => {
  const repoRows = [
    row({ id: 1, title: "Latch", repo: "acme/widgets", owner: "acme" }),
    row({ id: 2, title: "Gateway", repo: "acme-labs/widgets", owner: "acme-labs" }),
    row({ id: 3, title: "Invoice", repo: "acme-labs/billing", owner: "acme-labs" }),
  ];
  await show(<Harness rows={repoRows} />);
  fireEvent.click(screen.getByRole("button", { name: "Repository" }));
  const dialog = screen.getByRole("dialog", { name: "Repositories" });
  fireEvent.change(within(dialog).getByRole("textbox", { name: "Find a repository" }), { target: { value: "widgets" } });
  expect(within(dialog).getByRole("checkbox", { name: "acme/widgets" })).toBeInTheDocument();
  expect(within(dialog).getByRole("checkbox", { name: "acme-labs/widgets" })).toBeInTheDocument();
  expect(within(dialog).queryByRole("checkbox", { name: "acme-labs/billing" })).not.toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("checkbox", { name: "acme/widgets" }));
  fireEvent.click(within(dialog).getByRole("checkbox", { name: "acme-labs/widgets" }));
  expect(screen.getByRole("button", { name: "Repository, 2 repositories" })).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole("article", { name: /Invoice/ })).not.toBeInTheDocument());
  expect(screen.getByRole("article", { name: /Latch/ })).toBeInTheDocument();
  expect(screen.getByRole("article", { name: /Gateway/ })).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Clear repositories" }));
  await waitFor(() => expect(screen.getByRole("article", { name: /Invoice/ })).toBeInTheDocument());
  expect(screen.getByRole("button", { name: "Repository" })).toBeInTheDocument();
});

test("header and bulk bar agree, and bulk actions skip rows hidden by a filter", async () => {
  vi.useFakeTimers();
  const onBulkReview = vi.fn();
  const onLinkPrs = vi.fn();
  await show(<Harness rows={filterRows} onBulkReview={onBulkReview} onLinkPrs={onLinkPrs} />);
  fireEvent.click(screen.getByRole("checkbox", { name: "Select all" }));
  await search("planning");
  expect(screen.getByText("2 of 2 selected")).toBeInTheDocument();
  expect(screen.getByText("2 selected · 2 hidden by filters, not included")).toBeInTheDocument();
  const bar = screen.getByRole("region", { name: "Selection actions" });
  fireEvent.click(within(bar).getByRole("button", { name: /Request \/ bump on Slack/ }));
  expect(onBulkReview).toHaveBeenCalledWith([3, 4]);
  fireEvent.click(within(bar).getByRole("button", { name: /Add to project/ }));
  fireEvent.click(screen.getByRole("menuitem", { name: /Auth/ }));
  expect(onLinkPrs).toHaveBeenCalledWith(1, [3, 4]);
});

test("unchecking the header after a filter change clears hidden selections too", async () => {
  vi.useFakeTimers();
  await show(<Harness rows={filterRows} />);
  fireEvent.click(screen.getByRole("checkbox", { name: "Select all" }));
  await search("planning");
  const header = screen.getByRole("checkbox", { name: "Select all" });
  expect(header).toBeChecked();
  fireEvent.click(header);
  expect(screen.queryByRole("region", { name: "Selection actions" })).not.toBeInTheDocument();
  await search("");
  expect(screen.getByRole("checkbox", { name: "Select all" })).not.toBeChecked();
  expect(screen.getByRole("checkbox", { name: "Select Migrate login" })).not.toBeChecked();
});

test("round trip: select under filter A, deselect under B, back to A shows the true state", async () => {
  vi.useFakeTimers();
  await show(<Harness rows={filterRows} />);
  await search("acme");
  fireEvent.click(screen.getByRole("checkbox", { name: "Select all" }));
  expect(screen.getByText("4 of 4 selected")).toBeInTheDocument();
  await search("planning");
  expect(screen.getByText("2 of 2 selected")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("checkbox", { name: "Select all" }));
  await search("acme");
  expect(screen.getByText("4 open PRs")).toBeInTheDocument();
  expect(screen.queryByRole("region", { name: "Selection actions" })).not.toBeInTheDocument();
  expect(screen.getByRole("checkbox", { name: "Select Migrate login" })).not.toBeChecked();
  expect(screen.getByRole("checkbox", { name: "Select Auth" })).not.toBeChecked();
});

test("a group checkbox clears only its matching rows; Clear and Esc clear hidden ones", async () => {
  vi.useFakeTimers();
  await show(<Harness rows={filterRows} />);
  fireEvent.click(screen.getByRole("checkbox", { name: "Select all" }));
  await search("passkeys");
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Auth" }));
  expect(screen.getByText("0 selected · 3 hidden by filters, not included")).toBeInTheDocument();
  const bar = screen.getByRole("region", { name: "Selection actions" });
  expect(within(bar).getByRole("button", { name: /Request \/ bump on Slack/ })).toBeDisabled();
  fireEvent.keyDown(window, { key: "Escape" });
  expect(screen.queryByRole("region", { name: "Selection actions" })).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("checkbox", { name: "Select all" }));
  await search("");
  fireEvent.click(within(screen.getByRole("region", { name: "Selection actions" })).getByRole("button", { name: "Clear selection" }));
  expect(screen.queryByRole("region", { name: "Selection actions" })).not.toBeInTheDocument();
});

test("rows in a collapsed section count as selected, not hidden", async () => {
  await show(<Harness rows={filterRows} />);
  fireEvent.click(screen.getByRole("checkbox", { name: "Select all" }));
  fireEvent.click(screen.getByRole("button", { name: /Collapse Billing|Billing/ , expanded: true }));
  expect(screen.getByText("4 selected")).toBeInTheDocument();
  expect(screen.getByText("4 of 4 selected")).toBeInTheDocument();
});

test("Copy as Markdown copies the selected PRs in list order and shows a toast", async () => {
  const writeText = vi.fn(() => Promise.resolve());
  Object.assign(navigator, { clipboard: { writeText } });
  const onNotice = vi.fn();
  const copyRows = [
    row({ id: 31, title: "Older [beta] change", updated_at: "2026-10-25T11:00:00Z" }),
    row({ id: 32, title: "  Newer change ", updated_at: "2026-10-26T11:00:00Z" }),
    row({ id: 33, title: "Not selected", updated_at: "2026-10-24T11:00:00Z" }),
  ];
  await show(<Harness rows={copyRows} onNotice={onNotice} />);
  const boxes = screen.getAllByRole("checkbox", { name: /^Select (Older|Newer)/ });
  const order = boxes.map((box) => box.getAttribute("aria-label") ?? "");
  // Select in reverse of the visible order: the copy still follows the list.
  fireEvent.click(boxes[1]);
  fireEvent.click(boxes[0]);
  fireEvent.click(within(screen.getByRole("region", { name: "Selection actions" })).getByRole("button", { name: /Copy as Markdown/ }));
  await settle();
  const older = "- [Older \\[beta\\] change](https://github.com/acme/widgets/pull/31)";
  const newer = "- [Newer change](https://github.com/acme/widgets/pull/32)";
  const lines = order[0].includes("Older") ? [older, newer] : [newer, older];
  expect(writeText).toHaveBeenCalledWith(`${lines.join("\n")}\n`);
  expect(onNotice).toHaveBeenCalledWith({ text: "Copied 2 PRs as Markdown" });

  writeText.mockClear();
  fireEvent.keyDown(window, { key: "C", metaKey: true, shiftKey: true });
  await settle();
  expect(writeText).toHaveBeenCalledTimes(1);
});

test("Copy as Markdown shows an error toast when the clipboard fails", async () => {
  Object.assign(navigator, { clipboard: { writeText: vi.fn(() => Promise.reject(new Error("denied"))) } });
  const exec = vi.fn(() => false);
  Object.assign(document, { execCommand: exec });
  const onNotice = vi.fn();
  await show(<Harness rows={[row({ id: 41, title: "Solo" })]} onNotice={onNotice} />);
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Solo" }));
  fireEvent.click(screen.getByRole("button", { name: /Copy as Markdown/ }));
  await settle();
  expect(onNotice).toHaveBeenCalledWith(expect.objectContaining({ error: true }));
});

test("a narrow list folds secondary actions into More, and they still work from the menu and shortcuts", async () => {
  const writeText = vi.fn(() => Promise.resolve());
  Object.assign(navigator, { clipboard: { writeText } });
  const client = vi
    .spyOn(HTMLElement.prototype, "clientWidth", "get")
    .mockReturnValue(600);
  try {
    await show(<Harness rows={[row({ id: 41, title: "Narrow one" })]} />);
    fireEvent.click(
      screen.getAllByRole("checkbox", { name: /^Select Narrow one/ })[0],
    );
    const bar = screen.getByRole("region", { name: "Selection actions" });
    expect(bar.getAttribute("data-layout")).toBe("more");
    expect(
      within(bar).queryByRole("button", { name: /Copy as Markdown/ }),
    ).toBeNull();
    // The Slack button and Clear stay visible.
    expect(
      within(bar).getByRole("button", { name: "Request / bump on Slack" }),
    ).toBeTruthy();
    expect(
      within(bar).getByRole("button", { name: "Clear selection" }),
    ).toBeTruthy();
    fireEvent.click(within(bar).getByRole("button", { name: "More actions" }));
    const menu = within(bar).getByRole("menu", { name: "More actions" });
    expect(
      within(menu).getByRole("menuitem", { name: /Add to project/ }),
    ).toBeTruthy();
    fireEvent.click(
      within(menu).getByRole("menuitem", { name: /Copy as Markdown/ }),
    );
    await settle();
    expect(writeText).toHaveBeenCalledTimes(1);

    fireEvent.keyDown(window, { key: "C", metaKey: true, shiftKey: true });
    await settle();
    expect(writeText).toHaveBeenCalledTimes(2);
  } finally {
    client.mockRestore();
  }
});

test("My PRs copies a stand-up recap and hints when over the open limit", async () => {
  const copy = vi.fn();
  await show(<Harness rows={rows} wipLimit={1} onCopyStandup={copy} />);
  expect(screen.getByText(/Over the open PR limit \(3 of 1\)/)).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "More" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "Copy stand-up recap" }));
  expect(copy).toHaveBeenCalledOnce();
});

test("other views have no stand-up menu or open-limit hint", async () => {
  await show(<Harness rows={rows} viewKey="to_review" wipLimit={1} />);
  expect(screen.queryByRole("button", { name: "More" })).not.toBeInTheDocument();
  expect(screen.queryByText(/Over the open PR limit/)).not.toBeInTheDocument();
});

test("a qualifier and free text both apply, and only the qualifier is a GitHub query", async () => {
  vi.useFakeTimers();
  const seen: PageRequest[] = [];
  const loadPage = (request: PageRequest) => {
    seen.push(request);
    return Promise.resolve(pageFromRows(rows, [auth, billing], request));
  };
  await show(<Harness rows={rows} loadPage={loadPage} />);
  const input = screen.getByRole("textbox", { name: "Search" }) as HTMLInputElement;
  fireEvent.change(input, { target: { value: "passkeys", selectionStart: 8, selectionEnd: 8 } });
  expect(screen.queryByRole("button", { name: "Clear filters" })).not.toBeInTheDocument();
  fireEvent.change(input, { target: { value: "author:ada passkeys", selectionStart: 19, selectionEnd: 19 } });
  await act(async () => {
    vi.advanceTimersByTime(SEARCH_DEBOUNCE_MS);
  });
  await settle();
  expect(screen.getByText("Add passkeys")).toBeInTheDocument();
  expect(screen.queryByText("Migrate login")).not.toBeInTheDocument();
  const last = seen.at(-1);
  expect(last?.query).toBe("passkeys");
  expect(last?.filters.github).toBe("author:ada");
  expect(screen.queryByRole("button", { name: "Clear filters" })).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Filter menu" }));
  expect(screen.getByRole("button", { name: /Sort/ })).toHaveTextContent("Needs attention");
  fireEvent.click(screen.getByRole("button", { name: /^Sort/ }));
  expect(screen.getByRole("button", { name: "✓ Needs attention" })).toBeInTheDocument();
  expect(screen.queryByText(/sets this order/)).not.toBeInTheDocument();
});

test("Reset filters in the empty state clears a menu filter", async () => {
  const initialView: SavedView = { ...defaultView(), filters: { ...defaultView().filters, ci: ["failing"] } };
  await show(<Harness rows={rows} initialView={initialView} />);
  expect(screen.getByText(/match your filters/)).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: /Reset filters/ }));
  await settle();
  expect(screen.getByText("Add passkeys")).toBeInTheDocument();
  expect(screen.queryByText(/match your filters/)).not.toBeInTheDocument();
});

test("a stored detail refresh re-renders the row with the new review and checks", async () => {
  const prior = globalThis.ResizeObserver;
  class SilentObserver {
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  globalThis.ResizeObserver = SilentObserver as unknown as typeof ResizeObserver;
  const stale = row({
    id: 1,
    number: 42,
    title: "Latch the cache",
    checks: "failure",
    review_decision: "review_required",
    pending_reviewers: [{ kind: "user", login: "sam", name: "Sam", avatar_url: null }],
    conflicts: true,
    created_at: "2026-10-23T15:00:00Z",
  });
  const fresh = row({
    id: 1,
    number: 42,
    title: "Latch the cache",
    checks: "success",
    review_decision: "approved",
    pending_reviewers: [],
    conflicts: false,
    created_at: "2026-10-23T15:00:00Z",
  });
  const rowsRef = { current: [stale] };
  function DetailHarness({ version }: { version: number }) {
    const [view, setView] = useState(defaultView());
    const loadPage = useCallback(
      (request: PageRequest) => Promise.resolve(pageFromRows(rowsRef.current, [auth], request)),
      [],
    );
    return (
      <PrList
        loadPage={loadPage}
        version={version}
        projects={[auth]}
        viewKey="mine"
        view={view}
        onViewChange={setView}
        onShowView={() => undefined}
        now={now}
        onOpen={() => undefined}
        onRename={() => Promise.resolve()}
        onArchive={() => undefined}
        onDelete={() => undefined}
        onEditProject={() => undefined}
        onLinkPrs={() => undefined}
        onCreateProjectWithPrs={() => Promise.resolve()}
        onDetails={() => undefined}
        onRequestReview={() => undefined}
        onBulkReview={() => undefined}
      />
    );
  }
  try {
    prRowRenderCountRef.current = 0;
    const shown = await show(<DetailHarness version={0} />);
    expect(screen.getByText("Latch the cache")).toBeInTheDocument();
    expect(screen.getByText(/Waiting/)).toBeInTheDocument();
    expect(screen.getByText("Failing")).toBeInTheDocument();
    const rendered = prRowRenderCountRef.current;
    expect(rendered).toBeGreaterThan(0);
    rowsRef.current = [fresh];
    shown.rerender(<DetailHarness version={1} />);
    await settle();
    expect(prRowRenderCountRef.current).toBeGreaterThan(rendered);
    expect(screen.queryByText(/Waiting/)).not.toBeInTheDocument();
    expect(screen.getByText("Passing")).toBeInTheDocument();
    expect(screen.queryByText("Failing")).not.toBeInTheDocument();
  } finally {
    if (prior) {
      globalThis.ResizeObserver = prior;
    } else {
      Reflect.deleteProperty(globalThis, "ResizeObserver");
    }
  }
});

test("the search field suggests qualifiers and inserts the chosen one", async () => {
  await show(<Harness rows={rows} />);
  const input = screen.getByRole("textbox", { name: "Search" }) as HTMLInputElement;
  fireEvent.focus(input);
  fireEvent.change(input, { target: { value: "au", selectionStart: 2, selectionEnd: 2 } });
  expect(screen.getByRole("option", { name: /author:/ })).toBeInTheDocument();
  fireEvent.keyDown(input, { key: "Enter" });
  expect(input).toHaveValue("author:");
  fireEvent.change(input, { target: { value: "is:", selectionStart: 3, selectionEnd: 3 } });
  fireEvent.click(screen.getByRole("option", { name: "is:draft" }));
  expect(input).toHaveValue("is:draft ");
});

test("the team filter lists the same slug from two orgs and filters each one", async () => {
  const team = (login: string): SearchRow["pending_reviewers"] => [{ kind: "team", login, name: "Platform", avatar_url: null }];
  const acme = row({
    id: 1,
    title: "Acme checkout",
    owner: "acme",
    repo: "acme/storefront",
    reviewers_requested: true,
    pending_reviewers: team("acme/platform"),
  });
  const labs = row({
    id: 2,
    title: "Labs API",
    owner: "acme-labs",
    repo: "acme-labs/api",
    reviewers_requested: true,
    pending_reviewers: team("acme-labs/platform"),
  });
  await show(<Harness rows={[acme, labs]} />);
  fireEvent.click(screen.getByRole("button", { name: "Filter menu" }));
  fireEvent.click(screen.getByRole("button", { name: /^Reviewer team/ }));
  expect(screen.getByRole("checkbox", { name: /Platform acme \(1\)$/ })).toBeInTheDocument();
  expect(screen.getByRole("checkbox", { name: /Platform acme-labs \(1\)/ })).toBeInTheDocument();
  fireEvent.click(screen.getByRole("checkbox", { name: /Platform acme \(1\)$/ }));
  await settle();
  expect(screen.getByRole("article", { name: /Acme checkout/ })).toBeInTheDocument();
  expect(screen.queryByRole("article", { name: /Labs API/ })).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("checkbox", { name: /Platform acme \(1\)$/ }));
  fireEvent.click(screen.getByRole("checkbox", { name: /Platform acme-labs \(1\)/ }));
  await settle();
  expect(screen.queryByRole("article", { name: /Acme checkout/ })).not.toBeInTheDocument();
  expect(screen.getByRole("article", { name: /Labs API/ })).toBeInTheDocument();
});


test("Approve hides when every selected PR is the viewer's own, and a mixed selection approves only the others", async () => {
  const mine = [
    row({ id: 1, title: "Migrate login", author_login: "ada" }),
    row({ id: 2, title: "Add passkeys", author_login: "Ada" }),
    row({ id: 3, title: "Fix tax rounding", author_login: "grace" }),
  ];
  const approve = vi.fn();
  await show(<Harness rows={mine} viewerLogin="ada" onApprovePullRequests={approve} />);
  const bar = () => within(screen.getByRole("region", { name: "Selection actions" }));

  fireEvent.click(screen.getByRole("checkbox", { name: "Select Migrate login" }));
  expect(bar().queryByRole("button", { name: "Approve" })).toBeNull();
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Add passkeys" }));
  expect(bar().queryByRole("button", { name: "Approve" })).toBeNull();

  fireEvent.click(screen.getByRole("checkbox", { name: "Select Fix tax rounding" }));
  fireEvent.click(bar().getByRole("button", { name: "Approve" }));
  expect(approve).toHaveBeenCalledTimes(1);
  expect(approve.mock.calls[0][0].map((target: { id: number }) => target.id)).toEqual([3]);

  // Unselecting the other person's PR hides Approve again.
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Fix tax rounding" }));
  expect(bar().queryByRole("button", { name: "Approve" })).toBeNull();
});

test("Approve covers the whole selection when the viewer is unknown or wrote none of it", async () => {
  const approve = vi.fn();
  await show(
    <Harness
      rows={[row({ id: 1, title: "Migrate login", author_login: "ada" }), row({ id: 2, title: "Add passkeys", author_login: "grace" })]}
      onApprovePullRequests={approve}
    />,
  );
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Migrate login" }));
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Add passkeys" }));
  fireEvent.click(within(screen.getByRole("region", { name: "Selection actions" })).getByRole("button", { name: "Approve" }));
  expect(approve.mock.calls[0][0].map((target: { id: number }) => target.id)).toEqual([1, 2]);
});

const reviewRows = [
  row({ id: 11, title: "Review the login flow", involvement: 2, author_login: "Lee" }),
  row({ id: 12, title: "My own PR with a team request", involvement: 3, author_login: "Ada" }),
  row({ id: 13, title: "Review the billing export", involvement: 2, author_login: "grace" }),
];

test("To review hides my own PRs by default and the checkbox brings them back", async () => {
  await show(<Harness rows={reviewRows} viewKey="to_review" viewerLogin="ada" />);
  expect(screen.getByRole("article", { name: /Review the login flow/ })).toBeInTheDocument();
  expect(screen.queryByRole("article", { name: /My own PR with a team request/ })).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Filter menu" }));
  const box = screen.getByRole("checkbox", { name: "Exclude my PRs" });
  expect(box).toBeChecked();
  fireEvent.click(box);
  await settle();
  expect(screen.getByRole("checkbox", { name: "Exclude my PRs" })).not.toBeChecked();
  expect(screen.getByRole("article", { name: /My own PR with a team request/ })).toBeInTheDocument();
  fireEvent.click(screen.getByRole("checkbox", { name: "Exclude my PRs" }));
  await settle();
  expect(screen.queryByRole("article", { name: /My own PR with a team request/ })).not.toBeInTheDocument();
});

test("a sub-view of To review also excludes my PRs by default", async () => {
  await show(<Harness rows={reviewRows} viewKey="custom:1" viewParent="to_review" viewerLogin="ada" />);
  expect(screen.queryByRole("article", { name: /My own PR with a team request/ })).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Filter menu" }));
  expect(screen.getByRole("checkbox", { name: "Exclude my PRs" })).toBeChecked();
});

test("My PRs keeps my own PRs and does not offer Exclude my PRs", async () => {
  await show(<Harness rows={reviewRows} viewKey="mine" viewerLogin="ada" />);
  expect(screen.getByRole("article", { name: /My own PR with a team request/ })).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Filter menu" }));
  expect(screen.queryByRole("checkbox", { name: "Exclude my PRs" })).not.toBeInTheDocument();
});

test("a To review config saved before Exclude my PRs existed still hides my own PRs", async () => {
  const saved = parseViewState(JSON.stringify({ grouping: "project", filters: { starred: false } }));
  expect(saved.filters.exclude_my_prs).toBeNull();
  await show(<Harness rows={reviewRows} viewKey="to_review" viewerLogin="ada" initialView={saved} />);
  expect(screen.queryByRole("article", { name: /My own PR with a team request/ })).not.toBeInTheDocument();
  expect(screen.getByRole("article", { name: /Review the billing export/ })).toBeInTheDocument();
});
