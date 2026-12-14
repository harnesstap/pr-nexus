import { useEffect, useState } from "react";
import type { Api, DismissedReview, ListRow, RereviewSent, ReviewTarget, SlackPerson, SlackWorkspace } from "../api";
import { channelLabel, errorMessage } from "../api";
import { Avatar } from "../detail/Avatar";
import { plainText } from "../textInput";
import { Mrkdwn } from "./mrkdwn";
import { TargetCombobox } from "./TargetCombobox";
import { defaultRereviewText, dismissedLabel, greetingName, isMemberTarget, personTarget, savedPerson, withTeam } from "./rereview";
import { targetWorkspaceName } from "./workspaces";

interface Props {
  api: Pick<Api, "searchSlackTargets" | "slackPeople" | "sendRereviewDm" | "forgetSlackPerson">;
  row: ListRow;
  review: DismissedReview;
  workspaces: SlackWorkspace[];
  onClose: () => void;
  onSent: (sent: RereviewSent) => void;
  onOpen: (url: string) => void;
}

/** Search hits for the reviewer's GitHub name, offered until the user picks someone. */
type Matches = { state: "idle" } | { state: "searching" } | { state: "done"; targets: ReviewTarget[] };

/**
 * "Ask <name> to re-review" (§7.15): a Slack DM to the reviewer whose review
 * was dismissed. Same look as the review request dialog. The person is the
 * one saved for this GitHub login, else a search by their GitHub name the
 * user confirms; the pick is saved per workspace when the DM is sent. The
 * button names the exact recipient, and that recipient is what is sent.
 */
export function RereviewDialog({ api, row, review, workspaces, onClose, onSent, onOpen }: Props) {
  const [people, setPeople] = useState<SlackPerson[] | null>(null);
  const [target, setTarget] = useState<ReviewTarget | null>(null);
  const [matches, setMatches] = useState<Matches>({ state: "idle" });
  const [text, setText] = useState(() => defaultRereviewText(review, row));
  const [edited, setEdited] = useState(false);
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    api
      .slackPeople(review.login)
      .then((found) => {
        if (!live) {
          return;
        }
        setPeople(found);
        const saved = savedPerson(found, workspaces);
        if (saved) {
          setTarget(personTarget(saved, workspaces));
          return;
        }
        // Not matched yet: look the reviewer up by their GitHub name, for the user to confirm.
        const term = (review.name ?? review.login).trim();
        setMatches({ state: "searching" });
        api
          .searchSlackTargets(`@${term}`)
          .then((hits) => live && setMatches({ state: "done", targets: hits.filter((hit) => hit.kind === "member").map((hit) => withTeam(hit.target, workspaces)) }))
          .catch(() => live && setMatches({ state: "done", targets: [] }));
      })
      .catch((err) => {
        if (live) {
          setPeople([]);
          setError(errorMessage(err));
        }
      });
    return () => {
      live = false;
    };
  }, [api, review.login, review.name, workspaces]);

  const choose = (next: ReviewTarget) => {
    const picked = withTeam(next, workspaces);
    setTarget(picked);
    setError(null);
    if (!edited) {
      setText(defaultRereviewText(review, row, picked.channel_name));
    }
  };

  const saved = target ? people?.find((person) => person.member_id === target.channel_id && person.team_id === target.team_id) : undefined;
  const member = isMemberTarget(target);
  const recipient = target ? (target.channel_name || target.channel_id).replace(/^@/, "") : "";
  const blocked = !target ? "Pick the person to message." : !member ? "Pick a person: a re-review request goes to a direct message, not a channel." : !target.team_id ? "Pick the person from the search so their Slack workspace is known." : null;

  const send = async () => {
    if (!target || blocked || !text.trim()) {
      return;
    }
    setSending(true);
    setError(null);
    try {
      onSent(await api.sendRereviewDm(row.id, review.login, target, text));
    } catch (err) {
      setError(errorMessage(err));
      setSending(false);
    }
  };

  const forget = async () => {
    if (!saved) {
      return;
    }
    try {
      await api.forgetSlackPerson(saved.github_login, saved.team_id);
      setPeople((current) => (current ?? []).filter((person) => person !== saved));
      setTarget(null);
    } catch (err) {
      setError(errorMessage(err));
    }
  };

  const reviewer = { kind: "user" as const, login: review.login, name: review.name, avatar_url: review.avatar_url };
  return (
    <div className="fixed inset-0 z-40 flex items-start justify-center overflow-auto bg-black/50 p-8" onMouseDown={(event) => event.target === event.currentTarget && onClose()}>
      <div role="dialog" aria-modal="true" aria-labelledby="rereview-dialog-title" className="w-full max-w-2xl rounded-lg border border-slate-700 bg-slate-900 p-5 text-sm text-slate-200 shadow-xl">
        <h2 id="rereview-dialog-title" className="text-base font-semibold">
          Ask {greetingName(review)} to re-review
        </h2>
        <p className="truncate text-xs text-slate-500">
          #{row.number} {row.title} · {row.repo}
        </p>
        <p className="mt-3 flex items-center gap-2 text-xs text-slate-400">
          <Avatar person={reviewer} size={18} />
          <span>
            <span className="text-slate-200">{review.name ?? review.login}</span> (@{review.login}) · {dismissedLabel({ ...review, asked_at: null }).toLowerCase()}
          </span>
        </p>
        <div className="mt-4 space-y-3">
          {people === null ? (
            <p className="text-slate-400">Finding {greetingName(review)} on Slack…</p>
          ) : (
            <>
              <TargetCombobox api={api} workspaces={workspaces} suggestions={[]} value={target} onSelect={choose} label="Slack person" />
              {!target && matches.state === "searching" && <p className="text-xs text-slate-400">Searching Slack for {review.name ?? review.login}…</p>}
              {!target && matches.state === "done" && (
                <div className="space-y-1">
                  {matches.targets.length === 0 ? (
                    <p className="text-xs text-slate-400">No Slack member matches {review.name ?? review.login}. Search for them above.</p>
                  ) : (
                    <>
                      <p className="text-xs text-slate-400">Matched by GitHub name. Pick the right person; the choice is saved for @{review.login}.</p>
                      <ul className="flex flex-wrap gap-1.5" aria-label="Slack matches">
                        {matches.targets.map((hit) => (
                          <li key={`${hit.team_id ?? hit.workspace}:${hit.channel_id}`}>
                            <button type="button" className="rounded border border-slate-700 px-2 py-1 text-xs hover:bg-slate-800" onClick={() => choose(hit)}>
                              {hit.channel_name} · {targetWorkspaceName(hit)}
                            </button>
                          </li>
                        ))}
                      </ul>
                    </>
                  )}
                </div>
              )}
              {target && member && (
                <p className="text-xs text-slate-400" data-testid="rereview-recipient">
                  Direct message to <span className="text-slate-200">{recipient}</span> · {targetWorkspaceName(target)}.{" "}
                  {saved ? (
                    <>
                      Saved for @{review.login}.{" "}
                      <button type="button" className="underline" onClick={() => void forget()}>
                        Forget this match
                      </button>
                    </>
                  ) : (
                    <>Sending saves this person for @{review.login} in this workspace.</>
                  )}
                </p>
              )}
              {target && blocked && <p className="text-xs text-amber-300">{blocked}</p>}
              <label className="block text-xs text-slate-400">
                Message
                <textarea
                  {...plainText}
                  aria-label="Message"
                  rows={3}
                  value={text}
                  onChange={(event) => {
                    setEdited(true);
                    setText(event.target.value);
                  }}
                  className="mt-1 block w-full resize-y rounded-md border border-slate-700 bg-slate-950 px-2 py-1.5 text-sm text-slate-100 focus:border-violet-500 focus:outline-none"
                />
              </label>
              <div className="rounded border border-slate-800 bg-slate-950 p-3">
                <Mrkdwn label="Message preview" text={text} onOpen={onOpen} />
              </div>
            </>
          )}
        </div>
        {error && <p className="mt-3 text-rose-300">{error}</p>}
        <footer className="mt-5 flex justify-end gap-2">
          <button type="button" className="rounded px-3 py-1.5 text-slate-300 hover:bg-slate-800" onClick={onClose}>
            Cancel
          </button>
          <button
            type="button"
            className="rounded bg-violet-500 px-3 py-1.5 font-medium text-white disabled:opacity-40"
            disabled={!target || blocked !== null || !text.trim() || sending}
            onClick={() => void send()}
          >
            {sending ? "Sending…" : target && member ? `Send DM to ${recipient}` : "Send DM"}
          </button>
        </footer>
      </div>
    </div>
  );
}

/** The toast after a re-review DM went out. */
export function rereviewToast(sent: RereviewSent): string {
  return `Asked ${sent.person.display_name || sent.person.github_login} to re-review in ${channelLabel(sent.slack)}.`;
}
