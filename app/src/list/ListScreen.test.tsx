import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { Profiler } from "react";
import { expect, test, vi } from "vitest";
import type { Api, Bootstrap, ProjectDto, ReviewTarget, SyncHint } from "../api";
import type { SearchRow } from "./paging";
import { ListScreen } from "./ListScreen";
import { memoryProjectApi } from "../memoryProjects";
import { mockDetail, mockOverview } from "../detail/mock";
import { fakeSettingsApi } from "../settings/fakes";

const boot: Bootstrap = {
  onboarding: { step: "done", completed: [], mapping_skipped: true, slack_skipped: true, finished_at: "2026-10-26T00:00:00Z" },
  resume_step: "done",
  steps: ["choose_vcs", "choose_chat", "connect_vcs", "choose_vcs_scope", "connect_chat", "chat_mapping", "done"],
  keyring: { state: "ready", message: null, can_retry: false, unsaved: false },
  github_login: "ada",
  github_connected: true,
  tracked_orgs: ["acme"],
  include_personal: false,
  org_choices: ["acme"],
  orgs_needing_sso: [],
  slack_client_id: "",
  slack_redirect_uri: "",
  slack_secret_saved: false,
  slack_workspaces: [],
  slack_mentions: "off",
  bump_broadcast: true,
  mapping_count: 0,
  sync: { phase: "idle", message: "Synced", synced_at: "2026-10-26T00:00:00Z", paused: false, revision: 0 },
  env_token: false,
  oauth_client_configured: false,
  gh_ready: false,
  gh_detail: "",
  gh_probed: true,
};

function api(projects: ProjectDto[], rows: SearchRow[] = []): Api {
  return {
    bootstrap: () => Promise.resolve(boot),
    keyringStatus: () => Promise.resolve({ state: "ready", message: null, can_retry: false, unsaved: false }),
    keyringRetry: () => Promise.resolve({ state: "ready", message: null, can_retry: false, unsaved: false }),
    saveProviders: () => Promise.resolve(),
    saveOnboarding: () => Promise.resolve(),
    connectGithub: () => Promise.reject(new Error("unused")),
    disconnectGithub: () => Promise.resolve(),
    startDevice: () => Promise.reject(new Error("unused")),
    pollDevice: () => Promise.reject(new Error("unused")),
    saveOrgs: () => Promise.resolve(),
    saveSlack: () => Promise.resolve(),
    slackManifestUrl: () => Promise.resolve(""),
    slackConnect: () =>
      Promise.resolve({ id: 9, team_name: "Acme", domain: "acme", user_name: "ada", signed_in: true, needs_sign_in: false, team_id: "T0ACME0001", enabled: true, priority: 0 }),
    slackCancelConnect: () => Promise.resolve(),
    slackRemoveWorkspace: () => Promise.resolve(),
    slackSetWorkspaceEnabled: () => Promise.resolve([]),
    slackSetWorkspaceOrder: () => Promise.resolve([]),
    reviewTargets: () => Promise.resolve([]),
    searchSlackTargets: () => Promise.resolve([]),
    sendRereviewDm: () => Promise.reject(new Error("unused")),
    slackPeople: () => Promise.resolve([]),
    forgetSlackPerson: () => Promise.resolve(),
    reviewPreview: (_prId: number, target: ReviewTarget) =>
      Promise.resolve({
        target,
        action: "request" as const,
        text: "Hi, could you review this?",
        warnings: [],
        pr_warnings: [],
        signed_in: true,
        bump_count: 0,
        permalink: null,
        broadcast: true,
      }),
    bulkPreview: () => Promise.resolve({ cards: [], skipped: [], pr_warnings: [] }),
    sendBulk: () => Promise.resolve({ batch_id: "bulk-1", results: [], indicators: [], marked_ready: [] }),
    sendReview: (_prId: number, target: ReviewTarget) =>
      Promise.resolve({
        requested_at: new Date().toISOString(),
        last_bumped_at: null,
        bump_count: 0,
        workspace: target.workspace,
        channel_id: target.channel_id,
        channel_name: target.channel_name,
        permalink: `https://acme.slack.com/archives/${target.channel_id}/p1700000000000100`,
        root_ts: "1700000000.000100",
        source: "app",
      }),
    importMapping: () => Promise.resolve({ rows: 0 }),
    finish: () => Promise.resolve(boot.sync),
    syncNow: () => Promise.resolve(boot.sync),
    syncStatus: () => Promise.resolve(boot.sync),
    fullResync: () => Promise.resolve(boot.sync),
    probeGh: () => Promise.resolve({ gh_ready: false, gh_detail: "" }),
    listProjects: () => Promise.resolve([...projects]),
    createProject: vi.fn((name: string) => {
      const project = { id: projects.length + 1, name, color: "#7c5cbf", archived: false, description: "", sort_order: projects.length , jira_links: [] };
      projects.push(project);
      return Promise.resolve(project);
    }),
    renameProject: () => Promise.resolve(),
    archiveProject: () => Promise.resolve(),
    deleteProject: () => Promise.resolve(),
    setProjectDescription: (id: number, description: string) => Promise.resolve({ id, name: "Project", color: "#7c3aed", archived: false, description, sort_order: 0, jira_links: [] }),
    addJiraLink: (_id: number, link: { text?: string }) => Promise.resolve({ id: 1, key: link.text ?? "", url: "", href: null }),
    removeJiraLink: () => Promise.resolve(),
    setJiraLinks: () => Promise.resolve([]),
    prNote: (prId: number) => Promise.resolve({ pr_id: prId, note: "", updated_at: null }),
    setPrNote: (prId: number, note: string) => Promise.resolve({ pr_id: prId, note, updated_at: null }),
    setPrStarred: (_id: number, starred: boolean) => Promise.resolve(starred),
    markPrsRead: () => Promise.resolve(),
    setPrsSnooze: () => Promise.resolve(),
    setPrsMuted: () => Promise.resolve(),
    ...memoryProjectApi(rows, projects),
    loadViewState: () => Promise.resolve(null),
    saveViewState: () => Promise.resolve(),
    openExternal: () => Promise.resolve(),
    prDetail: () => Promise.reject(new Error("unused")),
    prOverview: () => Promise.resolve(null),
    setAutoMerge: () => Promise.reject(new Error("unused")),
    setPrDraft: () => Promise.reject(new Error("unused")),
    mergePr: () => Promise.reject(new Error("unused")),
    enqueuePullRequest: () => Promise.reject(new Error("unused")),
    dequeuePullRequest: () => Promise.reject(new Error("unused")),
    enqueuePullRequests: () => Promise.reject(new Error("unused")),
    closePullRequests: () => Promise.reject(new Error("unused")),
    previewApprovals: (ids: number[]) =>
      Promise.resolve(
        ids.map((id) => ({
          id,
          repo: "acme/widgets",
          number: id,
          title: `PR ${id}`,
          action: "approve" as const,
          reason: null,
          message: null,
          head_sha: `sha-${id}`,
          draft: false,
          approved_earlier: false,
        })),
      ),
    approvePullRequests: () => Promise.reject(new Error("unused")),
    prBranchStatus: () => Promise.reject(new Error("unused")),
    updatePrBranch: () => Promise.reject(new Error("unused")),
    prSlackContext: () => Promise.resolve([]),
    slackRequestMessages: () => Promise.resolve([]),
    editSlackRequest: () => Promise.reject(new Error("not in tests")),
    prSlackMentions: () => Promise.resolve([]),
    saveSlackMentions: () => Promise.resolve(),
    ...fakeSettingsApi(),
  };
}

test("sidebar rows show how many pull requests match a view or belong to a project", async () => {
  const authored = pr(7, "Add passkeys");
  authored.project_ids = [1];
  const shared = pr(8, "Fix tax rounding");
  shared.project_ids = [1, 2];
  const review = pr(9, "Please review");
  review.involvement = 2;
  review.project_ids = [2];
  const merged = pr(10, "Ship the widget");
  merged.state = "merged";
  merged.project_ids = [2];
  const projects = [
    { id: 1, name: "Auth", color: "#7c5cbf", archived: false, description: "", sort_order: 2, jira_links: [] },
    { id: 2, name: "Billing reconciliation and exports", color: "#3f6f8f", archived: false, description: "", sort_order: 0, jira_links: [] },
    { id: 3, name: "Empty launch", color: "#2f855a", archived: false, description: "", sort_order: 1, jira_links: [] },
  ];
  render(<ListScreen api={api(projects, [authored, shared, review, merged])} boot={boot} onBoot={() => undefined} />);
  expect(await screen.findByRole("group", { name: "My PRs, 2" })).toBeInTheDocument();
  expect(screen.getByRole("group", { name: "To review, 1" })).toBeInTheDocument();
  expect(screen.getByRole("group", { name: "Bumps due" })).toBeInTheDocument();

  const viewsHeading = screen.getByRole("heading", { name: "Views" });
  const projectsHeading = screen.getByRole("heading", { name: "Projects" });
  expect(viewsHeading.className).toBe(projectsHeading.className);
  expect(screen.getByRole("button", { name: "New view" }).className).toBe(screen.getByRole("button", { name: "New project" }).className);
  expect(within(screen.getByRole("navigation", { name: "Views" })).queryByRole("button", { name: "New view" })).toBeNull();

  const auth = await screen.findByRole("group", { name: "Auth, 2" });
  expect(within(auth).getByText("2")).toHaveClass("text-slate-400", "tabular-nums");
  const billing = screen.getByRole("group", { name: "Billing reconciliation and exports, 2" });
  const name = within(billing).getByText("Billing reconciliation and exports");
  expect(name).toHaveClass("truncate");
  expect(name.closest("button")).toHaveClass("pr-11");
  expect(screen.getByRole("group", { name: "Empty launch" }).querySelector(".tabular-nums")).toBeNull();

  const badge = within(billing).getByText("2");
  const menu = within(billing).getByRole("button", { name: "Project menu" });
  expect(badge.parentElement).toBe(menu.parentElement);
  expect(badge.parentElement).toHaveClass("absolute");
  expect(badge).toHaveClass("group-hover:invisible", "pointer-events-none");
  expect(badge).not.toHaveClass("invisible");
  expect(menu).toHaveClass("opacity-0", "pointer-events-none", "group-hover:opacity-100", "group-hover:pointer-events-auto");
  expect(screen.getByRole("button", { name: "My PRs" })).toHaveAttribute("aria-current", "page");

  fireEvent.click(menu);
  expect(within(billing).getByText("2")).toHaveClass("invisible");
  expect(within(billing).getByRole("button", { name: "Project menu" })).toHaveClass("opacity-100", "pointer-events-auto");
  expect(screen.getByRole("button", { name: "My PRs" })).toHaveAttribute("aria-current", "page");
  expect(screen.getByRole("menuitem", { name: "Edit auto-link rules" })).toBeInTheDocument();
  expect(screen.getByRole("menuitem", { name: "Archive project" })).toBeInTheDocument();
  fireEvent.click(screen.getByRole("menuitem", { name: "Delete project" }));
  const confirm = screen.getByRole("dialog", { name: "Delete Billing reconciliation and exports? This cannot be undone." });
  expect(confirm).toHaveTextContent("Delete Billing reconciliation and exports? This cannot be undone.");
  fireEvent.click(within(confirm).getByRole("button", { name: "Cancel" }));
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

  fireEvent.contextMenu(within(auth).getByRole("button", { name: "Auth" }));
  expect(screen.getByRole("menu", { name: "Actions for Auth" })).toBeInTheDocument();
});

test("an empty Projects section offers to create one, and Settings lives in the footer account menu", async () => {
  const fake = api([]);
  render(<ListScreen api={fake} boot={boot} onBoot={() => undefined} />);
  const projects = screen.getByRole("region", { name: "Projects" });
  expect(within(projects).getByText(/No projects yet/)).toBeInTheDocument();
  expect(within(projects).queryByRole("button", { name: /Settings/ })).not.toBeInTheDocument();
  fireEvent.click(within(screen.getByRole("contentinfo")).getByRole("button", { name: /account menu/ }));
  expect(screen.getByRole("menuitem", { name: "Settings" })).toBeInTheDocument();

  fireEvent.click(within(projects).getByRole("button", { name: "Create project" }));
  const input = screen.getByRole("textbox", { name: "Project name" });
  fireEvent.change(input, { target: { value: "  " } });
  fireEvent.submit(input);
  expect(await screen.findByText(/cannot be empty/)).toBeInTheDocument();
  fireEvent.change(input, { target: { value: "Checkout" } });
  fireEvent.submit(input);
  await waitFor(() => expect(fake.createProject).toHaveBeenCalledWith("Checkout"));
  expect(await within(projects).findByRole("button", { name: "Checkout" })).toHaveAttribute("aria-current", "page");
  expect(within(projects).queryByText(/No projects yet/)).not.toBeInTheDocument();
});

test("sidebar projects are alphabetical and stay that way after create and rename", async () => {
  const stored = [
    { id: 4, name: "zeta", color: "#4a5568", archived: false, description: "", sort_order: 0, jira_links: [] },
    { id: 1, name: "Alpha", color: "#7c5cbf", archived: false, description: "", sort_order: 3, jira_links: [] },
    { id: 3, name: "beta 10", color: "#3f6f8f", archived: false, description: "", sort_order: 1, jira_links: [] },
    { id: 2, name: "beta 2", color: "#2f855a", archived: false, description: "", sort_order: 2, jira_links: [] },
    { id: 5, name: "aaa", color: "#c53030", archived: true, description: "", sort_order: 0, jira_links: [] },
  ];
  const fake = api(stored);
  fake.renameProject = vi.fn((_id: number, name: string) => {
    const project = stored.find((item) => item.id === _id);
    if (project) {
      project.name = name;
    }
    return Promise.resolve();
  });
  render(<ListScreen api={fake} boot={boot} onBoot={() => undefined} />);
  const region = screen.getByRole("region", { name: "Projects" });
  const names = () =>
    within(region)
      .getAllByRole("button")
      .filter((button) => !button.hasAttribute("aria-expanded"))
      .map((button) => button.textContent)
      .filter((name) => name && name !== "");
  await waitFor(() => expect(names()).toEqual(["Alpha", "beta 2", "beta 10", "zeta"]));
  expect(within(screen.getByRole("navigation", { name: "Views" })).getByRole("button", { name: "My PRs" })).toBeInTheDocument();
  expect(within(screen.getByRole("navigation", { name: "Views" })).getByRole("button", { name: "To review" })).toBeInTheDocument();
  expect(within(region).queryByRole("button", { name: "aaa" })).not.toBeInTheDocument();

  fireEvent.click(within(region).getByRole("button", { name: "New project" }));
  fireEvent.change(screen.getByRole("textbox", { name: "Project name" }), { target: { value: "aardvark" } });
  fireEvent.submit(screen.getByRole("textbox", { name: "Project name" }));
  await waitFor(() => expect(names()[0]).toBe("aardvark"));

  fireEvent.click(within(region).getByRole("button", { name: "Alpha" }));
  fireEvent.doubleClick(screen.getByRole("heading", { name: "Alpha" }));
  const rename = screen.getByRole("textbox", { name: "Rename Alpha" });
  fireEvent.change(rename, { target: { value: "yarn" } });
  fireEvent.keyDown(rename, { key: "Enter" });
  await waitFor(() => expect(fake.renameProject).toHaveBeenCalled());
  await waitFor(() => expect(names()).toEqual(["aardvark", "beta 2", "beta 10", "yarn", "zeta"]));
});

test("dropping PRs on a sidebar project links them, confirms and offers Undo", async () => {
  const fake = api([{ id: 1, name: "Checkout", color: "#7c5cbf", archived: false, description: "", sort_order: 0 , jira_links: [] }]);
  const undo = [
    { pr_id: 4, before: null, rule_id: null },
    { pr_id: 5, before: "excluded" as const, rule_id: null },
  ];
  fake.linkPrs = vi.fn(() => Promise.resolve({ changed: 2, undo }));
  fake.undoLinkPrs = vi.fn(() => Promise.resolve(2));
  render(<ListScreen api={fake} boot={boot} onBoot={() => undefined} />);
  const target = await within(screen.getByRole("region", { name: "Projects" })).findByRole("button", { name: "Checkout" });
  const data = new Map([["application/x-pr-nexus-prs", "[4,5]"]]);
  const dataTransfer = { types: [...data.keys()], getData: (type: string) => data.get(type) ?? "", dropEffect: "none" };
  fireEvent.dragOver(target, { dataTransfer });
  fireEvent.drop(target, { dataTransfer });
  await waitFor(() => expect(fake.linkPrs).toHaveBeenCalledWith(1, [4, 5]));
  expect(await screen.findByRole("status")).toHaveTextContent("Added 2 PRs to Checkout");
  fireEvent.click(within(screen.getByRole("status")).getByRole("button", { name: "Undo" }));
  await waitFor(() => expect(fake.undoLinkPrs).toHaveBeenCalledWith(1, undo));
  expect(await screen.findByRole("status")).toHaveTextContent("Undid adding 2 PRs to Checkout");
});

test("a failed first load shows the error with Try again", async () => {
  let fail = true;
  const base = api([]);
  const fake: Api = {
    ...base,
    listPage: (request) => (fail ? Promise.reject(new Error("database is locked")) : base.listPage(request)),
  };
  render(<ListScreen api={fake} boot={boot} onBoot={() => undefined} />);
  expect(await screen.findByRole("alert")).toHaveTextContent(/database is locked/);
  fail = false;
  fireEvent.click(screen.getByRole("button", { name: "Try again" }));
  await waitFor(() => expect(screen.queryByText(/database is locked/)).not.toBeInTheDocument());
});

test("the skipped-mapping hint opens Settings → Mappings", async () => {
  window.localStorage.clear();
  const slack = { ...boot, slack_workspaces: [{ id: 1, team_name: "Acme", domain: "acme", user_name: "ada", signed_in: true, needs_sign_in: false, team_id: "T0ACME0002", enabled: true, priority: 1 }] };
  render(<ListScreen api={api([])} boot={slack} onBoot={() => undefined} />);
  fireEvent.click(await screen.findByRole("button", { name: "Map team channels" }));
  expect(await screen.findByRole("tab", { name: "Review" })).toHaveAttribute("aria-selected", "true");
  expect(await screen.findByRole("heading", { name: "Mappings" })).toBeInTheDocument();
  expect(await screen.findByText("No team channels mapped yet.")).toBeInTheDocument();
});

function pr(id: number, title: string): SearchRow {
  return {
    id,
    number: id,
    title,
    url: `https://github.com/acme/widgets/pull/${id}`,
    body: "",
    owner: "acme",
    repo: "acme/widgets",
    author_login: "ada",
    head_ref: `feature/pr-${id}`,
    is_draft: false,
    state: "open",
    checks: "success",
    review_decision: null,
    unresolved_threads: 0,
    total_threads: 0,
    involvement: 1,
    updated_at: "2026-10-26T11:00:00Z",
    created_at: "2026-10-20T11:00:00Z",
    hidden: false,
    project_ids: [],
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
  };
}

test("the sidebar's new-project field can take the current selection", async () => {
  const fake = api([{ id: 1, name: "Checkout", color: "#7c5cbf", archived: false, description: "", sort_order: 0 , jira_links: [] }], [pr(7, "Add passkeys"), pr(8, "Fix tax rounding")]);
  const create = vi.spyOn(fake, "createProjectWithPrs");
  render(<ListScreen api={fake} boot={boot} onBoot={() => undefined} />);
  fireEvent.click(await screen.findByRole("checkbox", { name: /Select Add passkeys/ }));
  const projects = screen.getByRole("region", { name: "Projects" });
  fireEvent.click(within(projects).getByRole("button", { name: "New project" }));
  const withSelection = screen.getByRole("checkbox", { name: "Add 1 selected PR" });
  expect(withSelection).toBeChecked();
  const input = screen.getByRole("textbox", { name: "Project name" });
  fireEvent.change(input, { target: { value: "Launch" } });
  fireEvent.submit(input);
  await waitFor(() => expect(create).toHaveBeenCalledWith("Launch", [7]));
  expect(await screen.findByRole("status")).toHaveTextContent("Created Launch with 1 PR");
  expect(await within(projects).findByRole("button", { name: "Launch" })).toHaveAttribute("aria-current", "page");
});

test("Approve in the selection bar checks the selected PRs, approves them, and reloads the list", async () => {
  const fake = api([], [
    { ...pr(7, "Add passkeys"), author_login: "grace" },
    { ...pr(8, "Fix tax rounding"), author_login: "lee" },
  ]);
  const approve = vi.spyOn(fake, "approvePullRequests").mockResolvedValue([
    { id: 7, repo: "acme/widgets", number: 7, title: "PR 7", outcome: "approved", reason: null, message: null, draft: false },
    { id: 8, repo: "acme/widgets", number: 8, title: "PR 8", outcome: "approved", reason: null, message: null, draft: false },
  ]);
  const preview = vi.spyOn(fake, "previewApprovals");
  render(<ListScreen api={fake} boot={boot} onBoot={() => undefined} />);
  fireEvent.click(await screen.findByRole("checkbox", { name: /Select Add passkeys/ }));
  fireEvent.click(screen.getByRole("checkbox", { name: /Select Fix tax rounding/ }));
  fireEvent.click(within(screen.getByRole("region", { name: "Selection actions" })).getByRole("button", { name: "Approve" }));
  await waitFor(() => expect(preview).toHaveBeenCalledWith([7, 8]));
  fireEvent.click(await screen.findByRole("button", { name: "Approve 2 PRs" }));
  await waitFor(() =>
    expect(approve).toHaveBeenCalledWith(
      [
        { id: 7, head_sha: "sha-7" },
        { id: 8, head_sha: "sha-8" },
      ],
      "",
    ),
  );
  expect(await screen.findByRole("status")).toHaveTextContent("Approved 2 pull requests.");
  expect(screen.queryByRole("dialog")).toBeNull();
});

test("Add to project → New project from selection creates it, confirms, and highlights it", async () => {
  const fake = api([{ id: 1, name: "Checkout", color: "#7c5cbf", archived: false, description: "", sort_order: 0 , jira_links: [] }], [pr(7, "Add passkeys"), pr(8, "Fix tax rounding")]);
  const create = vi.spyOn(fake, "createProjectWithPrs");
  render(<ListScreen api={fake} boot={boot} onBoot={() => undefined} />);
  fireEvent.click(await screen.findByRole("checkbox", { name: /Select Add passkeys/ }));
  fireEvent.click(screen.getByRole("checkbox", { name: /Select Fix tax rounding/ }));
  fireEvent.click(screen.getByRole("button", { name: "Add to project" }));
  fireEvent.click(screen.getByRole("menuitem", { name: /New project from selection/ }));
  const input = screen.getByRole("textbox", { name: "New project name" });
  fireEvent.change(input, { target: { value: "Launch" } });
  fireEvent.submit(input);
  await waitFor(() => expect(create).toHaveBeenCalledWith("Launch", [7, 8]));
  expect(await screen.findByRole("status")).toHaveTextContent("Created Launch with 2 PRs");
  const entry = await within(screen.getByRole("region", { name: "Projects" })).findByRole("button", { name: "Launch" });
  expect(entry).toHaveAttribute("data-project-id");
  expect(entry.className).toMatch(/ring-violet-400/);
});

function listRow(id: number, title: string): SearchRow {
  return {
    id,
    number: id,
    title,
    url: `https://github.com/acme/widgets/pull/${id}`,
    body: "",
    owner: "acme",
    repo: "acme/widgets",
    author_login: "ada",
    head_ref: `feature/pr-${id}`,
    is_draft: false,
    state: "open",
    checks: "success",
    review_decision: null,
    unresolved_threads: 0,
    total_threads: 0,
    involvement: 1,
    updated_at: "2026-10-26T11:00:00Z",
    created_at: "2026-10-20T11:00:00Z",
    hidden: false,
    project_ids: [],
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
  };
}

test("details open beside the list, follow the clicked row, and close on Esc", async () => {
  const fake = api([], [listRow(1, "Migrate login"), listRow(2, "Add passkeys")]);
  fake.prDetail = (id: number) => Promise.resolve(mockDetail(id));
  fake.prOverview = vi.fn(() => Promise.resolve(mockOverview()));
  render(<ListScreen api={fake} boot={boot} onBoot={() => undefined} />);
  fireEvent.click(await screen.findByRole("button", { name: /^(?!Star |Open )[^]*Migrate login/ }));
  const panel = await screen.findByTestId("detail-panel");
  expect(within(panel).getByRole("heading", { name: /Migrate login/ })).toBeInTheDocument();
  // The list stays usable: another row switches the panel instead of being blocked by it.
  fireEvent.click(screen.getByRole("button", { name: /^(?!Star |Open )[^]*Add passkeys/ }));
  expect(await within(screen.getByTestId("detail-panel")).findByRole("heading", { name: /Add passkeys/ })).toBeInTheDocument();
  fireEvent.keyDown(document, { key: "Escape" });
  await waitFor(() => expect(screen.queryByTestId("detail-panel")).not.toBeInTheDocument());
});

test("a link the app refuses to open says why instead of doing nothing", async () => {
  const fake = api([], [listRow(1, "Migrate login")]);
  fake.openExternal = () => Promise.reject({ code: "validation", message: "That link cannot be opened" });
  render(<ListScreen api={fake} boot={boot} onBoot={() => undefined} />);
  fireEvent.click(await screen.findByRole("button", { name: "Open Migrate login on GitHub" }));
  expect(await screen.findByText("That link cannot be opened")).toBeInTheDocument();
});

test("a pull request opened from a notification is marked read like a clicked one", async () => {
  const unread = { ...listRow(1, "Migrate login"), unread: true };
  const fake = api([], [unread]);
  fake.prDetail = (id: number) => Promise.resolve(mockDetail(id));
  fake.prOverview = () => Promise.resolve(mockOverview());
  fake.markPrsRead = vi.fn(() => Promise.resolve());
  let open: ((payload: unknown) => void) | undefined;
  fake.onOpenRequest = (onOpen) => {
    open = onOpen;
    return () => undefined;
  };
  render(<ListScreen api={fake} boot={boot} onBoot={() => undefined} />);
  await screen.findByText("Migrate login");
  open?.({ view: "mine", pr_id: 1 });
  await screen.findByTestId("detail-panel");
  await waitFor(() => expect(fake.markPrsRead).toHaveBeenCalledWith([1]));
});

test("a list reload counts each sidebar view once", async () => {
  const fake = api([], [listRow(1, "Migrate login")]);
  fake.dueBumps = () => Promise.resolve([{ pr_id: 1 } as Awaited<ReturnType<NonNullable<Api["dueBumps"]>>>[number]]);
  let changed: (() => void) | undefined;
  fake.onDataChanged = (onChange) => {
    changed = onChange;
    return () => undefined;
  };
  fake.syncStatus = () => Promise.resolve({ ...boot.sync, revision: 1 });
  const page = fake.listPage.bind(fake);
  const requests: string[] = [];
  fake.listPage = (request) => {
    // The clock moves between runs; the request is otherwise the same.
    requests.push(JSON.stringify({ ...request, now: null }));
    return page(request);
  };
  render(<ListScreen api={fake} boot={boot} onBoot={() => undefined} />);
  await screen.findByText("Migrate login");
  await new Promise((resolve) => setTimeout(resolve, 50));
  requests.length = 0;
  changed?.();
  await waitFor(() => expect(requests.length).toBeGreaterThan(0));
  await new Promise((resolve) => setTimeout(resolve, 50));
  expect(requests.length).toBe(new Set(requests).size);
});

test("the sync details offer a full resync that calls the full command", async () => {
  const fake = api([]);
  const fullResync = vi.fn(() => Promise.resolve({ ...boot.sync, revision: 1 }));
  const syncNow = vi.fn(() => Promise.resolve(boot.sync));
  render(<ListScreen api={{ ...fake, fullResync, syncNow }} boot={boot} onBoot={() => {}} />);
  fireEvent.click(await screen.findByRole("button", { name: /sync details/ }));
  fireEvent.click(screen.getByRole("button", { name: "Full resync" }));
  await waitFor(() => expect(fullResync).toHaveBeenCalledTimes(1));
  expect(syncNow).not.toHaveBeenCalled();
});

test("a sync that ends while the label says Syncing… switches to Synced", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  try {
    const fake = api([]);
    const running = { ...boot.sync, phase: "syncing", message: "Syncing… 911 so far" };
    const done = { ...boot.sync, phase: "ok", message: "Synced · 911 pull requests", synced_at: new Date().toISOString(), revision: 1 };
    const syncStatus = vi.fn().mockResolvedValueOnce(running).mockResolvedValue(done);
    render(<ListScreen api={{ ...fake, syncStatus }} boot={{ ...boot, sync: running }} onBoot={() => {}} />);
    expect(await screen.findByRole("button", { name: /Syncing… 911 so far, sync details/ })).toBeInTheDocument();
    await vi.advanceTimersByTimeAsync(1_200);
    expect(await screen.findByRole("button", { name: /^Synced · just now, sync details/ })).toBeInTheDocument();
    expect(screen.queryByText(/Syncing…/)).not.toBeInTheDocument();
  } finally {
    vi.useRealTimers();
  }
});

test("a failed Sync now does not stay on the optimistic Syncing…", async () => {
  const fake = api([]);
  const failed = { ...boot.sync, phase: "error", message: "Sync failed · network down" };
  const syncNow = vi.fn(() => Promise.reject(new Error("network down")));
  const syncStatus = vi.fn(() => Promise.resolve(failed));
  render(<ListScreen api={{ ...fake, syncNow, syncStatus }} boot={boot} onBoot={() => {}} />);
  fireEvent.click(await screen.findByRole("button", { name: "Refresh" }));
  expect(await screen.findByRole("button", { name: /^Sync failed · network down, sync details/ })).toBeInTheDocument();
});

test("the clock skips ticks while the window is hidden and catches up when shown", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  try {
    const synced = { ...boot.sync, synced_at: new Date().toISOString() };
    render(<ListScreen api={{ ...api([]), syncStatus: () => Promise.resolve(synced) }} boot={{ ...boot, sync: synced }} onBoot={() => {}} />);
    expect(await screen.findByRole("button", { name: /^Synced · just now, sync details/ })).toBeInTheDocument();
    Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
    await vi.advanceTimersByTimeAsync(120_000);
    expect(screen.getByRole("button", { name: /^Synced · just now, sync details/ })).toBeInTheDocument();
    Reflect.deleteProperty(document, "hidden");
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(screen.getByRole("button", { name: /^Synced · 2m ago, sync details/ })).toBeInTheDocument();
  } finally {
    Reflect.deleteProperty(document, "hidden");
    vi.useRealTimers();
  }
});

test("an unchanged status while syncing does not re-render the screen", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  try {
    const running = { ...boot.sync, phase: "syncing", message: "Syncing… 911 so far" };
    let status = running;
    const syncStatus = vi.fn(() => Promise.resolve({ ...status }));
    let commits = 0;
    render(
      <Profiler id="list" onRender={() => (commits += 1)}>
        <ListScreen api={{ ...api([]), syncStatus }} boot={{ ...boot, sync: running }} onBoot={() => {}} />
      </Profiler>,
    );
    expect(await screen.findByRole("button", { name: /Syncing… 911 so far, sync details/ })).toBeInTheDocument();
    await vi.advanceTimersByTimeAsync(1_000);
    commits = 0;
    const polls = syncStatus.mock.calls.length;
    await vi.advanceTimersByTimeAsync(2_000);
    expect(syncStatus.mock.calls.length).toBeGreaterThan(polls);
    expect(commits).toBe(0);
    status = { ...running, message: "Syncing… 950 so far" };
    await vi.advanceTimersByTimeAsync(600);
    expect(await screen.findByRole("button", { name: /Syncing… 950 so far, sync details/ })).toBeInTheDocument();
  } finally {
    vi.useRealTimers();
  }
});

test("opening To review starts the review sync once and offers more", async () => {
  const fake = api([]);
  const reviews = { state: "ready" as const, message: "", total: 412, loaded: 100, window: 100 };
  const activateReviews = vi.fn(() => Promise.resolve({ ...boot.sync, reviews }));
  const loadMoreReviews = vi.fn(() => Promise.resolve({ ...boot.sync, reviews: { ...reviews, state: "loading" as const } }));
  render(<ListScreen api={{ ...fake, activateReviews, loadMoreReviews }} boot={boot} onBoot={() => {}} />);
  expect(activateReviews).not.toHaveBeenCalled();
  fireEvent.click(await screen.findByRole("button", { name: /To review/ }));
  await waitFor(() => expect(activateReviews).toHaveBeenCalledTimes(1));
  expect(await screen.findByText(/100 of 412 loaded/)).toBeInTheDocument();
  fireEvent.click(await screen.findByRole("button", { name: "Load more review requests" }));
  await waitFor(() => expect(loadMoreReviews).toHaveBeenCalledTimes(1));
});

test("To review filters with a GitHub qualifier search GitHub, debounced, with their own window", async () => {
  const fake = api([]);
  const reviews = { state: "ready" as const, message: "", total: 412, loaded: 100, window: 100 };
  const saved = JSON.stringify({ filters: { ci: ["failing"] } });
  const loadViewState = (key: string) => Promise.resolve(key === "to_review" ? saved : null);
  const filtered = { key: "||status:failure", state: "ready" as const, message: "", total: 57, loaded: 40, window: 100, retry_at: null };
  const activateReviews = vi.fn(() => Promise.resolve({ ...boot.sync, reviews }));
  const filterReviews = vi.fn(() => Promise.resolve({ ...boot.sync, revision: 1, reviews: { ...reviews, filtered } }));
  const loadMoreReviews = vi.fn(() => Promise.resolve({ ...boot.sync, reviews }));
  render(<ListScreen api={{ ...fake, loadViewState, activateReviews, filterReviews, loadMoreReviews }} boot={boot} onBoot={() => {}} />);
  fireEvent.click(await screen.findByRole("button", { name: /To review/ }));
  await waitFor(() => expect(filterReviews).toHaveBeenCalledTimes(1), { timeout: 3_000 });
  expect(filterReviews).toHaveBeenCalledWith(
    { orgs: [], repos: [], draft: null, review: null, ci: "failure", teams: [], assignees: [], unassigned: false },
    false,
  );
  expect(await screen.findByText(/40 of 57 loaded/)).toBeInTheDocument();
  fireEvent.click(await screen.findByRole("button", { name: "Load more review requests" }));
  await waitFor(() =>
    expect(filterReviews).toHaveBeenLastCalledWith(
      { orgs: [], repos: [], draft: null, review: null, ci: "failure", teams: [], assignees: [], unassigned: false },
      true,
    ),
  );
  expect(loadMoreReviews).not.toHaveBeenCalled();
});

test("free text stays on this machine and a qualifier searches GitHub", async () => {
  const fake = api([]);
  const searchGithubQuery = vi.fn(() => Promise.resolve({ ok: true, message: "", ids: [], total: 0, openOnly: true }));
  render(<ListScreen api={{ ...fake, searchGithubQuery }} boot={boot} onBoot={() => {}} />);
  const input = await screen.findByRole("textbox", { name: "Search" });
  fireEvent.change(input, { target: { value: "passkeys" } });
  await new Promise((resolve) => setTimeout(resolve, 700));
  expect(searchGithubQuery).not.toHaveBeenCalled();
  fireEvent.change(input, { target: { value: "author:me passkeys" } });
  await waitFor(() => expect(searchGithubQuery).toHaveBeenCalled(), { timeout: 3_000 });
  expect(searchGithubQuery).toHaveBeenCalledWith("author:me", [], expect.any(Number), 100);
});

type Search = { ok: boolean; message: string; ids: number[]; total: number; openOnly: boolean };

function deferredSearch() {
  const calls: Array<(result: Search) => void> = [];
  const searchGithubQuery = vi.fn(() => new Promise<Search>((resolve) => calls.push(resolve)));
  return { searchGithubQuery, calls };
}

const found = (ids: number[]): Search => ({ ok: true, message: "", ids, total: ids.length, openOnly: true });

test("coming back to a searched view shows its last result at once and does not search again", async () => {
  const fake = api([], [pr(7, "Add passkeys"), pr(8, "Fix tax rounding")]);
  const { searchGithubQuery, calls } = deferredSearch();
  render(<ListScreen api={{ ...fake, searchGithubQuery }} boot={boot} onBoot={() => {}} />);
  const input = await screen.findByRole("textbox", { name: "Search" });
  fireEvent.change(input, { target: { value: "author:me" } });
  await waitFor(() => expect(searchGithubQuery).toHaveBeenCalledTimes(1), { timeout: 3_000 });
  const region = screen.getByRole("region", { name: "Pull requests" });
  expect(within(region).getByText("Searching GitHub…")).toBeInTheDocument();
  expect(screen.queryByText("No open PRs in your tracked orgs")).toBeNull();
  await act(async () => calls[0](found([7])));
  expect(await within(region).findByText("Add passkeys")).toBeInTheDocument();
  expect(within(region).queryByText("Fix tax rounding")).toBeNull();
  expect(within(region).queryByText("Searching GitHub…")).toBeNull();

  fireEvent.click(await screen.findByRole("button", { name: /To review/ }));
  fireEvent.click(await screen.findByRole("button", { name: /My PRs/ }));
  fireEvent.change(await screen.findByRole("textbox", { name: "Search" }), { target: { value: "author:me" } });
  expect(await within(screen.getByRole("region", { name: "Pull requests" })).findByText("Add passkeys")).toBeInTheDocument();
  expect(screen.queryByText("Searching GitHub…")).toBeNull();
  await new Promise((resolve) => setTimeout(resolve, 700));
  expect(searchGithubQuery).toHaveBeenCalledTimes(1);
});

test("Refresh this view searches again while the previous rows stay on screen", async () => {
  const fake = api([], [pr(7, "Add passkeys"), pr(8, "Fix tax rounding")]);
  const { searchGithubQuery, calls } = deferredSearch();
  render(<ListScreen api={{ ...fake, searchGithubQuery }} boot={boot} onBoot={() => {}} />);
  fireEvent.change(await screen.findByRole("textbox", { name: "Search" }), { target: { value: "author:me" } });
  await waitFor(() => expect(searchGithubQuery).toHaveBeenCalledTimes(1), { timeout: 3_000 });
  await act(async () => calls[0](found([7])));
  const region = screen.getByRole("region", { name: "Pull requests" });
  await within(region).findByText("Add passkeys");

  const refresh = screen.getByRole("button", { name: "Refresh this view" });
  expect(refresh).toBeEnabled();
  fireEvent.click(refresh);
  await waitFor(() => expect(searchGithubQuery).toHaveBeenCalledTimes(2));
  expect(within(region).getByText("Searching GitHub…")).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Refresh this view" })).toBeDisabled();
  expect(within(region).getByText("Add passkeys")).toBeInTheDocument();

  await act(async () => calls[1](found([8])));
  expect(await within(region).findByText("Fix tax rounding")).toBeInTheDocument();
  expect(within(region).queryByText("Add passkeys")).toBeNull();
  expect(within(region).queryByText("Searching GitHub…")).toBeNull();
  expect(screen.getByRole("button", { name: "Refresh this view" })).toBeEnabled();
});

test("a view with no search of its own has Refresh this view disabled", async () => {
  render(<ListScreen api={api([], [pr(7, "Add passkeys")])} boot={boot} onBoot={() => {}} />);
  await screen.findByText("Add passkeys");
  expect(screen.getByRole("button", { name: "Refresh this view" })).toBeDisabled();
});

test("a sync makes a cached view search again, with the cached rows still shown", async () => {
  const fake = api([], [pr(7, "Add passkeys"), pr(8, "Fix tax rounding")]);
  const { searchGithubQuery, calls } = deferredSearch();
  render(<ListScreen api={{ ...fake, searchGithubQuery }} boot={boot} onBoot={() => {}} />);
  const type = async () => fireEvent.change(await screen.findByRole("textbox", { name: "Search" }), { target: { value: "author:me" } });
  await type();
  await waitFor(() => expect(searchGithubQuery).toHaveBeenCalledTimes(1), { timeout: 3_000 });
  await act(async () => calls[0](found([7])));
  await screen.findByText("Add passkeys");

  fireEvent.click(await screen.findByRole("button", { name: "Refresh" }));
  fireEvent.click(await screen.findByRole("button", { name: /To review/ }));
  fireEvent.click(await screen.findByRole("button", { name: /My PRs/ }));
  await type();
  await waitFor(() => expect(searchGithubQuery).toHaveBeenCalledTimes(2));
  expect(screen.getByText("Add passkeys")).toBeInTheDocument();
  expect(screen.getByText("Searching GitHub…")).toBeInTheDocument();
});

test("To review still searches GitHub for free text and does not replace the list", async () => {
  const fake = api([]);
  const searchReviews = vi.fn(() => Promise.resolve(boot.sync));
  const searchGithubQuery = vi.fn(() => Promise.resolve({ ok: true, message: "", ids: [], total: 0, openOnly: true }));
  const activateReviews = vi.fn(() => Promise.resolve(boot.sync));
  render(<ListScreen api={{ ...fake, searchReviews, searchGithubQuery, activateReviews }} boot={boot} onBoot={() => {}} />);
  fireEvent.click(await screen.findByRole("button", { name: /To review/ }));
  await waitFor(() => expect(activateReviews).toHaveBeenCalled());
  const input = await screen.findByRole("textbox", { name: "Search" });
  fireEvent.change(input, { target: { value: "passkeys" } });
  await waitFor(() => expect(searchReviews).toHaveBeenCalledWith("passkeys"));
  expect(searchGithubQuery).not.toHaveBeenCalled();
});

test("a child view publishes the parent rule and its own rule as the sync hint", async () => {
  const setSyncHint = vi.fn<(hint: SyncHint) => Promise<void>>(() => Promise.resolve());
  const fake = api([]);
  fake.listSidebarViews = () =>
    Promise.resolve([
      { key: "mine", name: "My PRs", query: "is:open author:@me", builtin: true, sort_order: 0 },
      { key: "to_review", name: "To review", query: "is:open review-requested:@me", builtin: true, sort_order: 1 },
      { key: "bumps_due", name: "Bumps due", query: "is:open author:@me bump:due", builtin: true, sort_order: 2 },
      { key: "custom:1", name: "Drafts", query: "is:draft", builtin: false, sort_order: 3, parent: "to_review" },
    ]);
  render(<ListScreen api={{ ...fake, setSyncHint }} boot={boot} onBoot={() => undefined} />);
  fireEvent.click(await screen.findByRole("button", { name: "Drafts" }));
  await waitFor(() => {
    const hints = setSyncHint.mock.calls.map((call) => call[0]);
    expect(hints).toContainEqual({ view_key: "custom:1", query: "is:open review-requested:@me is:draft", pr_ids: [] });
  });
});

test("deleting the open view returns to its parent instead of an empty rule", async () => {
  const fake = api([]);
  fake.listSidebarViews = () =>
    Promise.resolve([
      { key: "mine", name: "My PRs", query: "is:open author:@me", builtin: true, sort_order: 0 },
      { key: "to_review", name: "To review", query: "is:open review-requested:@me", builtin: true, sort_order: 1 },
      { key: "bumps_due", name: "Bumps due", query: "is:open author:@me bump:due", builtin: true, sort_order: 2 },
      { key: "custom:1", name: "Drafts", query: "is:draft", builtin: false, sort_order: 3, parent: "to_review" },
    ]);
  render(<ListScreen api={fake} boot={boot} onBoot={() => undefined} />);
  fireEvent.click(await screen.findByRole("button", { name: "Drafts" }));
  await waitFor(() => expect(screen.getByRole("button", { name: "Drafts" })).toHaveAttribute("aria-current", "page"));
  fireEvent.contextMenu(screen.getByRole("button", { name: "Drafts" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "Delete" }));
  fireEvent.click(within(screen.getByRole("dialog", { name: "Delete view" })).getByRole("button", { name: "Delete" }));
  await waitFor(() => expect(screen.getByRole("button", { name: "To review" })).toHaveAttribute("aria-current", "page"));
});

test("a pull request URL opens a pull request from another view", async () => {
  const authored = pr(7, "Add passkeys");
  const review = pr(124, "Review the latch");
  review.involvement = 2;
  let lookups = 0;
  const fake = api([], [authored, review]);
  fake.lookupPullRequest = () => {
    lookups += 1;
    return Promise.resolve({ status: "missing", message: "No pull request acme/widgets#124, or no access." });
  };
  render(<ListScreen api={fake} boot={boot} onBoot={() => undefined} />);
  expect(await screen.findByText("Add passkeys")).toBeInTheDocument();
  expect(screen.queryByText("Review the latch")).not.toBeInTheDocument();
  fireEvent.change(screen.getByRole("textbox", { name: "Search" }), {
    target: { value: "https://github.com/ACME/Widgets/pull/124/files?w=1#diff" },
  });
  expect(await screen.findByRole("heading", { name: /Review the latch/ })).toBeInTheDocument();
  expect(lookups).toBe(0);
  fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
  await waitFor(() => expect(screen.getByText("Add passkeys")).toBeInTheDocument());
  expect(screen.queryByRole("heading", { name: /Review the latch/ })).not.toBeInTheDocument();
  expect(screen.queryByText("Review the latch")).not.toBeInTheDocument();
  expect(lookups).toBe(0);
});

test("a pull request URL fetches a pull request that is not stored", async () => {
  const authored = pr(7, "Add passkeys");
  let lookups = 0;
  const fake = api([], [authored]);
  const opened = pr(332, "Add a retry budget");
  opened.id = 0;
  fake.lookupPullRequest = () => {
    lookups += 1;
    return Promise.resolve({ status: "opened", row: opened, overview: mockOverview({ head_ref: "feature/retry" }) });
  };
  render(<ListScreen api={fake} boot={boot} onBoot={() => undefined} />);
  expect(await screen.findByText("Add passkeys")).toBeInTheDocument();
  fireEvent.change(screen.getByRole("textbox", { name: "Search" }), {
    target: { value: "https://github.com/acme/widgets/pull/332" },
  });
  expect(await screen.findByRole("heading", { name: /Add a retry budget/ })).toBeInTheDocument();
  expect(screen.getAllByText("Opened from GitHub. Not in your lists.").length).toBeGreaterThan(0);
  expect(lookups).toBe(1);
  fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
  await waitFor(() => expect(screen.getByText("Add passkeys")).toBeInTheDocument());
  expect(screen.queryByRole("heading", { name: /Add a retry budget/ })).not.toBeInTheDocument();
  expect(lookups).toBe(1);
});

test("a pull request URL says when GitHub has no such pull request", async () => {
  const fake = api([], [pr(7, "Add passkeys")]);
  fake.lookupPullRequest = () => Promise.resolve({ status: "missing", message: "No pull request acme/widgets#332, or no access." });
  render(<ListScreen api={fake} boot={boot} onBoot={() => undefined} />);
  fireEvent.change(await screen.findByRole("textbox", { name: "Search" }), {
    target: { value: "acme/widgets#332" },
  });
  expect(await screen.findByText("No pull request acme/widgets#332, or no access.")).toBeInTheDocument();
  expect(screen.queryByRole("heading", { name: /332/ })).not.toBeInTheDocument();
});

test("My PRs never searches GitHub with its filters", async () => {
  const fake = api([]);
  const saved = JSON.stringify({ filters: { ci: ["failing"] } });
  const filterReviews = vi.fn(() => Promise.resolve(boot.sync));
  render(<ListScreen api={{ ...fake, loadViewState: () => Promise.resolve(saved), filterReviews }} boot={boot} onBoot={() => {}} />);
  await screen.findByRole("button", { name: /To review/ });
  await new Promise((resolve) => setTimeout(resolve, 600));
  expect(filterReviews).not.toHaveBeenCalled();
});

test("project view header archives and unarchives a project and shows Archived toggle in sidebar", async () => {
  const list = [
    { id: 1, name: "Checkout", color: "#7c5cbf", archived: false, description: "", sort_order: 0, jira_links: [] },
    { id: 2, name: "Legacy API", color: "#3f6f8f", archived: false, description: "", sort_order: 1, jira_links: [] },
  ];
  const fake = api(list);
  fake.listProjects = () => Promise.resolve(list.map((item) => ({ ...item })));
  fake.archiveProject = vi.fn((id: number, archived: boolean) => {
    const found = list.find((item) => item.id === id);
    if (found) {
      found.archived = archived;
    }
    return Promise.resolve();
  });

  render(<ListScreen api={fake} boot={boot} onBoot={() => undefined} />);
  const region = screen.getByRole("region", { name: "Projects" });
  fireEvent.click(await within(region).findByRole("button", { name: "Legacy API" }));

  expect(await screen.findByRole("button", { name: "Add PR" })).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Archive project" }));

  await waitFor(() => expect(fake.archiveProject).toHaveBeenCalledWith(2, true));
  expect(await screen.findByRole("status")).toHaveTextContent("Archived Legacy API");

  const archivedToggle = await within(region).findByRole("button", { name: /Archived \(1\)/ });
  fireEvent.click(archivedToggle);
  fireEvent.click(await within(region).findByRole("button", { name: "Legacy API" }));

  const unarchiveBtn = await screen.findByRole("button", { name: "Unarchive project" });
  fireEvent.click(unarchiveBtn);
  await waitFor(() => expect(fake.archiveProject).toHaveBeenCalledWith(2, false));
  expect(await screen.findByRole("status")).toHaveTextContent("Unarchived Legacy API");
});
