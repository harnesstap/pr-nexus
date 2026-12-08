import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import type { Api, RequestMessage } from "../api";
import { EditRequestDialog, whereLabel } from "./EditRequestDialog";

const NOW = new Date("2026-01-10T12:00:00Z");

function message(partial: Partial<RequestMessage> & Pick<RequestMessage, "id">): RequestMessage {
  return {
    workspace: "Acme",
    channel_id: "C0ACMEWEB1",
    channel_name: "web-reviews",
    ts: "1700000000.000100",
    text: "Hello team\nCould someone please review `fix: parser`?",
    permalink: null,
    posted_at: "2026-01-10T10:00:00Z",
    other_prs: 0,
    blocked: null,
    ...partial,
  };
}

function dialog(messages: RequestMessage[], editSlackRequest: Api["editSlackRequest"] = vi.fn()) {
  const handlers = { onDismiss: vi.fn(), onEdited: vi.fn(), onNotice: vi.fn() };
  const api = { slackRequestMessages: vi.fn(() => Promise.resolve(messages)), editSlackRequest } as unknown as Api;
  render(<EditRequestDialog api={api} prId={7} now={NOW} {...handlers} />);
  return { ...handlers, api };
}

test("the channel comes first, then the workspace", () => {
  expect(whereLabel(message({ id: 1 }))).toBe("#web-reviews (Acme)");
  expect(whereLabel(message({ id: 1, workspace: "" }))).toBe("#web-reviews");
});

test("one message: prefilled, names its channel, and saves the new text", async () => {
  const editSlackRequest = vi.fn((id: number, text: string) => Promise.resolve(message({ id, text })));
  const { onDismiss, onEdited, onNotice } = dialog([message({ id: 3, other_prs: 2 })], editSlackRequest);
  const box = await screen.findByRole("textbox", { name: "Message text" });
  const panel = screen.getByRole("dialog", { name: "Edit Slack request" });
  expect(box).toHaveValue("Hello team\nCould someone please review `fix: parser`?");
  expect(panel.textContent).toContain("In #web-reviews (Acme) · posted 2h ago");
  expect(panel.textContent).toContain("This message also lists 2 other pull requests.");
  expect(screen.queryByRole("radiogroup")).toBeNull();
  const save = screen.getByRole("button", { name: "Save in Slack" });
  expect(save).toBeDisabled();
  fireEvent.change(box, { target: { value: "Hello team\nPlease review `fix: parser` today." } });
  fireEvent.click(save);
  await waitFor(() => expect(editSlackRequest).toHaveBeenCalledWith(3, "Hello team\nPlease review `fix: parser` today."));
  expect(onEdited).toHaveBeenCalledWith(expect.objectContaining({ id: 3, text: "Hello team\nPlease review `fix: parser` today." }));
  expect(onNotice).toHaveBeenCalledWith("Edited the Slack request in #web-reviews (Acme).");
  expect(onDismiss).toHaveBeenCalled();
});

test("several messages: pick each one and save it, the dialog stays open", async () => {
  const editSlackRequest = vi.fn((id: number, text: string) =>
    Promise.resolve(message({ id, text, channel_name: id === 1 ? "web-reviews" : "api-reviews" })),
  );
  const { onDismiss } = dialog(
    [message({ id: 1 }), message({ id: 2, channel_id: "C0ACMEAPI1", channel_name: "api-reviews", workspace: "Acme Labs" })],
    editSlackRequest,
  );
  const group = await screen.findByRole("radiogroup", { name: "Message to edit" });
  const choices = within(group).getAllByRole("radio");
  expect(choices.map((choice) => choice.textContent)).toEqual(["#web-reviews (Acme)2h ago", "#api-reviews (Acme Labs)2h ago"]);
  expect(choices[0]).toHaveAttribute("aria-checked", "true");
  fireEvent.change(screen.getByRole("textbox", { name: "Message text" }), { target: { value: "First edit" } });
  fireEvent.click(screen.getByRole("button", { name: "Save in Slack" }));
  await waitFor(() => expect(within(group).getAllByRole("radio")[0].textContent).toContain("Saved"));
  expect(onDismiss).not.toHaveBeenCalled();

  fireEvent.click(within(group).getAllByRole("radio")[1]);
  expect(screen.getByRole("dialog").textContent).toContain("In #api-reviews (Acme Labs)");
  fireEvent.change(screen.getByRole("textbox", { name: "Message text" }), { target: { value: "Second edit" } });
  fireEvent.click(screen.getByRole("button", { name: "Save in Slack" }));
  await waitFor(() => expect(editSlackRequest).toHaveBeenLastCalledWith(2, "Second edit"));
  expect(screen.getByRole("button", { name: "Done" })).toBeTruthy();
});

test("Slack's refusal stays in the dialog, and a blocked message can't be saved", async () => {
  const editSlackRequest = vi.fn(() =>
    Promise.reject({ kind: "cant_update_message", message: "Slack only lets you edit messages you posted yourself." }),
  );
  const { onDismiss } = dialog(
    [message({ id: 1 }), message({ id: 2, channel_name: "api-reviews", blocked: "Sign in to Acme again in Settings → Slack to edit this message." })],
    editSlackRequest,
  );
  fireEvent.change(await screen.findByRole("textbox", { name: "Message text" }), { target: { value: "New" } });
  fireEvent.click(screen.getByRole("button", { name: "Save in Slack" }));
  expect((await screen.findByRole("alert")).textContent).toBe("Slack only lets you edit messages you posted yourself.");
  expect(onDismiss).not.toHaveBeenCalled();

  fireEvent.click(screen.getAllByRole("radio")[1]);
  expect(screen.getByRole("textbox", { name: "Message text" })).toBeDisabled();
  expect(screen.getByRole("note").textContent).toContain("Sign in to Acme again");
  expect(screen.getByRole("button", { name: "Save in Slack" })).toBeDisabled();
});

test("an empty text is never sent", async () => {
  const editSlackRequest = vi.fn();
  dialog([message({ id: 1 })], editSlackRequest);
  fireEvent.change(await screen.findByRole("textbox", { name: "Message text" }), { target: { value: "  \n" } });
  expect(screen.getByRole("button", { name: "Save in Slack" })).toBeDisabled();
  expect(editSlackRequest).not.toHaveBeenCalled();
});
