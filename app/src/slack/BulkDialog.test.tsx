import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import type { Toast } from "../list/model";
import type { Api, BulkCard, BulkPreview, BulkRequest, BulkResult } from "../api";
import { BulkDialog } from "./BulkDialog";

const pr = (pr_id: number, number: number, title: string) => ({ pr_id, number, title, repo: "acme/widgets" });
const platform = { workspace: "acme", channel_id: "C0123456789", channel_name: "platform" };

function card(single: boolean): BulkCard {
  return single
    ? {
        target: platform,
        messages: [{ action: "request", prs: [pr(1, 42, "Add passkeys"), pr(2, 43, "Fix login")], text: "Two PRs please", permalink: null }],
        warnings: [],
        signed_in: true,
        single_top_level: true,
        can_switch: true,
        fingerprint: "fp-single",
      }
    : {
        target: platform,
        messages: [
          { action: "bump", prs: [pr(1, 42, "Add passkeys")], text: "Bump #42", permalink: "https://acme.slack.com/archives/C0123456789/p1" },
          { action: "request", prs: [pr(2, 43, "Fix login")], text: "Please review #43", permalink: null },
        ],
        warnings: ["#42 was bumped 2h ago."],
        signed_in: true,
        single_top_level: false,
        can_switch: true,
        fingerprint: "fp-split",
      };
}

function fake() {
  const calls = { previews: [] as BulkRequest[], sends: [] as [BulkRequest, string[]][] };
  const api = {
    slackWorkspaces: () => Promise.resolve([{ id: 3, team_name: "Acme", domain: "acme", user_name: "ada", signed_in: true, needs_sign_in: false, team_id: "T0ACME0001", enabled: true, priority: 0 }]),
    reviewTargets: () => Promise.resolve([]),
    searchSlackTargets: () => Promise.resolve([]),
    saveMapping: () => Promise.resolve(),
    bulkPreview: (request: BulkRequest): Promise<BulkPreview> => {
      calls.previews.push(request);
      if (request.target) {
        return Promise.resolve({
          cards: [{ ...card(true), target: request.target, fingerprint: "fp-dm", can_switch: false, single_top_level: false }],
          skipped: [],
          pr_warnings: [],
        });
      }
      return Promise.resolve({
        cards: [card(request.single_top_level.length > 0)],
        skipped: request.pr_ids.includes(3) ? [{ pr: pr(3, 44, "Draft work"), detail: "Not open" }] : [],
        pr_warnings: [],
      });
    },
    sendBulk: (request: BulkRequest, fingerprints: string[]): Promise<BulkResult> => {
      calls.sends.push([request, fingerprints]);
      return Promise.resolve({
        batch_id: "bulk-1",
        results: [
          { pr: pr(3, 44, "Draft work"), target: null, outcome: "skipped", detail: "Not open", permalink: null },
          { pr: pr(1, 42, "Add passkeys"), target: platform, outcome: "sent", detail: "Bumped in the thread", permalink: "https://acme.slack.com/archives/C0123456789/p1" },
          { pr: pr(2, 43, "Fix login"), target: platform, outcome: "failed", detail: "Slack is rate limiting this channel", permalink: null },
        ],
        indicators: [{ pr_id: 1, indicator: null }],
        marked_ready: [],
      });
    },
  } as unknown as Api;
  return { api, calls };
}

test("previews every message per channel, switches to one top-level request, and reports per-PR results", async () => {
  const { api, calls } = fake();
  const sent: BulkResult[] = [];
  render(<BulkDialog api={api} prIds={[1, 2, 3]} onClose={() => undefined} onSent={(items) => sent.push(items)} onOpen={() => undefined} />);
  expect(await screen.findByText("Bump #42")).toBeInTheDocument();
  expect(screen.getByText("Please review #43")).toBeInTheDocument();
  expect(screen.getByText("#42 was bumped 2h ago.")).toBeInTheDocument();
  expect(screen.getByText(/Not open/)).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Send 2 messages" })).toBeEnabled();
  // The card names the channel; its raw id is only in the name's tooltip.
  expect(screen.queryByText("C0123456789")).not.toBeInTheDocument();

  fireEvent.click(screen.getByRole("checkbox", { name: "One top-level request for all" }));
  expect(await screen.findByText("Two PRs please")).toBeInTheDocument();
  expect(calls.previews.at(-1)?.single_top_level).toEqual([{ workspace: "acme", channel_id: "C0123456789" }]);

  fireEvent.click(screen.getByRole("button", { name: "Send 1 message" }));
  expect(await screen.findByText("Bumped in the thread")).toBeInTheDocument();
  expect(calls.sends[0]?.[1]).toEqual(["fp-single"]);
  expect(sent).toHaveLength(1);
  expect(screen.getByText("Slack is rate limiting this channel")).toBeInTheDocument();

  fireEvent.click(screen.getByRole("button", { name: "Retry failed" }));
  await waitFor(() => expect(calls.previews.at(-1)?.pr_ids).toEqual([2]));
});

test("all PRs can go to one typed DM channel", async () => {
  const { api, calls } = fake();
  render(<BulkDialog api={api} prIds={[1, 2]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  await screen.findByText("Bump #42");
  fireEvent.click(screen.getByRole("radio", { name: "All to one channel" }));
  fireEvent.click(screen.getByRole("button", { name: "Enter an ID" }));
  fireEvent.change(screen.getByRole("textbox", { name: "Channel, DM or member ID" }), { target: { value: "D0123456789" } });
  fireEvent.change(screen.getByRole("textbox", { name: "Name" }), { target: { value: "me" } });
  fireEvent.click(screen.getByRole("button", { name: "Preview" }));
  expect(await screen.findByRole("region", { name: "DM · me" })).toBeInTheDocument();
  expect(calls.previews.at(-1)?.target).toEqual({ workspace: "", channel_id: "D0123456789", channel_name: "me" });
  fireEvent.click(screen.getByRole("button", { name: "Send 1 message" }));
  await waitFor(() => expect(calls.sends[0]?.[1]).toEqual(["fp-dm"]));
});

test("Escape closes the dialog", async () => {
  const { api } = fake();
  let closed = false;
  render(<BulkDialog api={api} prIds={[1, 2]} onClose={() => (closed = true)} onSent={() => undefined} onOpen={() => undefined} />);
  await screen.findByText("Bump #42");
  fireEvent.keyDown(document, { key: "Escape" });
  expect(closed).toBe(true);
});

test("titles with underscores preview as inline code with no Markdown warning", async () => {
  const { api } = fake();
  const text = "Hello team\nCould someone please review these pull requests?\n• `feat: return location_ip_hash`\nhttps://github.com/acme/widgets/pull/42\n• `fix: keep snake_case keys`\nhttps://github.com/acme/widgets/pull/43\nThanks!\n";
  const preview: BulkPreview = {
    cards: [{ ...card(true), messages: [{ action: "request", prs: [pr(1, 42, "feat: return location_ip_hash"), pr(2, 43, "fix: keep snake_case keys")], text, permalink: null }] }],
    skipped: [],
    pr_warnings: [],
  };
  render(<BulkDialog api={{ ...api, bulkPreview: () => Promise.resolve(preview) }} prIds={[1, 2]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  expect(await screen.findByLabelText("Message preview")).toHaveTextContent("• `feat: return location_ip_hash`");
  expect(screen.queryByText(/Markdown characters/)).not.toBeInTheDocument();
});

const draft = (pr_id: number, number: number) => ({ kind: "draft" as const, pr_id, number, message: `#${number} is still a draft.` });

test("drafts get one note and a badge each, and the send marks them ready first", async () => {
  const { api, calls } = fake();
  const withDrafts: Api = {
    ...api,
    bulkPreview: (request: BulkRequest) => api.bulkPreview(request).then((planned) => ({ ...planned, pr_warnings: [draft(1, 42)] })),
  };
  render(<BulkDialog api={withDrafts} prIds={[1, 2]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  await screen.findByText("Bump #42");
  expect(screen.getByRole("note", { name: "Draft warning" })).toHaveTextContent("#42 is a draft. Sending marks it ready for review first.");
  expect(screen.getAllByTestId("draft-badge")).toHaveLength(1);
  expect(screen.getAllByTestId("draft-badge")[0]).toHaveTextContent("Will be marked ready");
  fireEvent.click(screen.getByRole("button", { name: "Mark ready & send 2 messages" }));
  await screen.findByText("Bumped in the thread");
  expect(calls.sends[0]?.[0].mark_ready).toBe(true);
});

test("a send reports the drafts it marked ready and the one GitHub refused", async () => {
  const { api } = fake();
  const refused = "Couldn't mark ready for review: Resource not accessible. Nothing was sent.";
  const ready: number[] = [];
  const done: BulkResult[] = [];
  const withDrafts: Api = {
    ...api,
    bulkPreview: (request: BulkRequest) => api.bulkPreview(request).then((planned) => ({ ...planned, pr_warnings: [draft(1, 42), draft(2, 43)] })),
    sendBulk: () =>
      Promise.resolve({
        batch_id: "bulk-2",
        results: [
          { pr: pr(2, 43, "Fix login"), target: platform, outcome: "failed", detail: refused, permalink: null },
          { pr: pr(1, 42, "Add passkeys"), target: platform, outcome: "sent", detail: "Requested in a new message", permalink: null },
        ],
        indicators: [],
        marked_ready: [1],
      }),
  };
  render(<BulkDialog api={withDrafts} prIds={[1, 2]} onClose={() => undefined} onSent={(item) => done.push(item)} onOpen={() => undefined} onReady={(id) => ready.push(id)} />);
  await screen.findByText("Bump #42");
  fireEvent.click(screen.getByRole("button", { name: "Mark ready & send 2 messages" }));
  expect(await screen.findByText(refused)).toBeInTheDocument();
  expect(ready).toEqual([1]);
  expect(done).toHaveLength(1);
  expect(screen.getByRole("button", { name: "Retry failed" })).toBeInTheDocument();
});

test("a draft that is skipped is not promised a mark-ready", async () => {
  const { api, calls } = fake();
  const withDrafts: Api = {
    ...api,
    bulkPreview: (request: BulkRequest) => api.bulkPreview(request).then((planned) => ({ ...planned, pr_warnings: [draft(3, 44)] })),
  };
  render(<BulkDialog api={withDrafts} prIds={[1, 2, 3]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  await screen.findByText("Bump #42");
  expect(screen.getByRole("note", { name: "Draft warning" })).toHaveTextContent("#44 is a draft. Reviewers may skip it.");
  expect(screen.queryByTestId("draft-badge")).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Send 2 messages" }));
  await screen.findByText("Bumped in the thread");
  expect(calls.sends[0]?.[0].mark_ready).toBe(false);
});

test("no drafts, no warning", async () => {
  const { api } = fake();
  render(<BulkDialog api={api} prIds={[1, 2]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  await screen.findByText("Bump #42");
  expect(screen.queryByRole("note", { name: "Draft warning" })).not.toBeInTheDocument();
  expect(screen.queryByTestId("draft-badge")).not.toBeInTheDocument();
});

test("Mark all ready takes every draft out of draft and clears the warning", async () => {
  const { api } = fake();
  const flipped: [number, boolean][] = [];
  const ready: number[] = [];
  const withDrafts: Api = {
    ...api,
    bulkPreview: (request: BulkRequest) => api.bulkPreview(request).then((planned) => ({ ...planned, pr_warnings: [draft(1, 42), draft(2, 43)] })),
    setPrDraft: (id: number, value: boolean) => {
      flipped.push([id, value]);
      return Promise.resolve({} as Awaited<ReturnType<Api["setPrDraft"]>>);
    },
  };
  render(<BulkDialog api={withDrafts} prIds={[1, 2]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} onReady={(id) => ready.push(id)} />);
  await screen.findByText("Bump #42");
  expect(screen.getByRole("note", { name: "Draft warning" })).toHaveTextContent("#42, #43 are drafts. Sending marks them ready for review first.");
  fireEvent.click(screen.getByRole("button", { name: "Mark all ready" }));
  await waitFor(() => expect(screen.queryByRole("note", { name: "Draft warning" })).not.toBeInTheDocument());
  expect(flipped).toEqual([[1, false], [2, false]]);
  expect(ready).toEqual([1, 2]);
  expect(screen.queryByTestId("draft-badge")).not.toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Send 2 messages" })).toBeEnabled();
});

test("Mark all ready runs up to four at once, clears each as it finishes and reports failures", async () => {
  const { api } = fake();
  const ids = [1, 2, 3, 4, 5, 6];
  const pending = new Map<number, { resolve: () => void; reject: (err: Error) => void }>();
  const ready: number[] = [];
  const withDrafts: Api = {
    ...api,
    bulkPreview: (request: BulkRequest) => api.bulkPreview(request).then((planned) => ({ ...planned, pr_warnings: ids.map((id) => draft(id, 40 + id)) })),
    setPrDraft: (id: number) =>
      new Promise<Awaited<ReturnType<Api["setPrDraft"]>>>((resolve, reject) => {
        pending.set(id, { resolve: () => resolve({} as Awaited<ReturnType<Api["setPrDraft"]>>), reject });
      }),
  };
  render(<BulkDialog api={withDrafts} prIds={[1, 2]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} onReady={(id) => ready.push(id)} />);
  await screen.findByText("Bump #42");
  fireEvent.click(screen.getByRole("button", { name: "Mark all ready" }));
  await waitFor(() => expect([...pending.keys()]).toEqual([1, 2, 3, 4]));
  pending.get(2)?.resolve();
  await waitFor(() => expect(ready).toEqual([2]));
  await waitFor(() => expect([...pending.keys()]).toEqual([1, 2, 3, 4, 5]));
  pending.get(1)?.reject(new Error("GitHub said no"));
  await waitFor(() => expect(pending.has(6)).toBe(true));
  for (const id of [3, 4, 5, 6]) {
    pending.get(id)?.resolve();
  }
  await waitFor(() => expect(screen.getByText("Couldn't mark ready for review: #41: GitHub said no")).toBeInTheDocument());
  expect(ready.sort()).toEqual([2, 3, 4, 5, 6]);
});

function planned(text: string, included: ReturnType<typeof pr>[], skipped: { pr: ReturnType<typeof pr>; detail: string }[], warnings: ReturnType<typeof draft>[]): BulkPreview {
  return {
    cards: [
      {
        target: platform,
        messages: [{ action: "request", prs: included, text, permalink: null }],
        warnings: [],
        signed_in: true,
        single_top_level: false,
        can_switch: false,
        fingerprint: "fp-ready",
      },
    ],
    skipped,
    pr_warnings: warnings,
  };
}

test("Mark all ready replans and a draft whose checks now pass joins the message", async () => {
  const { api } = fake();
  let calls = 0;
  const withDrafts: Api = {
    ...api,
    bulkPreview: () => {
      calls += 1;
      const first = calls === 1;
      return Promise.resolve(
        planned(
          first ? "Only the ready one" : "Both PRs please",
          first ? [pr(1, 42, "Add passkeys")] : [pr(1, 42, "Add passkeys"), pr(2, 43, "Fix login")],
          first ? [{ pr: pr(2, 43, "Fix login"), detail: "Blocked: check ci is fail" }] : [],
          first ? [draft(2, 43)] : [],
        ),
      );
    },
    setPrDraft: () => Promise.resolve({} as Awaited<ReturnType<Api["setPrDraft"]>>),
  };
  render(<BulkDialog api={withDrafts} prIds={[1, 2]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  expect(await screen.findByText("Only the ready one")).toBeInTheDocument();
  expect(screen.getByText(/Blocked: check ci is fail/)).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Mark ready for review" }));
  expect(await screen.findByText("Both PRs please")).toBeInTheDocument();
  expect(screen.queryByText(/check ci is fail/)).not.toBeInTheDocument();
  expect(screen.queryByRole("note", { name: "Draft warning" })).not.toBeInTheDocument();
  expect(calls).toBe(2);
});

test("a partial mark-ready keeps the failed draft and a real CI block", async () => {
  const { api } = fake();
  let calls = 0;
  const withDrafts: Api = {
    ...api,
    bulkPreview: () => {
      calls += 1;
      const first = calls === 1;
      return Promise.resolve(
        planned(
          first ? "One PR" : "Ready ones",
          first ? [pr(1, 42, "Add passkeys")] : [pr(1, 42, "Add passkeys"), pr(2, 43, "Now ready")],
          [{ pr: pr(3, 44, "Still red"), detail: "Blocked: check ci is fail" }],
          first ? [draft(2, 43), draft(3, 44)] : [draft(3, 44)],
        ),
      );
    },
    setPrDraft: (id: number) =>
      id === 3
        ? Promise.reject(new Error("GitHub said no"))
        : Promise.resolve({} as Awaited<ReturnType<Api["setPrDraft"]>>),
  };
  render(<BulkDialog api={withDrafts} prIds={[1, 2, 3]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  expect(await screen.findByText("One PR")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Mark all ready" }));
  expect(await screen.findByText("Ready ones")).toBeInTheDocument();
  expect(screen.getByText("Couldn't mark ready for review: #44: GitHub said no")).toBeInTheDocument();
  expect(screen.getByRole("note", { name: "Draft warning" })).toHaveTextContent("#44");
  expect(screen.getByText(/Blocked: check ci is fail/)).toBeInTheDocument();
  expect(calls).toBe(2);
});

test("marking ready does not drop a PR whose checks are still failing", async () => {
  const { api } = fake();
  let calls = 0;
  const withDrafts: Api = {
    ...api,
    bulkPreview: () => {
      calls += 1;
      return Promise.resolve(
        planned(
          "Only green",
          [pr(1, 42, "Add passkeys")],
          [{ pr: pr(2, 43, "Red draft"), detail: "Blocked: check ci is fail" }],
          calls === 1 ? [draft(2, 43)] : [],
        ),
      );
    },
    setPrDraft: () => Promise.resolve({} as Awaited<ReturnType<Api["setPrDraft"]>>),
  };
  render(<BulkDialog api={withDrafts} prIds={[1, 2]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  expect(await screen.findByText("Only green")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Mark ready for review" }));
  await waitFor(() => expect(screen.queryByRole("note", { name: "Draft warning" })).not.toBeInTheDocument());
  expect(screen.getByText("Only green")).toBeInTheDocument();
  expect(screen.getByText(/Blocked: check ci is fail/)).toBeInTheDocument();
  expect(calls).toBe(2);
});

test("Copy message copies each destination's text without sending, in both modes", async () => {
  const writeText = vi.fn<(text: string) => Promise<void>>(() => Promise.resolve());
  Object.assign(navigator, { clipboard: { writeText } });
  const { api, calls } = fake();
  const notices: Toast[] = [];
  let closed = false;
  render(<BulkDialog api={api} prIds={[1, 2]} onClose={() => (closed = true)} onSent={() => undefined} onOpen={() => undefined} onNotice={(toast) => notices.push(toast)} />);
  await screen.findByText("Bump #42");
  const buttons = screen.getAllByRole("button", { name: "Copy message" });
  expect(buttons).toHaveLength(2);
  fireEvent.click(buttons[1]!);
  await waitFor(() => expect(writeText).toHaveBeenLastCalledWith("Please review #43"));
  expect(notices.at(-1)).toEqual({ text: "Message copied" });
  fireEvent.click(buttons[0]!);
  await waitFor(() => expect(writeText).toHaveBeenLastCalledWith("Bump #42"));

  fireEvent.click(screen.getByRole("radio", { name: "All to one channel" }));
  fireEvent.click(screen.getByRole("button", { name: "Enter an ID" }));
  fireEvent.change(screen.getByRole("textbox", { name: "Channel, DM or member ID" }), { target: { value: "D0123456789" } });
  fireEvent.change(screen.getByRole("textbox", { name: "Name" }), { target: { value: "me" } });
  fireEvent.click(screen.getByRole("button", { name: "Preview" }));
  await screen.findByRole("region", { name: "DM · me" });
  fireEvent.click(screen.getByRole("button", { name: "Copy message" }));
  await waitFor(() => expect(writeText).toHaveBeenLastCalledWith("Two PRs please"));

  expect(calls.sends).toHaveLength(0);
  expect(closed).toBe(false);
  expect(screen.getByRole("dialog")).toBeInTheDocument();
});

test("Copy message shows an error toast when the clipboard fails", async () => {
  Object.assign(navigator, { clipboard: { writeText: vi.fn(() => Promise.reject(new Error("denied"))) } });
  Object.assign(document, { execCommand: vi.fn(() => false) });
  const { api, calls } = fake();
  const notices: Toast[] = [];
  render(<BulkDialog api={api} prIds={[1, 2]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} onNotice={(toast) => notices.push(toast)} />);
  await screen.findByText("Bump #42");
  fireEvent.click(screen.getAllByRole("button", { name: "Copy message" })[0]!);
  await waitFor(() => expect(notices.at(-1)).toEqual({ text: "Couldn't copy to the clipboard: Clipboard is not available", error: true }));
  expect(calls.sends).toHaveLength(0);
});

test("draws the cards from cached names at once, then swaps in Slack's names before Send", async () => {
  const { api } = fake();
  let finishNames: (planned: BulkPreview) => void = () => undefined;
  const requests: BulkRequest[] = [];
  const slow: Api = {
    ...api,
    bulkPreview: (request: BulkRequest) => {
      requests.push(request);
      if (request.cached_names) {
        return Promise.resolve({ cards: [{ ...card(false), target: { ...platform, channel_name: "old-name" } }], skipped: [], pr_warnings: [], names_pending: true });
      }
      return new Promise<BulkPreview>((resolve) => {
        finishNames = resolve;
      });
    },
  };
  render(<BulkDialog api={slow} prIds={[1, 2]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  // Cards are on screen while Slack is still being asked for the name.
  expect(await screen.findByText("Bump #42")).toBeInTheDocument();
  expect(screen.getByText(/#old-name/)).toBeInTheDocument();
  expect(screen.getByRole("status")).toHaveTextContent("Checking channel names on Slack…");
  expect(screen.getByRole("button", { name: "Send 2 messages" })).toBeDisabled();
  expect(requests.map((r) => r.cached_names)).toEqual([true, false]);
  finishNames({ cards: [card(false)], skipped: [], pr_warnings: [] });
  expect(await screen.findByText(/#platform/)).toBeInTheDocument();
  expect(screen.queryByText(/#old-name/)).not.toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Send 2 messages" })).toBeEnabled();
});

test("picking All to one channel while Slack names load keeps the team cards away and Send off", async () => {
  const { api, calls } = fake();
  let finishNames: (planned: BulkPreview) => void = () => undefined;
  const slow: Api = {
    ...api,
    bulkPreview: (request: BulkRequest) =>
      request.cached_names
        ? Promise.resolve({ cards: [card(false)], skipped: [], pr_warnings: [], names_pending: true })
        : new Promise<BulkPreview>((resolve) => {
            finishNames = resolve;
          }),
  };
  render(<BulkDialog api={slow} prIds={[1, 2]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  expect(await screen.findByText("Bump #42")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("radio", { name: "All to one channel" }));
  expect(screen.queryByText("Bump #42")).not.toBeInTheDocument();
  await act(async () => finishNames({ cards: [card(false)], skipped: [], pr_warnings: [] }));
  expect(screen.getByRole("radio", { name: "All to one channel" })).toBeChecked();
  expect(screen.queryByText("Bump #42")).not.toBeInTheDocument();
  expect(screen.queryByRole("status")).not.toBeInTheDocument();
  expect(screen.getByRole("button", { name: /^Send/ })).toBeDisabled();
  expect(calls.sends).toHaveLength(0);
});

test("a CODEOWNERS line can switch teams, and a line with no channel is a card", async () => {
  const { api, calls } = fake();
  const teamA = { workspace: "acme", channel_id: "C0ACME0001", channel_name: "team-a" };
  const teamB = { workspace: "acme", channel_id: "C0ACME0002", channel_name: "team-b" };
  const teamC = { workspace: "acme", channel_id: "C0ACME0003", channel_name: "team-c" };
  const withGroups: Api = {
    ...api,
    bulkPreview: (request: BulkRequest) => {
      calls.previews.push(request);
      const picked = request.group_choices?.find((choice) => choice.group_id === "line-a")?.team ?? "acme/team-a";
      const first = picked === "acme/team-b" ? teamB : teamA;
      const message = (channel_name: string) => ({
        action: "request" as const,
        prs: [pr(1, 42, "Add passkeys")],
        text: `Please review in #${channel_name}`,
        permalink: null,
      });
      return Promise.resolve({
        cards: [
          { target: first, messages: [message(first.channel_name)], warnings: [], signed_in: true, single_top_level: false, can_switch: false, fingerprint: first.channel_id },
          { target: teamC, messages: [message(teamC.channel_name)], warnings: [], signed_in: true, single_top_level: false, can_switch: false, fingerprint: teamC.channel_id },
        ],
        skipped: [],
        pr_warnings: [{ kind: "checks", pr_id: 1, number: 42, message: "#42 has failing checks." }],
        groups: [
          { pr_id: 1, number: 42, group_id: "line-a", pattern: "/src/", teams: ["acme/team-a", "acme/team-b"], selected: picked, hint: null, channel_id: first.channel_id, workspace: "acme" },
          { pr_id: 1, number: 42, group_id: "line-c", pattern: "/billing/", teams: ["acme/team-c", "acme/team-d"], selected: "acme/team-c", hint: null, channel_id: teamC.channel_id, workspace: "acme" },
          { pr_id: 1, number: 42, group_id: "line-e", pattern: "/ops/", teams: ["acme/team-e"], selected: null, hint: "No Slack channel is saved for @acme/team-e.", channel_id: null, workspace: null },
        ],
      });
    },
  };
  render(<BulkDialog api={withGroups} prIds={[1]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  expect(await screen.findByRole("region", { name: /#team-a/ })).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Change channel, currently #team-a" })).toBeInTheDocument();
  expect(screen.getByRole("region", { name: "Choose a channel for @acme/team-e" })).toBeInTheDocument();
  expect(screen.getByRole("combobox", { name: "Channel" })).toBeInTheDocument();
  expect(screen.getByRole("note", { name: "No Slack channel" })).toHaveTextContent("No Slack channel is saved for @acme/team-e.");
  expect(screen.getByRole("note", { name: "Failing checks" })).toHaveClass("text-slate-500");
  fireEvent.click(screen.getByRole("button", { name: "@acme/team-b" }));
  expect(await screen.findByRole("region", { name: /#team-b/ })).toBeInTheDocument();
  expect(calls.previews.at(-1)?.group_choices).toEqual([{ pr_id: 1, group_id: "line-a", team: "acme/team-b" }]);
  fireEvent.click(screen.getByRole("button", { name: "Send 2 messages" }));
  await waitFor(() => expect(calls.sends[0]?.[1]).toEqual(["C0ACME0002", "C0ACME0003"]));
  expect(calls.sends[0]?.[0].group_choices).toEqual([{ pr_id: 1, group_id: "line-a", team: "acme/team-b" }]);
});

test("changing a card's channel retargets that send, and Remove drops the original channel", async () => {
  const { api, calls } = fake();
  const moving: Api = {
    ...api,
    bulkPreview: (request: BulkRequest) => {
      calls.previews.push(request);
      const move = request.channel_moves?.[0];
      if ((request.skipped_channels ?? []).length > 0) {
        return Promise.resolve({ cards: [], skipped: [], pr_warnings: [] });
      }
      const target = move
        ? { workspace: move.target.workspace || "acme", channel_id: move.target.channel_id, channel_name: move.target.channel_name || "ops-reviews" }
        : platform;
      return Promise.resolve({
        cards: [{ ...card(false), target, fingerprint: target.channel_id }],
        skipped: [],
        pr_warnings: [],
      });
    },
  };
  render(<BulkDialog api={moving} prIds={[1, 2]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  await screen.findByText("Bump #42");
  fireEvent.click(screen.getByRole("button", { name: "Change channel, currently #platform" }));
  fireEvent.click(screen.getByRole("button", { name: "Enter an ID" }));
  fireEvent.change(screen.getByRole("textbox", { name: "Channel, DM or member ID" }), { target: { value: "C0ACME0009" } });
  fireEvent.change(screen.getByRole("textbox", { name: "Name" }), { target: { value: "ops-reviews" } });
  fireEvent.click(screen.getByRole("button", { name: "Preview" }));
  expect(await screen.findByRole("button", { name: "Change channel, currently #ops-reviews" })).toBeInTheDocument();
  expect(calls.previews.at(-1)?.channel_moves).toEqual([
    { workspace: "acme", channel_id: "C0123456789", target: { workspace: "", channel_id: "C0ACME0009", channel_name: "ops-reviews" } },
  ]);
  fireEvent.click(screen.getByRole("button", { name: "Remove #ops-reviews" }));
  expect(await screen.findByText("Nothing to send.")).toBeInTheDocument();
  expect(calls.previews.at(-1)?.skipped_channels).toEqual([{ workspace: "acme", channel_id: "C0123456789" }]);
  expect(calls.previews.at(-1)?.channel_moves).toEqual([]);
});

test("skips the Slack round when every name is already cached", async () => {
  const { api, calls } = fake();
  render(<BulkDialog api={api} prIds={[1, 2]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  expect(await screen.findByText("Bump #42")).toBeInTheDocument();
  expect(calls.previews).toHaveLength(1);
  expect(calls.previews[0].cached_names).toBe(true);
});

function heldByChecks() {
  const { api, calls } = fake();
  const held: Api = {
    ...api,
    bulkPreview: (request: BulkRequest) =>
      api.bulkPreview(request).then((planned) =>
        request.include_pending && !request.exclude_pending?.includes(3)
          ? {
              ...planned,
              cards: planned.cards.map((item) => ({ ...item, messages: item.messages.map((message, index) => (index === 0 ? { ...message, prs: [...message.prs, pr(3, 44, "Wait for CI")] } : message)) })),
              pr_warnings: [{ kind: "pending" as const, pr_id: 3, number: 44, message: "#44 still has checks running." }],
              skipped: [],
            }
          : { ...planned, skipped: [{ pr: pr(3, 44, "Wait for CI"), detail: "Blocked: check ci is pending", pending_checks: ["ci"] }] },
      ),
  };
  return { api: held, calls };
}

test("a PR held only by running checks is in the message by default, with a badge and Leave out", async () => {
  const { api, calls } = heldByChecks();
  render(<BulkDialog api={api} prIds={[1, 2, 3]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  await screen.findByText("Bump #42");
  expect(calls.previews[0]?.include_pending).toBe(true);
  expect(screen.getByTestId("checks-running-badge")).toHaveTextContent("Checks running");
  expect(screen.queryByRole("region", { name: "Skipped" })).not.toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Add to message" })).not.toBeInTheDocument();

  fireEvent.click(screen.getByRole("button", { name: "Leave out #44" }));
  expect(await screen.findByRole("region", { name: "Skipped" })).toHaveTextContent("Left out");
  expect(calls.previews.at(-1)?.exclude_pending).toEqual([3]);
  expect(screen.queryByTestId("checks-running-badge")).not.toBeInTheDocument();

  fireEvent.click(screen.getByRole("button", { name: "Add to message" }));
  await screen.findByTestId("checks-running-badge");
  expect(calls.previews.at(-1)?.exclude_pending).toEqual([]);
  fireEvent.click(screen.getByRole("button", { name: /^Send/ }));
  await waitFor(() => expect(calls.sends).toHaveLength(1));
  expect(calls.sends[0][0].include_pending).toBe(true);
});

test("a skip for another reason has no Add to message", async () => {
  const { api } = fake();
  render(<BulkDialog api={api} prIds={[1, 2, 3]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  await screen.findByText("Bump #42");
  expect(screen.getByText(/#44 Draft work: Not open/)).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Add to message" })).not.toBeInTheDocument();
});

const web = { workspace: "acme", channel_id: "C0ACME0001", channel_name: "web-reviews" };
const apiReviews = { workspace: "acme", channel_id: "C0ACME0002", channel_name: "api-reviews" };

/** Two channel cards; a channel note is appended like the backend does. */
function twoChannels() {
  const calls = { previews: [] as BulkRequest[], sends: [] as [BulkRequest, string[]][] };
  const base = fake().api;
  const api = {
    ...base,
    bulkPreview: (request: BulkRequest): Promise<BulkPreview> => {
      calls.previews.push(request);
      const note = (channel: string) => request.channel_notes?.find((item) => item.channel_id === channel)?.text.trim() ?? "";
      const withNote = (text: string, extra: string) => (extra ? `${text}\n\n${extra}\n` : text);
      return Promise.resolve({
        cards: [
          {
            target: web,
            messages: [{ action: "request", prs: [pr(1, 42, "Add passkeys"), pr(2, 43, "Fix login")], text: withNote("Hello web\nThanks!", note(web.channel_id)), permalink: null }],
            warnings: [],
            signed_in: true,
            single_top_level: false,
            can_switch: false,
            fingerprint: note(web.channel_id) ? "fp-web-noted" : "fp-web",
          },
          {
            target: apiReviews,
            messages: [{ action: "request", prs: [pr(3, 44, "Add tracing")], text: withNote("Hello api\nThanks!", note(apiReviews.channel_id)), permalink: null }],
            warnings: [],
            signed_in: true,
            single_top_level: false,
            can_switch: false,
            fingerprint: note(apiReviews.channel_id) ? "fp-api-noted" : "fp-api",
          },
        ],
        skipped: [],
        pr_warnings: [],
        groups: [
          { pr_id: 1, number: 42, group_id: "g1", pattern: "*", teams: ["acme/web", "acme/web-staff"], selected: "acme/web", hint: null, channel_id: web.channel_id, workspace: "acme" },
          { pr_id: 2, number: 43, group_id: "g1", pattern: "*", teams: ["acme/web-staff", "acme/web"], selected: "acme/web", hint: null, channel_id: web.channel_id, workspace: "acme" },
          { pr_id: 3, number: 44, group_id: "g2", pattern: "/api/", teams: ["acme/api", "acme/platform"], selected: "acme/api", hint: null, channel_id: apiReviews.channel_id, workspace: "acme" },
          { pr_id: 4, number: 45, group_id: "g3", pattern: "/infra/", teams: ["acme/infra", "acme/platform"], selected: "acme/platform", hint: null, channel_id: apiReviews.channel_id, workspace: "acme" },
        ],
      });
    },
    sendBulk: (request: BulkRequest, fingerprints: string[]): Promise<BulkResult> => {
      calls.sends.push([request, fingerprints]);
      return Promise.resolve({ batch_id: "bulk-2", results: [], indicators: [], marked_ready: [] });
    },
  } as unknown as Api;
  return { api, calls };
}

test("a note on one channel card is previewed and sent for that channel only", async () => {
  const { api, calls } = twoChannels();
  render(<BulkDialog api={api} prIds={[1, 2, 3, 4]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  await screen.findByText(/Hello web/);
  const note = screen.getByRole("textbox", { name: "Note for #web-reviews" });
  fireEvent.change(note, { target: { value: "Please look before Friday" } });
  const previews = screen.getAllByLabelText("Message preview");
  expect(previews[0]).toHaveTextContent("Please look before Friday");
  expect(previews[1]).not.toHaveTextContent("Please look before Friday");
  expect(screen.getByRole("textbox", { name: "Note for #api-reviews" })).toHaveValue("");

  fireEvent.click(screen.getByRole("button", { name: "Send 2 messages" }));
  await waitFor(() => expect(calls.sends).toHaveLength(1));
  expect(calls.sends[0][0].channel_notes).toEqual([{ workspace: "acme", channel_id: "C0ACME0001", text: "Please look before Friday" }]);
  expect(calls.sends[0][1]).toEqual(["fp-web-noted", "fp-api"]);
});

test("without a channel note the send keeps the previewed fingerprints", async () => {
  const { api, calls } = twoChannels();
  render(<BulkDialog api={api} prIds={[1, 2, 3, 4]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  await screen.findByText(/Hello web/);
  fireEvent.click(screen.getByRole("button", { name: "Send 2 messages" }));
  await waitFor(() => expect(calls.sends).toHaveLength(1));
  expect(calls.sends[0][0].channel_notes).toEqual([]);
  expect(calls.sends[0][1]).toEqual(["fp-web", "fp-api"]);
});

test("identical team choices on one card are one row, and different ones are labelled with their PRs", async () => {
  const { api, calls } = twoChannels();
  render(<BulkDialog api={api} prIds={[1, 2, 3, 4]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  const webCard = await screen.findByRole("region", { name: /#web-reviews/ });
  // #42 and #43 offer the same two teams with the same pick: one row, no label.
  expect(webCard.querySelectorAll('[role="group"]')).toHaveLength(1);
  expect(webCard).not.toHaveTextContent("#42 ·");

  const apiCard = screen.getByRole("region", { name: /#api-reviews/ });
  expect(apiCard.querySelectorAll('[role="group"]')).toHaveLength(2);
  expect(apiCard).toHaveTextContent("#44 ·");
  expect(apiCard).toHaveTextContent("#45 ·");

  // Picking on the merged row applies to both PRs.
  fireEvent.click(within(webCard).getByRole("button", { name: "@acme/web-staff" }));
  await waitFor(() =>
    expect(calls.previews.at(-1)?.group_choices).toEqual([
      { pr_id: 1, group_id: "g1", team: "acme/web-staff" },
      { pr_id: 2, group_id: "g1", team: "acme/web-staff" },
    ]),
  );
});

test("while owners are still being checked, skipped PRs and Nothing to send wait for the live plan", async () => {
  const base = fake().api;
  let release: (preview: BulkPreview) => void = () => undefined;
  const live = new Promise<BulkPreview>((resolve) => {
    release = resolve;
  });
  const cached: BulkPreview = {
    cards: [],
    skipped: [{ pr: pr(1, 42, "Add passkeys"), detail: "No mapped channel for its teams. Request it alone, or send all to one channel." }],
    pr_warnings: [],
    owners_pending: true,
  };
  const settled: BulkPreview = {
    cards: [{ ...card(true), fingerprint: "fp-live" }],
    skipped: [],
    pr_warnings: [],
  };
  const previews: BulkRequest[] = [];
  const api = {
    ...base,
    bulkPreview: (request: BulkRequest) => {
      previews.push(request);
      return request.cached_names ? Promise.resolve(cached) : live;
    },
  } as unknown as Api;
  render(<BulkDialog api={api} prIds={[1, 2]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  expect(await screen.findByText("Checking owners and channel names…")).toBeInTheDocument();
  expect(previews.some((request) => request.cached_names === false)).toBe(true);
  expect(screen.queryByText("Nothing to send.")).not.toBeInTheDocument();
  expect(screen.queryByRole("region", { name: "Skipped" })).not.toBeInTheDocument();
  expect(screen.getByRole("button", { name: /^Send/ })).toBeDisabled();
  expect(screen.getByText("Send is available once the team channels are found.")).toBeInTheDocument();

  await act(async () => {
    release(settled);
  });
  expect(await screen.findByText("Two PRs please")).toBeInTheDocument();
  expect(screen.queryByText("Checking owners and channel names…")).not.toBeInTheDocument();
  expect(screen.queryByText("Send is available once the team channels are found.")).not.toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Send 1 message" })).toBeEnabled();
});

test("a settled plan with no channel shows Nothing to send and the skipped PRs", async () => {
  const base = fake().api;
  const api = {
    ...base,
    bulkPreview: () =>
      Promise.resolve({
        cards: [],
        skipped: [{ pr: pr(1, 42, "Add passkeys"), detail: "No mapped channel for its teams. Request it alone, or send all to one channel." }],
        pr_warnings: [],
      }),
  } as unknown as Api;
  render(<BulkDialog api={api} prIds={[1]} onClose={() => undefined} onSent={() => undefined} onOpen={() => undefined} />);
  expect(await screen.findByText("Nothing to send.")).toBeInTheDocument();
  expect(screen.getByRole("region", { name: "Skipped" })).toHaveTextContent("No mapped channel for its teams.");
  expect(screen.queryByRole("status")).not.toBeInTheDocument();
});
