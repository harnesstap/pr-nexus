import { useEffect, useState, type ReactNode } from "react";
import type { Api, DismissedReview, ListRow, RereviewSent, ReviewTarget, SlackIndicator, SlackPerson, SlackWorkspace } from "../api";
import { channelLabel, errorMessage } from "../api";
import type { Toast } from "../list/model";
import { Avatar } from "../detail/Avatar";
import { plainText } from "../textInput";
import { Mrkdwn } from "./mrkdwn";
import { TargetCombobox } from "./TargetCombobox";
import { PendingChecksNote, pendingChecksMessage } from "./pendingChecks";
import { loadTeamPlan, sendTeamMessages, teamMessages, teamSendLabel, type TeamMessage, type TeamPlan } from "./teamRereview";
import { defaultRereviewText, dismissedLabel, greetingName, isMemberTarget, personTarget, savedPerson, withTeam } from "./rereview";
import { targetWorkspaceName } from "./workspaces";

interface Props {
  api: Pick<Api, "searchSlackTargets" | "slackPeople" | "sendRereviewDm" | "forgetSlackPerson"> &
    Partial<Pick<Api, "reviewTeams" | "prDetail" | "reviewTargets" | "reviewPreview" | "bulkPreview" | "sendReview">>;
  row: ListRow;
  review: DismissedReview;
  workspaces: SlackWorkspace[];
  onClose: () => void;
  onSent: (sent: RereviewSent) => void;
  /** Called after the team option posted or bumped. The dismissed chip stays as it is. */
  onTeamSent?: (slack: SlackIndicator | null, toast: Toast) => void;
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
type Team =
  | { state: "off" }
  | { state: "loading" }
  | { state: "none"; hint: string }
  | { state: "ready"; plan: TeamPlan; messages: TeamMessage[]; warnings: string[] }
  | { state: "failed"; hint: string };

export function RereviewDialog({ api, row, review, workspaces, onClose, onSent, onTeamSent, onOpen }: Props) {
  /** "dm" (the reviewer, default) or "team" (§7.15). */
  const [who, setWho] = useState<"dm" | "team">("dm");
  const [team, setTeam] = useState<Team>({ state: "loading" });
  /** Running checks stopped the first team send. The next click sends anyway. */
  const [teamPending, setTeamPending] = useState<string | null>(null);
  const [teamUnconfirmed, setTeamUnconfirmed] = useState<string | null>(null);
  const teamSupported = Boolean(api.reviewTargets && api.reviewPreview && api.bulkPreview && api.sendReview && (api.reviewTeams || api.prDetail));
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

  useEffect(() => {
    if (!teamSupported) {
      return;
    }
    let live = true;
    const teamApi = api as Parameters<typeof loadTeamPlan>[0];
    loadTeamPlan(teamApi, row)
      .then(async (plan) => {
        if (plan.kind === "none") {
          return live && setTeam({ state: "none", hint: plan.hint });
        }
        const { messages, warnings } = await teamMessages(teamApi, row, plan);
        if (!live) {
          return;
        }
        setTeam(messages.length === 0 ? { state: "none", hint: "No mapped team channel for this PR. Use Request review to pick a channel." } : { state: "ready", plan, messages, warnings });
      })
      .catch((err) => live && setTeam({ state: "failed", hint: `Couldn't find the review team channel (${errorMessage(err)}).` }));
    return () => {
      live = false;
    };
  }, [api, row, teamSupported]);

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

  const sendTeam = async () => {
    if (team.state !== "ready" || teamUnconfirmed) {
      return;
    }
    setSending(true);
    setError(null);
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
        setError(sentBefore > 0 ? `${errorMessage(err)} ${sentBefore} message${sentBefore === 1 ? " was" : "s were"} sent before.` : errorMessage(err));
      }
      if (sentBefore > 0) {
        // Sent messages are not sent again on a retry.
        setTeam({ ...team, messages: shown.slice(sentBefore) });
      }
      setSending(false);
    }
  };

  const send = async () => {
    if (who === "team") {
      return sendTeam();
    }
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
        {teamSupported && (
          <div className="mt-4" data-testid="rereview-who">
            <div role="radiogroup" aria-label="Who to ask" className="flex flex-wrap gap-1.5">
              <WhoPill checked={who === "dm"} onPick={() => setWho("dm")}>
                Ask {greetingName(review)} (DM)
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
          ) : people === null ? (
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
        {who === "team" && teamPending && <PendingChecksNote message={teamPending} button={`${team.state === "ready" ? teamSendLabel(team.messages) : "Send"} anyway`} bump={team.state === "ready" && team.messages.every((message) => message.action === "bump")} />}
        {who === "team" && teamUnconfirmed && (
          <p className="mt-3 text-amber-300" role="status">
            {teamUnconfirmed}
          </p>
        )}
        {error && <p className="mt-3 text-rose-300">{error}</p>}
        <footer className="mt-5 flex justify-end gap-2">
          <button type="button" className="rounded px-3 py-1.5 text-slate-300 hover:bg-slate-800" onClick={onClose}>
            {teamUnconfirmed ? "Close" : "Cancel"}
          </button>
          <button
            type="button"
            className="rounded bg-violet-500 px-3 py-1.5 font-medium text-white disabled:opacity-40"
            disabled={
              sending ||
              (who === "team"
                ? team.state !== "ready" || teamUnconfirmed !== null || team.messages.some((message) => !message.signed_in)
                : !target || blocked !== null || !text.trim())
            }
            onClick={() => void send()}
          >
            {sending
              ? "Sending…"
              : who === "team"
                ? `${team.state === "ready" ? teamSendLabel(team.messages) : "Send request"}${teamPending ? " anyway" : ""}`
                : target && member
                  ? `Send DM to ${recipient}`
                  : "Send DM"}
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

/** The team option: each message with the channel and workspace it goes to, and its text (§7.15). */
function TeamPreview({ team, draft, onOpen }: { team: Team; draft: boolean; onOpen: (url: string) => void }) {
  if (team.state !== "ready") {
    return <p className="text-slate-400">{team.state === "loading" || team.state === "off" ? "Finding the review team channel…" : team.hint}</p>;
  }
  return (
    <div className="space-y-3" data-testid="rereview-team">
      {draft && <p className="text-xs text-amber-300">This PR is a draft. Sending marks it ready for review first.</p>}
      {team.messages.map((message, index) => (
        <div key={index} className="space-y-2">
          <p className="text-xs text-slate-400" data-testid="rereview-team-target">
            {message.action === "bump" ? "Bump in the existing thread" : "New message"} in{" "}
            <span className="text-slate-200">{[channelLabel(message.target), message.target.workspace_name].filter(Boolean).join(" · ")}</span>.
            {message.action === "bump" && message.permalink && (
              <>
                {" "}
                <button type="button" className="underline" onClick={() => onOpen(message.permalink!)}>
                  Open thread ↗
                </button>
              </>
            )}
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

/**
 * One choice of "Who to ask", drawn as the quick-filter pill: violet when
 * selected, neutral otherwise (§7.15).
 */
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
