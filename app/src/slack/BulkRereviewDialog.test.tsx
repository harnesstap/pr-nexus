import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import type { Api, DismissedReview, ListRow, ReviewTarget, SlackPerson, SlackWorkspace, TargetMatch } from "../api";
import { BulkRereviewDialog } from "./BulkRereviewDialog";
import { DismissedReviewsGroupChip } from "./DismissedReviewsGroup";
import { RereviewGroupContext } from "./rereview";
import { defaultBulkRereviewText, groupAskLabel, groupDismissedLabel } from "./rereview";

const row = { id: 7, number: 42, title: "Add passkeys", url: "https://github.com/acme/widgets/pull/42", repo: "acme/widgets", slack: null, is_draft: false } as ListRow;
const acme = { id: 1, team_name: "Acme", domain: "acme", user_name: "ada", signed_in: true, needs_sign_in: false, team_id: "T0ACME0001", enabled: true, priority: 0 } as SlackWorkspace;
const web: ReviewTarget = { workspace: "acme", team_id: "T0ACME0001", workspace_name: "Acme", channel_id: "C0ACME0001", channel_name: "web-reviews" };

function review(login: string, name: string, asked: string | null = null, previous = "approved"): DismissedReview {
  return { login, name, avatar_url: null, dismissed_at: "2026-12-01T10:00:00Z", previous_state: previous, asked_at: asked };
}
const four = [review("kim", "Kim Lee"), review("alex", "Alex Chen"), review("sam", "Sam Rivera"), review("pat", "Pat Novak")];

function person(login: string, member: string, name: string): SlackPerson {
  return { github_login: login, team_id: "T0ACME0001", member_id: member, display_name: name, workspace: "acme" };
}

interface Options {
  saved?: Record<string, SlackPerson[]>;
  hits?: Record<string, TargetMatch[]>;
  fail?: string[];
  choices?: { target: ReviewTarget; teams: string[]; source: string }[];
}

function fake(options: Options = {}) {
  const sent: [string, string, string][] = [];
  const teamSends: unknown[][] = [];
  const api = {
    slackPeople: (login: string) => Promise.resolve(options.saved?.[login] ?? []),
    searchSlackTargets: (query: string) => Promise.resolve(options.hits?.[query.replace(/^@/, "")] ?? []),
    sendRereviewDm: (_prId: number, login: string, target: ReviewTarget, text: string) => {
      if (options.fail?.includes(login)) {
        return Promise.reject({ kind: "slack", message: "Slack refused the message." });
      }
      sent.push([login, target.channel_id, text]);
      return Promise.resolve({ slack: {}, person: person(login, target.channel_id, target.channel_name) });
    },
    forgetSlackPerson: vi.fn(() => Promise.resolve()),
    reviewTeams: () => Promise.resolve({ teams: ["@acme/web"], owner_groups: [], source: "cache" }),
    reviewTargets: () => Promise.resolve(options.choices ?? [{ target: web, teams: ["@acme/web"], source: "mapping" }]),
    reviewPreview: (_id: number, target: ReviewTarget) =>
      Promise.resolve({ target, action: "request", text: "Hello team", warnings: [], pr_warnings: [], signed_in: true, bump_count: 0, permalink: null, broadcast: true }),
    bulkPreview: () => Promise.resolve({ cards: [], skipped: [], pr_warnings: [] }),
    sendReview: (...args: unknown[]) => {
      teamSends.push(args);
      return Promise.resolve({ channel_id: web.channel_id, channel_name: web.channel_name, bump_count: 0, permalink: null });
    },
  } as unknown as Api;
  return { api, sent, teamSends };
}

const allSaved = {
  kim: [person("kim", "U0ACME0008", "Kim Lee")],
  alex: [person("alex", "U0ACME0009", "Alex Chen")],
  sam: [person("sam", "U0ACME0011", "Sam Rivera")],
  pat: [person("pat", "U0ACME0010", "Pat Novak")],
};

function open(api: Api, reviews = four) {
  const onSent = vi.fn();
  const onChanged = vi.fn();
  const onTeamSent = vi.fn();
  render(<BulkRereviewDialog api={api} row={row} reviews={reviews} workspaces={[acme]} onClose={() => {}} onChanged={onChanged} onSent={onSent} onTeamSent={onTeamSent} onOpen={() => {}} />);
  return { onSent, onChanged, onTeamSent };
}

test("all reviewers are checked and matched, and one DM goes to each with the shared message", async () => {
  const { api, sent } = fake({ saved: allSaved });
  const { onSent } = open(api);
  expect(await screen.findByRole("radio", { name: "Ask 4 reviewers (DM)" })).toBeChecked();
  await screen.findByText("Pat Novak", { selector: "span.text-slate-200" });
  for (const name of ["Kim Lee", "Alex Chen", "Sam Rivera", "Pat Novak"]) {
    expect(screen.getByRole("checkbox", { name: `Ask ${name}` })).toBeChecked();
  }
  const message = screen.getByLabelText("Message") as HTMLTextAreaElement;
  expect(message.value).toBe("Hi, your approval on [widgets#42 Add passkeys](https://github.com/acme/widgets/pull/42) was dismissed after a new push. Could you take another look?");
  fireEvent.click(screen.getByRole("button", { name: "Send 4 DMs" }));
  await waitFor(() => expect(onSent).toHaveBeenCalled());
  expect(sent.map(([login, member]) => [login, member])).toEqual([
    ["kim", "U0ACME0008"],
    ["alex", "U0ACME0009"],
    ["sam", "U0ACME0011"],
    ["pat", "U0ACME0010"],
  ]);
  expect(new Set(sent.map((call) => call[2]))).toEqual(new Set([message.value]));
});

test("unchecking a reviewer leaves them out, and one checked reviewer sends one named DM", async () => {
  const { api, sent } = fake({ saved: allSaved });
  const { onSent } = open(api);
  await screen.findByText("Pat Novak", { selector: "span.text-slate-200" });
  for (const name of ["Alex Chen", "Sam Rivera", "Pat Novak"]) {
    fireEvent.click(screen.getByRole("checkbox", { name: `Ask ${name}` }));
  }
  fireEvent.click(screen.getByRole("button", { name: "Send DM to Kim Lee" }));
  await waitFor(() => expect(onSent).toHaveBeenCalled());
  expect(sent.map(([login]) => login)).toEqual(["kim"]);
});

test("an unmatched reviewer gets inline Slack matches, and sending waits until it is matched or unchecked", async () => {
  const { pat: _pat, ...threeSaved } = allSaved;
  void _pat;
  const { api, sent } = fake({
    saved: threeSaved,
    hits: { "Pat Novak": [{ kind: "member", target: { workspace: "acme", channel_id: "U0ACME0010", channel_name: "Pat Novak" } }] },
  });
  const { onSent } = open(api);
  const pat = await screen.findByTestId("bulk-rereview-pat");
  const pick = await within(pat).findByRole("button", { name: /^Pat Novak · / });
  expect(within(pat).getByText("No Slack match yet")).toBeInTheDocument();
  expect(screen.getByText("Pick a Slack match for Pat Novak, or uncheck them.")).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Send 3 DMs" })).toBeDisabled();
  fireEvent.click(pick);
  await waitFor(() => expect(screen.getByRole("button", { name: "Send 4 DMs" })).toBeEnabled());
  fireEvent.click(screen.getByRole("button", { name: "Send 4 DMs" }));
  await waitFor(() => expect(onSent).toHaveBeenCalled());
  expect(sent.find(([login]) => login === "pat")?.[1]).toBe("U0ACME0010");
});

test("a partial failure keeps the dialog open, marks what was sent, and retries only the failed DM", async () => {
  const fail = ["sam"];
  const { api, sent } = fake({ saved: allSaved, fail });
  const { onSent, onChanged } = open(api);
  await screen.findByText("Pat Novak", { selector: "span.text-slate-200" });
  fireEvent.click(screen.getByRole("button", { name: "Send 4 DMs" }));
  const summary = await screen.findByTestId("bulk-rereview-summary");
  expect(summary).toHaveTextContent("Sent 3 of 4 DMs: Kim Lee, Alex Chen, Pat Novak asked. Failed: Sam Rivera.");
  expect(onChanged).toHaveBeenCalled();
  expect(onSent).not.toHaveBeenCalled();
  expect(within(screen.getByTestId("bulk-rereview-sam")).getByText("Not sent: Slack refused the message.")).toBeInTheDocument();
  expect(within(screen.getByTestId("bulk-rereview-kim")).getByText("Sent ✓")).toBeInTheDocument();
  fail.length = 0;
  fireEvent.click(screen.getByRole("button", { name: "Send DM to Sam Rivera" }));
  await waitFor(() => expect(onSent).toHaveBeenCalled());
  expect(sent.map(([login]) => login)).toEqual(["kim", "alex", "pat", "sam"]);
});

test("reviewers already asked start unchecked, and the review team pill sends through the team path", async () => {
  const reviews = [review("kim", "Kim Lee", "2026-12-02T10:00:00Z"), review("alex", "Alex Chen"), review("sam", "Sam Rivera")];
  const { api, sent, teamSends } = fake({ saved: allSaved });
  const { onTeamSent } = open(api, reviews);
  await screen.findByText("Sam Rivera", { selector: "span.text-slate-200" });
  expect(screen.getByRole("checkbox", { name: "Ask Kim Lee" })).not.toBeChecked();
  expect(screen.getByText("Already asked")).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Send 2 DMs" })).toBeEnabled();
  await waitFor(() => expect(screen.getByRole("radio", { name: "Ask the review team" })).toBeEnabled());
  fireEvent.click(screen.getByRole("radio", { name: "Ask the review team" }));
  expect(await screen.findByTestId("rereview-team-target")).toHaveTextContent("New message in #web-reviews · Acme.");
  fireEvent.click(screen.getByRole("button", { name: "Send request" }));
  await waitFor(() => expect(onTeamSent).toHaveBeenCalled());
  expect(teamSends[0][1]).toEqual(web);
  expect(sent).toEqual([]);
});

test("the grouped chip shows overlapping avatars and one label, and opens the grouped dialog", () => {
  const ask = vi.fn();
  render(
    <RereviewGroupContext.Provider value={ask}>
      <DismissedReviewsGroupChip row={row} reviews={four} />
    </RereviewGroupContext.Provider>,
  );
  fireEvent.click(screen.getByRole("button", { name: "4 approvals dismissed: Ask 4 reviewers to re-review" }));
  expect(ask).toHaveBeenCalledWith(row, four);
  expect(groupDismissedLabel([review("a", "A"), review("b", "B", null, "changes_requested")])).toBe("2 reviews dismissed");
  const asked = [review("a", "A", "2026-12-02T10:00:00Z"), review("b", "B"), review("c", "C", "2026-12-02T10:00:00Z")];
  expect(groupDismissedLabel(asked)).toBe("3 approvals dismissed");
  expect(groupAskLabel(asked)).toBe("Ask 1 reviewer to re-review");
  expect(groupDismissedLabel(asked.map((item) => ({ ...item, asked_at: "2026-12-02T10:00:00Z" })))).toBe("Re-review requested");
  expect(defaultBulkRereviewText([review("a", "A", null, "commented")], row)).toMatch(/^Hi, your review on /);
});
