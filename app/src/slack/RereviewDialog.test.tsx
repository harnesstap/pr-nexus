import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import type { Api, DismissedReview, ListRow, ReviewTarget, SlackPerson, SlackWorkspace, TargetMatch } from "../api";
import { RereviewDialog } from "./RereviewDialog";

const row = { id: 7, number: 42, title: "Add passkeys", url: "https://github.com/acme/widgets/pull/42", repo: "acme/widgets", slack: null } as ListRow;
const review: DismissedReview = { login: "grace-dev", name: "Grace Example", avatar_url: null, dismissed_at: "2026-12-01T10:00:00Z", previous_state: "approved", asked_at: null };
const acme = { id: 1, team_name: "Acme", domain: "acme", user_name: "ada", signed_in: true, needs_sign_in: false, team_id: "T0ACME0001", enabled: true, priority: 0 } as SlackWorkspace;
const saved: SlackPerson = { github_login: "grace-dev", team_id: "T0ACME0001", member_id: "U0GRACE001", display_name: "Grace Example", workspace: "acme" };

function fake(people: SlackPerson[], hits: TargetMatch[] = []) {
  const sent: [number, string, ReviewTarget, string][] = [];
  const searches: string[] = [];
  const api = {
    slackPeople: vi.fn(() => Promise.resolve(people)),
    searchSlackTargets: (query: string) => {
      searches.push(query);
      return Promise.resolve(hits);
    },
    sendRereviewDm: (prId: number, login: string, target: ReviewTarget, text: string) => {
      sent.push([prId, login, target, text]);
      return Promise.resolve({ slack: { channel_id: target.channel_id, channel_name: target.channel_name } as never, person: { ...saved, member_id: target.channel_id } });
    },
    forgetSlackPerson: vi.fn(() => Promise.resolve()),
  } as unknown as Pick<Api, "searchSlackTargets" | "slackPeople" | "sendRereviewDm" | "forgetSlackPerson">;
  return { api, sent, searches };
}

test("a saved person is preselected and the DM goes to exactly that person with the edited text", async () => {
  const { api, sent, searches } = fake([saved]);
  const onSent = vi.fn();
  render(<RereviewDialog api={api} row={row} review={review} workspaces={[acme]} onClose={() => {}} onSent={onSent} onOpen={() => {}} />);
  expect(await screen.findByTestId("rereview-recipient")).toHaveTextContent("Direct message to Grace Example · Acme");
  expect(searches).toEqual([]);
  const message = screen.getByLabelText("Message") as HTMLTextAreaElement;
  expect(message.value).toBe(
    "Hi Grace, your approval on [widgets#42 Add passkeys](https://github.com/acme/widgets/pull/42) was dismissed after a new push. Could you take another look?",
  );
  fireEvent.change(message, { target: { value: "Hi Grace, one more look please?" } });
  fireEvent.click(screen.getByRole("button", { name: "Send DM to Grace Example" }));
  await waitFor(() => expect(onSent).toHaveBeenCalled());
  expect(sent).toEqual([[7, "grace-dev", { workspace: "acme", team_id: "T0ACME0001", workspace_name: "Acme", channel_id: "U0GRACE001", channel_name: "Grace Example" }, "Hi Grace, one more look please?"]]);
});

test("without a saved person, matches by GitHub name are offered and nothing is picked on its own", async () => {
  const hits: TargetMatch[] = [
    { kind: "member", target: { workspace: "acme", channel_id: "U0GRACE001", channel_name: "Grace Example" } },
    { kind: "channel", target: { workspace: "acme", channel_id: "C0ACME0001", channel_name: "grace-team" } },
  ];
  const { api, sent, searches } = fake([], hits);
  render(<RereviewDialog api={api} row={row} review={review} workspaces={[acme]} onClose={() => {}} onSent={() => {}} onOpen={() => {}} />);
  const pick = await screen.findByRole("button", { name: "Grace Example · Acme" });
  expect(searches).toEqual(["@Grace Example"]);
  expect(screen.queryByRole("button", { name: "grace-team · acme" })).not.toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Send DM" })).toBeDisabled();
  fireEvent.click(pick);
  expect(screen.getByTestId("rereview-recipient")).toHaveTextContent("Sending saves this person for @grace-dev");
  fireEvent.click(screen.getByRole("button", { name: "Send DM to Grace Example" }));
  await waitFor(() => expect(sent).toHaveLength(1));
  expect(sent[0][2].team_id).toBe("T0ACME0001");
});

test("forgetting the saved match clears the recipient", async () => {
  const { api } = fake([saved]);
  render(<RereviewDialog api={api} row={row} review={review} workspaces={[acme]} onClose={() => {}} onSent={() => {}} onOpen={() => {}} />);
  fireEvent.click(await screen.findByRole("button", { name: "Forget this match" }));
  await waitFor(() => expect(screen.queryByTestId("rereview-recipient")).not.toBeInTheDocument());
  expect(api.forgetSlackPerson).toHaveBeenCalledWith("grace-dev", "T0ACME0001");
  expect(screen.getByRole("button", { name: "Send DM" })).toBeDisabled();
});
