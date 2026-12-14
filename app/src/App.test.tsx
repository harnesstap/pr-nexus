import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, test } from "vitest";
import App from "./App";
import type { Api, Bootstrap, ReviewTarget } from "./api";
import { memoryProjectApi } from "./memoryProjects";
import { fakeSettingsApi } from "./settings/fakes";
import { draftRecord, offerOverview, takeGeneration } from "./detail/draftRecord";
import { mockOverview } from "./detail/mock";
import { peekReviewPrefetch, rememberReviewSeed } from "./slack/reviewPrefetch";

const boot: Bootstrap = {
  onboarding: {
    step: "choose_vcs",
    completed: [],
    mapping_skipped: false,
    slack_skipped: false,
    finished_at: null,
  },
  resume_step: "choose_vcs",
  steps: [
    "choose_vcs",
    "choose_chat",
    "connect_vcs",
    "choose_vcs_scope",
    "connect_chat",
    "chat_mapping",
    "done",
  ],
  keyring: { state: "ready", message: null, can_retry: false, unsaved: false },
  github_login: null,
  github_connected: false,
  tracked_orgs: [],
  include_personal: false,
  org_choices: [],
  orgs_needing_sso: [],
  slack_client_id: "",
  slack_redirect_uri: "http://127.0.0.1:47821/mcp/oauth/callback",
  slack_secret_saved: false,
  slack_workspaces: [],
  slack_mentions: "off",
  bump_broadcast: true,
  mapping_count: 0,
  sync: { phase: "idle", message: "Not synced yet", synced_at: null, paused: false, revision: 0 },
  env_token: false,
  oauth_client_configured: false,
  gh_ready: false,
  gh_detail: "gh is not available",
  gh_probed: true,
};

function api(): Api {
  return {
    bootstrap: () => Promise.resolve(boot),
    keyringStatus: () => Promise.resolve({ state: "ready", message: null, can_retry: false, unsaved: false }),
    keyringRetry: () => Promise.resolve({ state: "ready", message: null, can_retry: false, unsaved: false }),
    saveProviders: () => Promise.resolve(),
    saveOnboarding: () => Promise.resolve(),
    connectGithub: () => Promise.resolve({ login: "ada", organizations: ["acme"], organizations_needing_sso: [] }),
    disconnectGithub: () => Promise.resolve(),
    startDevice: () => Promise.reject(new Error("unused")),
    pollDevice: () => Promise.reject(new Error("unused")),
    saveOrgs: () => Promise.resolve(),
    saveSlack: () => Promise.resolve(),
    slackManifestUrl: () => Promise.resolve("https://api.slack.com/apps?new_app=1"),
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
    listProjects: () => Promise.resolve([]),
    createProject: (name) => Promise.resolve({ id: 99, name, color: "#7c5cbf", archived: false, description: "", sort_order: 99 , jira_links: [] }),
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
    ...memoryProjectApi([], []),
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
    previewApprovals: () => Promise.reject(new Error("unused")),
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

test("first launch opens the setup wizard on one step", async () => {
  render(<App api={api()} />);
  expect(await screen.findByRole("heading", { name: /Step 1 of 5 · / })).toBeInTheDocument();
  expect(screen.queryByRole("heading", { name: /provider/ })).not.toBeInTheDocument();
});

test("Settings → Setup → Re-run setup opens the wizard at step 1 and Back returns to the list", async () => {
  const finished = { ...boot, onboarding: { ...boot.onboarding, step: "done" as const, finished_at: "2026-10-26T00:00:00Z" }, resume_step: "done" as const, tracked_orgs: ["acme"], github_connected: true, github_login: "ada" };
  const saved: (string | null)[] = [];
  const fake: Api = {
    ...api(),
    bootstrap: () => Promise.resolve(finished),
    saveOnboarding: (patch) => {
      saved.push(patch.finished_at);
      return Promise.resolve();
    },
  };
  render(<App api={fake} />);
  fireEvent.click(await screen.findByRole("button", { name: /account menu/ }));
  fireEvent.click(screen.getByRole("menuitem", { name: "Settings" }));
  fireEvent.click(await screen.findByRole("tab", { name: "About" }));
  fireEvent.click(await screen.findByRole("button", { name: "Re-run setup" }));
  expect(await screen.findByRole("heading", { name: /Step 1 of 5/ })).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Next" }));
  await waitFor(() => expect(saved.length).toBeGreaterThan(0));
  expect(saved.every((value) => value === "2026-10-26T00:00:00Z")).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "Back to PR Nexus" }));
  expect(await screen.findByRole("button", { name: "My PRs" })).toBeInTheDocument();
  expect(screen.queryByRole("heading", { name: /Step 1 of 5/ })).not.toBeInTheDocument();
});

test("switching profiles reloads the list for the new profile and adding one starts from the reuse step", async () => {
  const done = { ...boot.onboarding, step: "done" as const, finished_at: "2026-10-26T00:00:00Z" };
  const work = { id: "default", name: "Work", active: true, githubLogin: null, isDefault: true };
  const side = { id: "side", name: "Side projects", active: false, githubLogin: null, isDefault: false };
  let active = "default";
  const switched: string[] = [];
  const profiles = () => [work, side].map((profile) => ({ ...profile, active: profile.id === active }));
  const fake: Api = {
    ...api(),
    bootstrap: () => Promise.resolve({ ...boot, onboarding: done, resume_step: "done" as const, tracked_orgs: ["acme"], github_connected: true, profiles: profiles() }),
    switchProfile: (id) => {
      switched.push(id);
      active = id;
      return Promise.resolve(profiles());
    },
    profileReuseOptions: (id) => Promise.resolve({ profile: id, githubLogin: null, slackTeams: [], templates: 0, projects: 2, sendPolicy: false }),
  };
  render(<App api={fake} />);
  fireEvent.click(await screen.findByRole("button", { name: "Profile Work, account menu" }));
  fireEvent.click(screen.getByRole("menuitemradio", { name: /Side projects/ }));
  expect(await screen.findByRole("button", { name: "Profile Side projects, account menu" })).toBeInTheDocument();
  expect(switched).toEqual(["side"]);

  fireEvent.click(screen.getByRole("button", { name: "Profile Side projects, account menu" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "Add a profile" }));
  expect(await screen.findByRole("heading", { name: "Start from what you already have" })).toBeInTheDocument();
  expect(await screen.findAllByRole("group", { name: /Copy from/ })).toHaveLength(2);
  fireEvent.click(screen.getByRole("button", { name: "Back to PR Nexus" }));
  await waitFor(() => expect(screen.getByRole("button", { name: "Profile Side projects, account menu" })).toBeInTheDocument());
});

test("switching profiles forgets the old profile's draft facts and review prefetch, whose PR ids can collide", async () => {
  const done = { ...boot.onboarding, step: "done" as const, finished_at: "2026-10-26T00:00:00Z" };
  const work = { id: "default", name: "Work", active: true, githubLogin: null, isDefault: true };
  const side = { id: "side", name: "Side projects", active: false, githubLogin: null, isDefault: false };
  let active = "default";
  const profiles = () => [work, side].map((profile) => ({ ...profile, active: profile.id === active }));
  const fake: Api = {
    ...api(),
    bootstrap: () => Promise.resolve({ ...boot, onboarding: done, resume_step: "done" as const, tracked_orgs: ["acme"], github_connected: true, profiles: profiles() }),
    switchProfile: (id) => {
      active = id;
      return Promise.resolve(profiles());
    },
  };
  render(<App api={fake} />);
  fireEvent.click(await screen.findByRole("button", { name: "Profile Work, account menu" }));
  // Profile Work opened its PR id 7.
  offerOverview(7, mockOverview({ fetched_at: "2026-11-20T10:00:00Z" }), takeGeneration());
  rememberReviewSeed({ prId: 7, teams: [], choices: [], choice: null, target: null, preview: null, generation: 1 });
  fireEvent.click(screen.getByRole("menuitemradio", { name: /Side projects/ }));
  expect(await screen.findByRole("button", { name: "Profile Side projects, account menu" })).toBeInTheDocument();
  expect(draftRecord(7)).toBeNull();
  expect(peekReviewPrefetch(7)).toBeNull();
});
