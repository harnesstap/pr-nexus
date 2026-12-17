import { useEffect, useState, type ReactNode } from "react";
import type { Api, DismissedReview, ListRow, ReviewTarget, SlackIndicator, SlackPerson, SlackWorkspace } from "../api";
import { channelLabel, errorMessage } from "../api";
import type { Toast } from "../list/model";
import { Avatar } from "../detail/Avatar";
import { plainText } from "../textInput";
import { Mrkdwn } from "./mrkdwn";
import { TargetCombobox } from "./TargetCombobox";
import { PendingChecksNote, pendingChecksMessage } from "./pendingChecks";
import { loadTeamPlan, sendTeamMessages, teamMessages, teamSendLabel, type TeamMessage, type TeamPlan } from "./teamRereview";
import { defaultBulkRereviewText, isMemberTarget, personTarget, savedPerson, withTeam } from "./rereview";
import { targetWorkspaceName } from "./workspaces";

export type BulkRereviewApi = Pick<Api, "searchSlackTargets" | "slackPeople" | "sendRereviewDm" | "forgetSlackPerson"> &
  Partial<Pick<Api, "reviewTeams" | "prDetail" | "reviewTargets" | "reviewPreview" | "bulkPreview" | "sendReview">>;

interface Props {
  api: BulkRereviewApi;
  row: ListRow;
  /** Every dismissed reviewer on the pull request (two or more). */
  reviews: DismissedReview[];
  workspaces: SlackWorkspace[];
  onClose: () => void;
  /** Some DMs went out (all or part). The host reloads the list. */
  onChanged: () => void;
  /** Every checked reviewer got their DM. */
  onSent: (toast: Toast) => void;
  onTeamSent?: (slack: SlackIndicator | null, toast: Toast) => void;
  onOpen: (url: string) => void;
}

type Matches = { state: "searching" } | { state: "done"; targets: ReviewTarget[] };

interface Entry {
  review: DismissedReview;
  checked: boolean;
  /** Saved matches, newest first; null while loading. */
  people: SlackPerson[] | null;
  target: ReviewTarget | null;
  matches: Matches | null;
  /** The combobox is open to change the Slack person. */
  changing: boolean;
  status: "idle" | "sent" | "failed";
  error: string | null;
}

type Team =
  | { state: "loading" }
  | { state: "none"; hint: string }
  | { state: "ready"; plan: TeamPlan; messages: TeamMessage[]; warnings: string[] }
  | { state: "failed"; hint: string };

function displayName(review: DismissedReview): string {
  return review.name ?? review.login;
}

function recipientName(target: ReviewTarget): string {
  return (target.channel_name || target.channel_id).replace(/^@/, "");
}

/** A checked reviewer is ready when their Slack person is a member in a known workspace. */
function matched(entry: Entry): boolean {
  return Boolean(entry.target && isMemberTarget(entry.target) && entry.target.team_id);
}

/**
 * "Ask N reviewers to re-review" (§7.15): one Slack DM per checked dismissed
 * reviewer, or the review team. Reviewers already asked since the dismissal
 * start unchecked. Each DM is the existing single re-review send, so it is
 * recorded the same way and the chip turns to "Re-review requested".
 */
export function BulkRereviewDialog({ api, row, reviews, workspaces, onClose, onChanged, onSent, onTeamSent, onOpen }: Props) {
  const [who, setWho] = useState<"dm" | "team">("dm");
  const anyPending = reviews.some((review) => !review.asked_at);
  const [entries, setEntries] = useState<Entry[]>(() =>
    reviews.map((review) => ({ review, checked: !anyPending || !review.asked_at, people: null, target: null, matches: null, changing: false, status: "idle", error: null })),
  );
  const [text, setText] = useState(() => defaultBulkRereviewText(reviews, row));
  const [sending, setSending] = useState(false);
  const [summary, setSummary] = useState<string | null>(null);
  const [team, setTeam] = useState<Team>({ state: "loading" });
  const [teamPending, setTeamPending] = useState<string | null>(null);
  const [teamUnconfirmed, setTeamUnconfirmed] = useState<string | null>(null);
  const teamSupported = Boolean(api.reviewTargets && api.reviewPreview && api.bulkPreview && api.sendReview && (api.reviewTeams || api.prDetail));

  const update = (login: string, patch: Partial<Entry> | ((entry: Entry) => Partial<Entry>)) =>
    setEntries((current) => current.map((entry) => (entry.review.login === login ? { ...entry, ...(typeof patch === "function" ? patch(entry) : patch) } : entry)));

  const search = (review: DismissedReview) => {
    const term = (review.name ?? review.login).trim();
    update(review.login, { matches: { state: "searching" } });
    api
      .searchSlackTargets(`@${term}`)
      .then((hits) => update(review.login, { matches: { state: "done", targets: hits.filter((hit) => hit.kind === "member").map((hit) => withTeam(hit.target, workspaces)) } }))
      .catch(() => update(review.login, { matches: { state: "done", targets: [] } }));
  };

  useEffect(() => {
    let live = true;
    for (const review of reviews) {
      api
        .slackPeople(review.login)
        .then((found) => {
          if (!live) return;
          const saved = savedPerson(found, workspaces);
          update(review.login, { people: found, target: saved ? personTarget(saved, workspaces) : null });
          if (!saved) {
            search(review);
          }
        })
        .catch(() => {
          if (live) update(review.login, { people: [], matches: { state: "done", targets: [] } });
        });
    }
    return () => {
      live = false;
    };
    // Loaded once per dialog: the host keys it by pull request.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (!teamSupported) return;
    let live = true;
    const teamApi = api as Parameters<typeof loadTeamPlan>[0];
    loadTeamPlan(teamApi, row)
      .then(async (plan) => {
        if (plan.kind === "none") {
          return live && setTeam({ state: "none", hint: plan.hint });
        }
        const { messages, warnings } = await teamMessages(teamApi, row, plan);
        if (!live) return;
        setTeam(messages.length === 0 ? { state: "none", hint: "No mapped team channel for this PR. Use Request review to pick a channel." } : { state: "ready", plan, messages, warnings });
      })
      .catch((err) => live && setTeam({ state: "failed", hint: `Couldn't find the review team channel (${errorMessage(err)}).` }));
    return () => {
      live = false;
    };
  }, [api, row, teamSupported]);

  const pending = entries.filter((entry) => entry.checked && entry.status !== "sent");
  const unmatched = pending.filter((entry) => !matched(entry));
  const ready = pending.filter(matched);
  const dmHint =
    pending.length === 0
      ? "Check at least one reviewer."
      : unmatched.length > 0
        ? `Pick a Slack match for ${unmatched.map((entry) => displayName(entry.review)).join(", ")}, or uncheck ${unmatched.length === 1 ? "them" : "those reviewers"}.`
        : null;

  const sendDms = async () => {
    if (dmHint || !text.trim()) return;
    setSending(true);
    setSummary(null);
    const sentNames: string[] = [];
    const failedNames: string[] = [];
    for (const entry of ready) {
      try {
        await api.sendRereviewDm(row.id, entry.review.login, entry.target!, text);
        sentNames.push(displayName(entry.review));
        update(entry.review.login, { status: "sent", error: null });
      } catch (err) {
        failedNames.push(displayName(entry.review));
        update(entry.review.login, { status: "failed", error: errorMessage(err) });
      }
    }
    setSending(false);
    if (sentNames.length > 0) {
      onChanged();
    }
    if (failedNames.length === 0) {
      onSent({ text: `Asked ${sentNames.join(", ")} to re-review in Slack DMs.` });
      return;
    }
    setSummary(
      sentNames.length > 0
        ? `Sent ${sentNames.length} of ${sentNames.length + failedNames.length} DMs: ${sentNames.join(", ")} asked. Failed: ${failedNames.join(", ")}. Send again to retry only the failed ones.`
        : `No DM was sent. Failed: ${failedNames.join(", ")}.`,
    );
  };

  const sendTeam = async () => {
    if (team.state !== "ready" || teamUnconfirmed) return;
    setSending(true);
    setSummary(null);
    const shown = team.messages;
    try {
      const { last } = await sendTeamMessages(api as Parameters<typeof sendTeamMessages>[0], row, shown, teamPending !== null);
      const bumps = shown.every((message) => message.action === "bump");
      const where = shown.map((message) => [channelLabel(message.target), message.target.workspace_name].filter(Boolean).join(" · ")).join(", ");
      onTeamSent?.(last, { text: `${bumps ? "Bumped the review team" : "Asked the review team to re-review"} in ${where}`, link: last?.permalink ?? null });
    } catch (err) {
      const stopped = pendingChecksMessage(err);
      const sentBefore = (err as { sentBefore?: number }).sentBefore ?? 0;
      if (err && typeof err === "object" && (err as { kind?: unknown }).kind === "sent_unconfirmed") {
        setTeamUnconfirmed(errorMessage(err));
      } else if (stopped !== null && sentBefore === 0) {
        setTeamPending(stopped);
      } else {
        setSummary(sentBefore > 0 ? `${errorMessage(err)} ${sentBefore} message${sentBefore === 1 ? " was" : "s were"} sent before.` : errorMessage(err));
      }
      if (sentBefore > 0) {
        setTeam({ ...team, messages: shown.slice(sentBefore) });
      }
      setSending(false);
    }
  };

  const forget = async (entry: Entry) => {
    const saved = entry.people?.find((person) => person.member_id === entry.target?.channel_id && person.team_id === entry.target?.team_id);
    try {
      if (saved) {
        await api.forgetSlackPerson(saved.github_login, saved.team_id);
      }
      update(entry.review.login, (current) => ({ people: (current.people ?? []).filter((person) => person !== saved), target: null, changing: false }));
      search(entry.review);
    } catch (err) {
      update(entry.review.login, { error: errorMessage(err) });
    }
  };

  const choose = (entry: Entry, next: ReviewTarget) => update(entry.review.login, { target: withTeam(next, workspaces), changing: false, status: entry.status === "failed" ? "idle" : entry.status, error: null });

  const dmLabel = ready.length === 1 && unmatched.length === 0 ? `Send DM to ${recipientName(ready[0].target!)}` : `Send ${ready.length || pending.length} DMs`;
  const anySent = entries.some((entry) => entry.status === "sent");

  return (
    <div className="fixed inset-0 z-40 flex items-start justify-center overflow-auto bg-black/50 p-8" onMouseDown={(event) => event.target === event.currentTarget && onClose()}>
      <div role="dialog" aria-modal="true" aria-labelledby="bulk-rereview-title" className="w-full max-w-2xl rounded-lg border border-slate-700 bg-slate-900 p-5 text-sm text-slate-200 shadow-xl">
        <h2 id="bulk-rereview-title" className="text-base font-semibold">
          Ask {reviews.length} reviewers to re-review
        </h2>
        <p className="truncate text-xs text-slate-500">
          #{row.number} {row.title} · {row.repo}
        </p>
        {teamSupported && (
          <div className="mt-4" data-testid="rereview-who">
            <div role="radiogroup" aria-label="Who to ask" className="flex flex-wrap gap-1.5">
              <WhoPill checked={who === "dm"} onPick={() => setWho("dm")}>
                Ask {reviews.length} reviewers (DM)
              </WhoPill>
              <WhoPill checked={who === "team"} disabled={team.state !== "ready"} onPick={() => setWho("team")}>
                Ask the review team
              </WhoPill>
            </div>
            {(team.state === "none" || team.state === "failed") && <p className="mt-1 text-xs text-slate-400">{team.hint}</p>}
          </div>
        )}
        <div className="mt-4 space-y-3">
          {who === "team" ? (
            <TeamPreview team={team} draft={row.is_draft} onOpen={onOpen} />
          ) : (
            <>
              <ul className="divide-y divide-slate-800 rounded-md border border-slate-800" aria-label="Reviewers" data-testid="bulk-rereview-reviewers">
                {entries.map((entry) => {
                  const review = entry.review;
                  const name = displayName(review);
                  const saved = entry.target ? entry.people?.find((person) => person.member_id === entry.target?.channel_id && person.team_id === entry.target?.team_id) : undefined;
                  const showPicker = entry.checked && entry.status !== "sent" && (entry.changing || (!entry.target && entry.people !== null));
                  return (
                    <li key={review.login} className="px-3 py-2" data-testid={`bulk-rereview-${review.login}`}>
                      <div className="flex items-center gap-2">
                        <input
                          type="checkbox"
                          aria-label={`Ask ${name}`}
                          checked={entry.status === "sent" || entry.checked}
                          disabled={entry.status === "sent" || sending}
                          onChange={(event) => update(review.login, { checked: event.target.checked })}
                          className="h-3.5 w-3.5 accent-violet-500"
                        />
                        <Avatar person={{ kind: "user", login: review.login, name: review.name, avatar_url: review.avatar_url }} size={18} />
                        <span className={`min-w-0 truncate ${entry.checked ? "text-slate-100" : "text-slate-500"}`}>
                          {name} <span className="text-xs text-slate-500">@{review.login}</span>
                        </span>
                        {review.asked_at && entry.status !== "sent" && <span className="shrink-0 rounded-full bg-sky-500/15 px-1.5 text-[11px] leading-4 text-sky-200">Already asked</span>}
                        <span className="ml-auto flex min-w-0 shrink items-center gap-1.5 text-xs text-slate-400">
                          {entry.status === "sent" ? (
                            <span className="text-teal-300">Sent ✓</span>
                          ) : entry.people === null ? (
                            <span>Finding on Slack…</span>
                          ) : entry.target ? (
                            <>
                              <span className="truncate">
                                → <span className="text-slate-200">{recipientName(entry.target)}</span> · {targetWorkspaceName(entry.target)}
                              </span>
                              <button type="button" className="underline" aria-label={`Change Slack person for ${name}`} onClick={() => update(review.login, { changing: !entry.changing })}>
                                Change
                              </button>
                              {saved && (
                                <button type="button" className="underline" aria-label={`Forget Slack match for ${name}`} onClick={() => void forget(entry)}>
                                  Forget
                                </button>
                              )}
                            </>
                          ) : (
                            <span className="text-amber-300">No Slack match yet</span>
                          )}
                        </span>
                      </div>
                      {entry.status === "failed" && entry.error && <p className="mt-1 pl-6 text-xs text-rose-300">Not sent: {entry.error}</p>}
                      {showPicker && (
                        <div className="mt-2 space-y-1.5 pl-6">
                          {!entry.target && entry.matches?.state === "searching" && <p className="text-xs text-slate-400">Searching Slack for {name}…</p>}
                          {!entry.target && entry.matches?.state === "done" && (
                            <>
                              <p className="text-xs text-slate-400">
                                {entry.matches.targets.length === 0 ? `No Slack member matches ${name}. Search below.` : "Matched by GitHub name. Pick the right person."}
                              </p>
                              {entry.matches.targets.length > 0 && (
                                <ul className="flex flex-wrap gap-1.5" aria-label={`Slack matches for ${name}`}>
                                  {entry.matches.targets.map((hit) => (
                                    <li key={`${hit.team_id ?? hit.workspace}:${hit.channel_id}`}>
                                      <button type="button" className="rounded-full border border-slate-700 px-2.5 py-0.5 text-xs hover:bg-slate-800" onClick={() => choose(entry, hit)}>
                                        {hit.channel_name} · {targetWorkspaceName(hit)}
                                      </button>
                                    </li>
                                  ))}
                                </ul>
                              )}
                            </>
                          )}
                          {(entry.changing || (entry.matches?.state === "done" && entry.matches.targets.length === 0)) && (
                            <TargetCombobox api={api} workspaces={workspaces} suggestions={[]} value={entry.target} onSelect={(next) => choose(entry, next)} label={`Slack person for ${name}`} />
                          )}
                        </div>
                      )}
                    </li>
                  );
                })}
              </ul>
              <label className="block text-xs text-slate-400">
                Message (sent to each checked reviewer)
                <textarea
                  {...plainText}
                  aria-label="Message"
                  rows={3}
                  value={text}
                  onChange={(event) => setText(event.target.value)}
                  className="mt-1 block w-full resize-y rounded-md border border-slate-700 bg-slate-950 px-2 py-1.5 text-sm text-slate-100 focus:border-violet-500 focus:outline-none"
                />
              </label>
              <div className="rounded border border-slate-800 bg-slate-950 p-3">
                <Mrkdwn label="Message preview" text={text} onOpen={onOpen} />
              </div>
              {dmHint && pending.length > 0 && <p className="text-xs text-amber-300">{dmHint}</p>}
            </>
          )}
        </div>
        {who === "team" && teamPending && <PendingChecksNote message={teamPending} button={`${team.state === "ready" ? teamSendLabel(team.messages) : "Send"} anyway`} bump={team.state === "ready" && team.messages.every((message) => message.action === "bump")} />}
        {who === "team" && teamUnconfirmed && (
          <p className="mt-3 text-amber-300" role="status">
            {teamUnconfirmed}
          </p>
        )}
        {summary && (
          <p className="mt-3 text-amber-300" role="status" data-testid="bulk-rereview-summary">
            {summary}
          </p>
        )}
        <footer className="mt-5 flex justify-end gap-2">
          <button type="button" className="rounded px-3 py-1.5 text-slate-300 hover:bg-slate-800" onClick={onClose}>
            {teamUnconfirmed || anySent ? "Close" : "Cancel"}
          </button>
          <button
            type="button"
            className="rounded bg-violet-500 px-3 py-1.5 font-medium text-white disabled:opacity-40"
            disabled={
              sending ||
              (who === "team" ? team.state !== "ready" || teamUnconfirmed !== null || team.messages.some((message) => !message.signed_in) : dmHint !== null || !text.trim())
            }
            onClick={() => void (who === "team" ? sendTeam() : sendDms())}
          >
            {sending
              ? "Sending…"
              : who === "team"
                ? `${team.state === "ready" ? teamSendLabel(team.messages) : "Send request"}${teamPending ? " anyway" : ""}`
                : dmLabel}
          </button>
        </footer>
      </div>
    </div>
  );
}

type TeamState = Team;

/** The team option: each message with the channel and workspace it goes to, and its text (§7.15). */
function TeamPreview({ team, draft, onOpen }: { team: TeamState; draft: boolean; onOpen: (url: string) => void }) {
  if (team.state !== "ready") {
    return <p className="text-slate-400">{team.state === "loading" ? "Finding the review team channel…" : team.hint}</p>;
  }
  return (
    <div className="space-y-3" data-testid="rereview-team">
      {draft && <p className="text-xs text-amber-300">This PR is a draft. Sending marks it ready for review first.</p>}
      {team.messages.map((message, index) => (
        <div key={index} className="space-y-2">
          <p className="text-xs text-slate-400" data-testid="rereview-team-target">
            {message.action === "bump" ? "Bump in the existing thread" : "New message"} in{" "}
            <span className="text-slate-200">{[channelLabel(message.target), message.target.workspace_name].filter(Boolean).join(" · ")}</span>.
          </p>
          <div className="rounded border border-slate-800 bg-slate-950 p-3">
            <Mrkdwn label="Message preview" text={message.text} onOpen={onOpen} />
          </div>
          {!message.signed_in && <p className="text-xs text-amber-300">Sign in to {message.target.workspace} in Settings → Slack before sending.</p>}
        </div>
      ))}
      {team.warnings.map((warning) => (
        <p key={warning} className="text-xs text-amber-300">
          {warning}
        </p>
      ))}
    </div>
  );
}

function WhoPill({ checked, disabled = false, onPick, children }: { checked: boolean; disabled?: boolean; onPick: () => void; children: ReactNode }) {
  return (
    <button
      type="button"
      role="radio"
      aria-checked={checked}
      disabled={disabled}
      onClick={onPick}
      className={`inline-flex h-7 shrink-0 items-center whitespace-nowrap rounded-full border px-3 text-xs transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-violet-400 disabled:cursor-not-allowed disabled:opacity-50 ${
        checked ? "border-violet-500/60 bg-violet-500/25 font-medium text-violet-100" : "border-slate-700 bg-transparent text-slate-300 enabled:hover:border-slate-500 enabled:hover:text-white"
      }`}
    >
      {children}
    </button>
  );
}
