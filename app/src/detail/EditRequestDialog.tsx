import { useEffect, useState, type KeyboardEvent } from "react";
import type { Api, RequestMessage } from "../api";
import { channelLabel, errorMessage } from "../api";
import { ago } from "../list/model";
import { plainText } from "../textInput";

interface Props {
  api: Api;
  prId: number;
  onDismiss: () => void;
  /** A message was edited in Slack; the caller reloads the Slack card. */
  onEdited: (message: RequestMessage) => void;
  onNotice: (text: string) => void;
  /** For tests and screenshots. */
  now?: Date;
}

/** "#web-reviews (Acme)": the channel first, so it is clear which message changes. */
export function whereLabel(message: Pick<RequestMessage, "channel_id" | "channel_name" | "workspace">): string {
  const channel = channelLabel(message);
  return message.workspace ? `${channel} (${message.workspace})` : channel;
}

/**
 * Edits a review request PR Nexus posted in Slack (§7.10). One message per
 * channel it went to; with several, pick one, save, then pick the next.
 * Slack replaces the whole text and shows "(edited)".
 */
export function EditRequestDialog({ api, prId, onDismiss, onEdited, onNotice, now = new Date() }: Props) {
  const [messages, setMessages] = useState<RequestMessage[] | null>(null);
  const [selected, setSelected] = useState<number | null>(null);
  const [drafts, setDrafts] = useState<Record<number, string>>({});
  const [saved, setSaved] = useState<Set<number>>(new Set());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancel = false;
    api
      .slackRequestMessages(prId)
      .then((list) => {
        if (cancel) {
          return;
        }
        setMessages(list);
        setSelected(list[0]?.id ?? null);
      })
      .catch((err: unknown) => !cancel && setError(errorMessage(err)));
    return () => {
      cancel = true;
    };
  }, [api, prId]);

  const current = messages?.find((message) => message.id === selected) ?? null;
  const draft = current ? (drafts[current.id] ?? current.text) : "";
  const changed = current !== null && draft !== current.text;
  const canSave = current !== null && !current.blocked && changed && draft.trim() !== "" && !busy;
  const several = (messages?.length ?? 0) > 1;

  async function save() {
    if (!current || !canSave) {
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const updated = await api.editSlackRequest(current.id, draft);
      setMessages((list) => list?.map((message) => (message.id === updated.id ? updated : message)) ?? null);
      setDrafts((all) => {
        const next = { ...all };
        delete next[updated.id];
        return next;
      });
      setSaved((ids) => new Set(ids).add(updated.id));
      onEdited(updated);
      onNotice(`Edited the Slack request in ${whereLabel(updated)}.`);
      if (!several) {
        onDismiss();
      }
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  function onKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      if (!busy) {
        onDismiss();
      }
      return;
    }
    if (event.key === "Enter" && !(event.target instanceof HTMLTextAreaElement)) {
      event.preventDefault();
      event.stopPropagation();
    }
  }

  return (
    <div
      className="fixed inset-0 z-40 flex items-start justify-center overflow-auto bg-black/50 p-8"
      onMouseDown={(event) => {
        if (!busy && event.target === event.currentTarget) {
          onDismiss();
        }
      }}
      onKeyDownCapture={onKeyDown}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby="edit-request-title"
        className="w-full max-w-lg rounded-lg border border-slate-700 bg-slate-900 p-5 text-sm text-slate-200 shadow-xl"
      >
        <h2 id="edit-request-title" className="text-base font-semibold">
          Edit Slack request
        </h2>
        {!messages && !error && <div className="mt-3 h-24 animate-pulse rounded-md bg-slate-800/70" aria-label="Loading requests" />}
        {messages && messages.length === 0 && (
          <p className="mt-3 text-slate-400">No Slack request to edit. PR Nexus can only edit requests it posted.</p>
        )}
        {several && messages && (
          <div role="radiogroup" aria-label="Message to edit" className="mt-3 space-y-1">
            <p className="text-slate-400">This request was posted in {messages.length} channels. Pick one:</p>
            {messages.map((message) => {
              const active = message.id === selected;
              return (
                <button
                  key={message.id}
                  type="button"
                  role="radio"
                  aria-checked={active}
                  disabled={busy}
                  onClick={() => {
                    setSelected(message.id);
                    setError(null);
                  }}
                  className={`flex w-full items-center gap-2 rounded-md border px-3 py-1.5 text-left ${
                    active ? "border-violet-500 bg-violet-950/40 text-slate-100" : "border-slate-700 text-slate-300 hover:bg-slate-800"
                  }`}
                >
                  <span className="min-w-0 flex-1 truncate">{whereLabel(message)}</span>
                  {drafts[message.id] !== undefined && drafts[message.id] !== message.text && <span className="text-xs text-amber-300">Unsaved</span>}
                  {saved.has(message.id) && <span className="text-xs text-emerald-300">Saved</span>}
                  <span className="shrink-0 text-xs text-slate-500">{ago(message.posted_at, now)}</span>
                </button>
              );
            })}
          </div>
        )}
        {current && (
          <>
            <p className="mt-3 text-slate-300">
              In <span className="font-medium text-slate-100">{whereLabel(current)}</span>
              <span className="text-slate-500"> · posted {ago(current.posted_at, now)}</span>
            </p>
            {current.other_prs > 0 && (
              <p className="mt-1 text-slate-400">
                This message also lists {current.other_prs} other pull request{current.other_prs === 1 ? "" : "s"}.
              </p>
            )}
            <label className="sr-only" htmlFor="edit-request-text">
              Message text
            </label>
            <textarea
              {...plainText}
              spellCheck
              data-prose
              id="edit-request-text"
              rows={Math.min(12, Math.max(4, draft.split("\n").length + 1))}
              autoFocus
              value={draft}
              disabled={busy || current.blocked !== null}
              onChange={(event) => setDrafts((all) => ({ ...all, [current.id]: event.target.value }))}
              className="mt-2 w-full resize-y rounded-md border border-slate-700 bg-slate-950 px-3 py-2 text-slate-100 outline-none focus:border-slate-500 disabled:text-slate-400"
            />
            {current.blocked ? (
              <p role="note" className="mt-1 text-amber-200">
                {current.blocked}
              </p>
            ) : (
              <p className="mt-1 text-xs text-slate-500">Replaces the whole message. Slack shows “(edited)” next to it. You can only edit messages you posted.</p>
            )}
          </>
        )}
        {error && (
          <p role="alert" className="mt-3 text-rose-200">
            {error}
          </p>
        )}
        <div className="mt-4 flex justify-end gap-2">
          <button
            type="button"
            className="rounded-md border border-slate-700 px-3 py-1.5 text-slate-200 hover:bg-slate-800 disabled:text-slate-500"
            disabled={busy}
            onClick={onDismiss}
          >
            {saved.size > 0 ? "Done" : "Cancel"}
          </button>
          <button
            type="button"
            className="rounded-md bg-violet-500 px-3 py-1.5 font-medium text-white hover:bg-violet-400 disabled:opacity-40"
            disabled={!canSave}
            onClick={() => void save()}
          >
            {busy ? "Saving…" : "Save in Slack"}
          </button>
        </div>
      </div>
    </div>
  );
}
