import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import type { Api, Bootstrap, ProjectDto, ReviewTarget } from "../api";
import { memoryProjectApi } from "../memoryProjects";
import { fakeSettingsApi } from "../settings/fakes";
import { ListScreen } from "./ListScreen";

const boot = {
  onboarding: { step: "done", completed: [], mapping_skipped: true, slack_skipped: true, finished_at: "2026-10-26T00:00:00Z" },
  resume_step: "done",
  steps: ["done"],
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
} as unknown as Bootstrap;

const projects: ProjectDto[] = [
  { id: 1, name: "Checkout redesign", color: "#7c5cbf", archived: false, description: "", sort_order: 0, jira_links: [] },
  { id: 2, name: "Passkeys", color: "#3f6f8f", archived: false, description: "", sort_order: 1, jira_links: [] },
  { id: 3, name: "Mobile release 4.2", color: "#b0743c", archived: false, description: "", sort_order: 2, jira_links: [] },
];

function api(): Api {
  const list = projects.map((project) => ({ ...project }));
  return {
    bootstrap: () => Promise.resolve(boot),
    keyringStatus: () => Promise.resolve({ state: "ready", message: null, can_retry: false, unsaved: false }),
    listProjects: () => Promise.resolve([...list]),
    listSidebarViews: () =>
      Promise.resolve([
        { key: "mine", name: "My PRs", query: "is:open author:@me", builtin: true, sort_order: 0 },
        { key: "custom:1", name: "Drafts", query: "is:draft", builtin: false, sort_order: 3, parent: "mine" },
        { key: "to_review", name: "To review", query: "is:open review-requested:@me", builtin: true, sort_order: 1 },
        { key: "custom:2", name: "Web platform", query: "team-review-requested:acme/web-platform", builtin: false, sort_order: 4, parent: "to_review" },
        { key: "bumps_due", name: "Bumps due", query: "is:open author:@me bump:due", builtin: true, sort_order: 2 },
      ]),
    saveSidebarViews: () => Promise.resolve(),
    reviewTargets: () => Promise.resolve([]),
    searchSlackTargets: () => Promise.resolve([]),
    reviewPreview: (_prId: number, target: ReviewTarget) => Promise.reject(new Error(`unused ${target.channel_id}`)),
    finish: () => Promise.resolve(boot.sync),
    syncNow: () => Promise.resolve(boot.sync),
    syncStatus: () => Promise.resolve(boot.sync),
    fullResync: () => Promise.resolve(boot.sync),
    probeGh: () => Promise.resolve({ gh_ready: false, gh_detail: "" }),
    loadViewState: () => Promise.resolve(null),
    saveViewState: () => Promise.resolve(),
    openExternal: () => Promise.resolve(),
    prDetail: () => Promise.reject(new Error("unused")),
    prOverview: () => Promise.resolve(null),
    prNote: (prId: number) => Promise.resolve({ pr_id: prId, note: "", updated_at: null }),
    ...memoryProjectApi([], list),
    ...fakeSettingsApi(),
  } as unknown as Api;
}

async function openSearch() {
  render(<ListScreen api={api()} boot={boot} onBoot={() => undefined} />);
  await screen.findByRole("button", { name: "Drafts" });
  await screen.findByRole("button", { name: "Passkeys" });
  fireEvent.click(screen.getByRole("button", { name: "Search views and projects" }));
  const input = await screen.findByRole("textbox", { name: "Search views and projects" });
  await waitFor(() => expect(input).toHaveFocus());
  return input;
}

const views = () => within(screen.getByRole("navigation", { name: "Views" }));

test("the search icon opens a focused input that filters views and projects by name", async () => {
  const input = await openSearch();
  expect(screen.queryByText("PR Nexus")).not.toBeInTheDocument();
  fireEvent.change(input, { target: { value: "RE" } });
  expect(views().getByRole("button", { name: "To review" })).toBeInTheDocument();
  // A matching parent keeps its children.
  expect(views().getByRole("button", { name: "Web platform" })).toBeInTheDocument();
  expect(views().queryByRole("button", { name: "My PRs" })).not.toBeInTheDocument();
  expect(views().queryByRole("button", { name: "Drafts" })).not.toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Checkout redesign" })).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Mobile release 4.2" })).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Passkeys" })).not.toBeInTheDocument();
  expect(screen.getAllByText("re", { selector: "mark" }).length).toBeGreaterThan(0);

  fireEvent.change(input, { target: { value: "passkeys" } });
  expect(screen.queryByRole("heading", { name: "Views" })).not.toBeInTheDocument();
  expect(screen.getByRole("heading", { name: "Projects" })).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Passkeys" })).toBeInTheDocument();
});

test("no match shows No matches, and Esc or the clear button collapses back to the icon", async () => {
  const input = await openSearch();
  fireEvent.change(input, { target: { value: "zzz" } });
  expect(screen.getByTestId("sidebar-no-matches")).toHaveTextContent("No matches");
  expect(screen.queryByRole("heading", { name: "Views" })).not.toBeInTheDocument();
  expect(screen.queryByRole("heading", { name: "Projects" })).not.toBeInTheDocument();
  fireEvent.keyDown(input, { key: "Escape" });
  const icon = await screen.findByRole("button", { name: "Search views and projects" });
  expect(screen.queryByRole("textbox", { name: "Search views and projects" })).not.toBeInTheDocument();
  await waitFor(() => expect(icon).toHaveFocus());
  expect(views().getByRole("button", { name: "My PRs" })).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Passkeys" })).toBeInTheDocument();

  fireEvent.click(icon);
  const again = await screen.findByRole("textbox", { name: "Search views and projects" });
  expect(again).toHaveValue("");
  fireEvent.change(again, { target: { value: "pass" } });
  fireEvent.click(screen.getByRole("button", { name: "Clear sidebar search" }));
  expect(await screen.findByRole("button", { name: "Search views and projects" })).toBeInTheDocument();
  expect(views().getByRole("button", { name: "My PRs" })).toBeInTheDocument();
});

test("Enter opens the first match and closes the search", async () => {
  const input = await openSearch();
  fireEvent.change(input, { target: { value: "passkeys" } });
  fireEvent.keyDown(input, { key: "Enter" });
  await waitFor(() => expect(screen.getByRole("button", { name: "Passkeys" })).toHaveAttribute("aria-current", "page"));
  expect(await screen.findByRole("button", { name: "Search views and projects" })).toBeInTheDocument();
  expect(views().getByRole("button", { name: "My PRs" })).toBeInTheDocument();
});

test("searching shows views in a folded Views section without changing the saved fold", async () => {
  render(<ListScreen api={api()} boot={boot} onBoot={() => undefined} />);
  await screen.findByRole("button", { name: "Drafts" });
  fireEvent.click(within(screen.getByRole("heading", { name: "Views" })).getByRole("button"));
  expect(screen.queryByRole("navigation", { name: "Views" })).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Search views and projects" }));
  const input = await screen.findByRole("textbox", { name: "Search views and projects" });
  fireEvent.change(input, { target: { value: "drafts" } });
  expect(views().getByRole("button", { name: "Drafts" })).toBeInTheDocument();
  expect(views().getByRole("button", { name: "My PRs" })).toBeInTheDocument();
  fireEvent.keyDown(input, { key: "Escape" });
  await screen.findByRole("button", { name: "Search views and projects" });
  expect(screen.queryByRole("navigation", { name: "Views" })).not.toBeInTheDocument();
});

