import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import type { Api, BulkPreview, DismissedReview, ListRow, OwnerGroup, ReviewPreview, ReviewTarget, SlackPerson, SlackWorkspace, TargetChoice } from "../api";
import { RereviewDialog } from "./RereviewDialog";
import { teamChoice } from "./teamRereview";

const row = { id: 7, number: 42, title: "Add passkeys", url: "https://github.com/acme/widgets/pull/42", repo: "acme/widgets", slack: null, is_draft: false } as ListRow;
const review: DismissedReview = { login: "grace-dev", name: "Grace Example", avatar_url: null, dismissed_at: "2026-12-01T10:00:00Z", previous_state: "approved", asked_at: null };
const acme = { id: 1, team_name: "Acme", domain: "acme", user_name: "ada", signed_in: true, needs_sign_in: false, team_id: "T0ACME0001", enabled: true, priority: 0 } as SlackWorkspace;
const saved: SlackPerson = { github_login: "grace-dev", team_id: "T0ACME0001", member_id: "U0GRACE001", display_name: "Grace Example", workspace: "acme" };
const web: ReviewTarget = { workspace: "acme", team_id: "T0ACME0001", workspace_name: "Acme", channel_id: "C0ACME0001", channel_name: "web-reviews" };
const apiTeam: ReviewTarget = { workspace: "acme", team_id: "T0ACME0001", workspace_name: "Acme", channel_id: "C0ACME0002", channel_name: "api-reviews" };

interface Options {
  teams?: string[];
  groups?: OwnerGroup[];
  choices?: TargetChoice[];
  action?: "request" | "bump";
  bulk?: BulkPreview;
}

function fake(options: Options = {}) {
  const teamSends: unknown[][] = [];
  const dmSends: unknown[][] = [];
  const preview = (target: ReviewTarget): ReviewPreview => ({
    target,
    action: options.action ?? "request",
    text: options.action === "bump" ? "Friendly bump: could someone review #42?" : "Hello team, could someone review #42?",
    warnings: [],
    pr_warnings: [],
    signed_in: true,
    bump_count: options.action === "bump" ? 1 : 0,
    permalink: null,
    broadcast: true,
  });
  const api = {
    slackPeople: () => Promise.resolve([saved]),
    searchSlackTargets: () => Promise.resolve([]),
    sendRereviewDm: (...args: unknown[]) => {
      dmSends.push(args);
      return Promise.resolve({ slack: {}, person: saved });
    },
    forgetSlackPerson: () => Promise.resolve(),
    reviewTeams: () => Promise.resolve({ teams: options.teams ?? ["@acme/web"], owner_groups: options.groups ?? [], source: "cache" }),
    reviewTargets: () => Promise.resolve(options.choices ?? [{ target: web, teams: ["@acme/web"], source: "mapping" }]),
    reviewPreview: (_id: number, target: ReviewTarget) => Promise.resolve(preview(target)),
    bulkPreview: () => Promise.resolve(options.bulk ?? { cards: [], skipped: [], pr_warnings: [] }),
    sendReview: (...args: unknown[]) => {
      teamSends.push(args);
      return Promise.resolve({ channel_id: (args[1] as ReviewTarget).channel_id, channel_name: (args[1] as ReviewTarget).channel_name, bump_count: 0, permalink: null });
    },
  } as unknown as Api;
  return { api, teamSends, dmSends };
}

function open(api: Api) {
  const onSent = vi.fn();
  const onTeamSent = vi.fn();
  render(<RereviewDialog api={api} row={row} review={review} workspaces={[acme]} onClose={() => {}} onSent={onSent} onTeamSent={onTeamSent} onOpen={() => {}} />);
  return { onSent, onTeamSent };
}

test("the reviewer DM is the default; the team option shows the mapped channel and preview and sends a new request there", async () => {
  const { api, teamSends, dmSends } = fake();
  const { onTeamSent } = open(api);
  expect(await screen.findByRole("radio", { name: "Ask Grace (DM)" })).toBeChecked();
  await waitFor(() => expect(screen.getByRole("radio", { name: "Ask the review team" })).toBeEnabled());
  expect(screen.getByRole("button", { name: "Send DM to Grace Example" })).toBeEnabled();
  fireEvent.click(screen.getByRole("radio", { name: "Ask the review team" }));
  expect(await screen.findByTestId("rereview-team-target")).toHaveTextContent("New message in #web-reviews · Acme.");
  expect(screen.getByLabelText("Message preview")).toHaveTextContent("Hello team, could someone review #42?");
  expect(screen.queryByLabelText("Message")).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Send request" }));
  await waitFor(() => expect(onTeamSent).toHaveBeenCalled());
  expect(teamSends).toEqual([[7, web, ["@acme/web"], "", "request", false, false]]);
  expect(dmSends).toEqual([]);
  expect(onTeamSent.mock.calls[0][1].text).toBe("Asked the review team to re-review in #web-reviews · Acme");
});

test("with an open team request, the team option bumps its thread", async () => {
  const { api, teamSends } = fake({ choices: [{ target: web, teams: ["@acme/web"], source: "request" }], action: "bump" });
  const { onTeamSent } = open(api);
  await waitFor(() => expect(screen.getByRole("radio", { name: "Ask the review team" })).toBeEnabled());
  fireEvent.click(screen.getByRole("radio", { name: "Ask the review team" }));
  expect(await screen.findByTestId("rereview-team-target")).toHaveTextContent("Bump in the existing thread in #web-reviews · Acme.");
  fireEvent.click(screen.getByRole("button", { name: "Bump in thread" }));
  await waitFor(() => expect(onTeamSent).toHaveBeenCalled());
  expect(teamSends[0][1]).toEqual(web);
  expect(teamSends[0][4]).toBe("bump");
});

test("without a mapped team channel, the team option is disabled with a hint", async () => {
  const { api } = fake({ choices: [] });
  open(api);
  expect(await screen.findByText("No mapped team channel for this PR. Use Request review to pick a channel.")).toBeInTheDocument();
  expect(screen.getByRole("radio", { name: "Ask the review team" })).toBeDisabled();
  expect(screen.getByRole("radio", { name: "Ask Grace (DM)" })).toBeChecked();
});

test("an earlier re-review DM is not taken for the team channel", async () => {
  const dm: ReviewTarget = { workspace: "acme", team_id: "T0ACME0001", workspace_name: "Acme", channel_id: "U0GRACE001", channel_name: "Grace Example" };
  const { api } = fake({ choices: [{ target: dm, teams: [], source: "request" }] });
  open(api);
  expect(await screen.findByText("No mapped team channel for this PR. Use Request review to pick a channel.")).toBeInTheDocument();
  expect(teamChoice([{ target: dm, teams: [], source: "request" }, { target: web, teams: ["@acme/web"], source: "mapping" }], ["@acme/web"], {})?.target).toEqual(web);
});

test("several CODEOWNERS lines send one message per line, each to the channel shown", async () => {
  const groups: OwnerGroup[] = [
    { id: "g1", pattern: "web/", teams: ["@acme/web"], users: [], satisfied: false },
    { id: "g2", pattern: "api/", teams: ["@acme/api"], users: [], satisfied: false },
  ];
  const bulk: BulkPreview = {
    cards: [
      { target: web, messages: [{ action: "request", prs: [], text: "Web, please review", permalink: null }], warnings: [], signed_in: true, single_top_level: false, can_switch: false, fingerprint: "a" },
      { target: apiTeam, messages: [{ action: "bump", prs: [], text: "API bump", permalink: null }], warnings: [], signed_in: true, single_top_level: false, can_switch: false, fingerprint: "b" },
    ],
    skipped: [],
    pr_warnings: [],
    groups: [
      { pr_id: 7, number: 42, group_id: "g1", pattern: "web/", teams: ["@acme/web"], selected: "@acme/web", hint: null, channel_id: web.channel_id, workspace: "acme" },
      { pr_id: 7, number: 42, group_id: "g2", pattern: "api/", teams: ["@acme/api"], selected: "@acme/api", hint: null, channel_id: apiTeam.channel_id, workspace: "acme" },
    ],
  };
  const { api, teamSends } = fake({ groups, bulk });
  const { onTeamSent } = open(api);
  await waitFor(() => expect(screen.getByRole("radio", { name: "Ask the review team" })).toBeEnabled());
  fireEvent.click(screen.getByRole("radio", { name: "Ask the review team" }));
  const targets = await screen.findAllByTestId("rereview-team-target");
  expect(targets.map((node) => node.textContent)).toEqual(["New message in #web-reviews · Acme.", "Bump in the existing thread in #api-reviews · Acme."]);
  fireEvent.click(screen.getByRole("button", { name: "Send 2 messages" }));
  await waitFor(() => expect(onTeamSent).toHaveBeenCalled());
  expect(teamSends.map((call) => [call[1], call[3], call[4]])).toEqual([
    [web, "", "request"],
    [apiTeam, "", "bump"],
  ]);
});

test("switching back to the DM keeps the DM recipient and label", async () => {
  const { api, dmSends } = fake();
  const { onSent } = open(api);
  await waitFor(() => expect(screen.getByRole("radio", { name: "Ask the review team" })).toBeEnabled());
  fireEvent.click(screen.getByRole("radio", { name: "Ask the review team" }));
  await screen.findByTestId("rereview-team");
  fireEvent.click(screen.getByRole("radio", { name: "Ask Grace (DM)" }));
  fireEvent.click(await screen.findByRole("button", { name: "Send DM to Grace Example" }));
  await waitFor(() => expect(onSent).toHaveBeenCalled());
  expect((dmSends[0][2] as ReviewTarget).channel_id).toBe("U0GRACE001");
});

test("the choice is a pill group: the selected pill is violet, the other neutral", async () => {
  const { api } = fake();
  open(api);
  const group = await screen.findByRole("radiogroup", { name: "Who to ask" });
  const dm = within(group).getByRole("radio", { name: "Ask Grace (DM)" });
  const team = within(group).getByRole("radio", { name: "Ask the review team" });
  await waitFor(() => expect(team).toBeEnabled());
  expect(dm).toHaveAttribute("aria-checked", "true");
  expect(dm.className).toContain("bg-violet-500/25");
  expect(team).toHaveAttribute("aria-checked", "false");
  expect(team.className).not.toContain("bg-violet-500/25");
  expect(document.querySelector('input[type="radio"]')).toBeNull();
  fireEvent.click(team);
  expect(team).toHaveAttribute("aria-checked", "true");
  expect(team.className).toContain("bg-violet-500/25");
  expect(dm.className).not.toContain("bg-violet-500/25");
});
