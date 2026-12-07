import type { ReactNode } from "react";
import type { Api, Preferences } from "../api";
import { Switch } from "../Switch";
import { SaveBar, useSaveBar } from "./SaveBar";
import { notificationHint, type NotificationPermission } from "./notifications";
import { toMinutes } from "./tabs";
import { plainText } from "../textInput";
import { Tooltip } from "../Tooltip";

export type PreferencesSection = "requests" | "rules" | "schedule" | "notifications";

interface Props {
  api: Api;
  prefs: Preferences;
  /** Empty keeps the draft mounted without showing the form. */
  sections: readonly PreferencesSection[];
  permission: NotificationPermission;
  onRequestPermission: () => void;
  onSaved: (prefs: Preferences) => void;
}

const input = "mt-1 w-28 rounded border border-slate-700 bg-slate-900 px-2 py-1";

/** Requests, rules, schedule and notifications: one §7.12 draft and one save bar. */
export function PreferencesForm({ api, prefs, sections, permission, onRequestPermission, onSaved }: Props) {
  const { draft, setDraft, bar } = useSaveBar(prefs, async (next) => {
    const saved = await api.savePreferences(next);
    onSaved(saved);
    return saved;
  });

  function patch(next: Partial<Preferences>) {
    setDraft((current) => ({ ...current, ...next }));
  }

  if (sections.length === 0) {
    return null;
  }

  return (
    <form
      className="space-y-5"
      onSubmit={(event) => {
        event.preventDefault();
        bar.onSave();
      }}
    >
      {sections.includes("requests") && (
        <section id="settings-anchor-requests" className="scroll-mt-6 space-y-5">
          <h2 className="text-base font-semibold">Requests & bumps</h2>
          <Field label="Requester" help='Added in brackets after the PR in review requests, e.g. "Ada Acme". Never on reminders. Empty adds nothing.'>
            <input {...plainText}
              className="mt-1 w-full rounded border border-slate-700 bg-slate-900 px-2 py-1"
              value={draft.review_requester}
              onChange={(event) => patch({ review_requester: event.target.value })}
            />
          </Field>
          <Field label="Hours before a bump is due" help="After the last Slack request or bump, if nobody has reviewed since. The Bumps due queue uses this. 1 to 336. Nothing is sent on its own.">
            <input
              {...plainText}
              className={input}
              type="number"
              min={1}
              max={336}
              aria-label="Hours before a bump is due"
              value={draft.bump_due_hours}
              onChange={(event) => patch({ bump_due_hours: Number(event.target.value) })}
            />
          </Field>
          <Check
            label="Skip weekends"
            help="Saturday and Sunday (UTC) do not count. With 48 hours, a Friday request is not due on Monday morning. Turn off to count every hour."
            checked={draft.bump_due_working_days}
            onChange={(on) => patch({ bump_due_working_days: on })}
          />
          <Field
            label="Review now after (hours)"
            help="To review shows Review now after a review has waited this long. The same wait drives the Waiting chip and Request review when there is no Slack request. 1 to 336. Default 48. The Bumps due queue has its own hours."
          >
            <input {...plainText}
              aria-label="Review now after (hours)"
              className={input}
              type="number"
              min={1}
              max={336}
              value={draft.review_sla_hours}
              onChange={(event) => patch({ review_sla_hours: Number(event.target.value) })}
            />
          </Field>
          <Check
            label="Count only weekdays"
            help="Saturday and Sunday do not count toward the review wait."
            checked={draft.review_sla_working_days}
            onChange={(on) => patch({ review_sla_working_days: on })}
          />
          <Field
            label="Turn amber when this many hours remain"
            help="The request age stays neutral until this much of the review wait is left, then turns amber. It turns red after Review now after. 1 to 336. Default 12."
          >
            <input
              {...plainText}
              aria-label="Turn amber when this many hours remain"
              className={input}
              type="number"
              min={1}
              max={336}
              value={draft.review_request_warn_hours}
              onChange={(event) => patch({ review_request_warn_hours: Number(event.target.value) })}
            />
          </Field>
          <Field label="Open PR limit" help="Optional. My PRs shows a hint when you have more open pull requests than this. Leave empty for no limit.">
            <input {...plainText}
              aria-label="Open PR limit"
              className={input}
              type="number"
              min={1}
              max={500}
              value={draft.my_prs_wip_limit ?? ""}
              onChange={(event) => patch({ my_prs_wip_limit: event.target.value === "" ? null : Number(event.target.value) })}
            />
          </Field>
          <Field label="Minimum hours between bumps" help="A PR bumped more recently is skipped, with a warning in the preview.">
            <input {...plainText}
              className={input}
              type="number"
              min={1}
              max={168}
              value={draft.min_bump_interval_hours}
              onChange={(event) => patch({ min_bump_interval_hours: Number(event.target.value) })}
            />
          </Field>
          <Field label="Threads per bulk bump" help="Above this many threads in one channel, a bulk bump becomes one reminder message.">
            <input {...plainText}
              className={input}
              type="number"
              min={1}
              max={20}
              value={draft.bulk_bump_max_threads}
              onChange={(event) => patch({ bulk_bump_max_threads: Number(event.target.value) })}
            />
          </Field>
          <Check
            label="Also post bumps to the channel"
            help="A bump is always a reply in the request's thread. With this on, Slack also shows it in the channel so reviewers who left the thread see it."
            checked={draft.bump_broadcast}
            onChange={(on) => patch({ bump_broadcast: on })}
          />
          <Check
            label="Count blocked PRs that only need a review as ready"
            help="A PR blocked only by a missing approval shows as Ready to review instead of Blocked."
            checked={draft.blocked_review_required_is_ready}
            onChange={(on) => patch({ blocked_review_required_is_ready: on })}
          />
        </section>
      )}
      {sections.includes("rules") && (
        <section id="settings-anchor-rules" className="scroll-mt-6 space-y-5">
          <h2 className="text-base font-semibold">Rules</h2>
          <Field label="Ticket key pattern" help="Regular expression for ticket keys in branch names and titles, used by project rules. Empty restores the default.">
            <input {...plainText}
              className="mt-1 w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-sm"
              value={draft.ticket_key_regex}
              onChange={(event) => patch({ ticket_key_regex: event.target.value })}
            />
          </Field>
          <Field
            label="Extra bot logins"
            help="GitHub Bot accounts and logins ending in [bot] already count as bots. Add other logins here, one per line, when a bot posts as a normal user."
          >
            <textarea
              {...plainText}
              aria-label="Extra bot logins"
              rows={3}
              className="mt-1 w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-sm"
              placeholder={"review-helper\nci-helper"}
              value={draft.bot_logins.join("\n")}
              onChange={(event) => {
                const lines = event.target.value.split("\n").map((line) => line.trim());
                patch({ bot_logins: lines });
              }}
            />
          </Field>
          <Field label="JIRA base URL" help="Your JIRA site, like https://acme-labs.atlassian.net. With it set, a bare key such as ACME-123 on a project links to its ticket. Empty turns bare keys into plain text.">
            <input {...plainText}
              aria-label="JIRA base URL"
              type="url"
              className="mt-1 w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-sm"
              placeholder="https://acme-labs.atlassian.net"
              value={draft.jira_base_url}
              onChange={(event) => patch({ jira_base_url: event.target.value })}
            />
          </Field>
        </section>
      )}
      {sections.includes("schedule") && (
        <section id="settings-anchor-schedule" className="scroll-mt-6 space-y-5">
          <h2 className="text-base font-semibold">Schedule</h2>
          <div>
            <Tooltip
              label="Live updates"
              detail="Watch your GitHub notifications and refresh only the PRs they mention, about once a minute. Unchanged checks cost nothing against the rate limit. Notifications are never marked as read."
              align="start"
            >
              <Switch label="Live updates" className="text-sm" checked={draft.live_updates} onChange={(on) => patch({ live_updates: on })}>
                Live updates
              </Switch>
            </Tooltip>
            <p className="mt-1 text-xs text-slate-500">
              Near-real-time refresh between syncs. Needs a classic token or the GitHub CLI; other tokens fall back to the periodic sync.
            </p>
          </div>
          <Field label="Sync every (minutes, window focused)" help="1 to 60 minutes.">
            <input {...plainText}
              className={input}
              type="number"
              required
              min={1}
              max={60}
              value={toMinutes(draft.focused_interval_s)}
              onChange={(event) => patch({ focused_interval_s: Number(event.target.value) * 60 })}
            />
          </Field>
          <Field label="Sync every (minutes, in the background)" help="1 minute to 24 hours.">
            <input {...plainText}
              className={input}
              type="number"
              required
              min={1}
              max={1440}
              value={toMinutes(draft.unfocused_interval_s)}
              onChange={(event) => patch({ unfocused_interval_s: Number(event.target.value) * 60 })}
            />
          </Field>
          <Field label="Keep closed PRs (days)" help="Merged and closed PRs leave the open list at the next sync. Filters → Archived and closed still shows them this long. 0 drops them right away.">
            <input {...plainText}
              className={input}
              type="number"
              min={0}
              max={90}
              value={draft.keep_closed_days}
              onChange={(event) => patch({ keep_closed_days: Number(event.target.value) })}
            />
          </Field>
        </section>
      )}
      {sections.includes("notifications") && (
        <section id="settings-anchor-notifications" className="scroll-mt-6 space-y-3">
          <h2 className="text-base font-semibold">Notifications</h2>
            <Check
              label="Desktop notifications"
              help="While PR Nexus is open, including when the window is closed. The first sync after launch stays quiet."
              checked={draft.notify_enabled}
              onChange={(on) => {
                patch({ notify_enabled: on });
                if (on) {
                  onRequestPermission();
                }
              }}
            />
            <Check
              label="Review requests"
              help="Someone asks you to review a pull request."
              checked={draft.notify_review_requested}
              disabled={!draft.notify_enabled}
              onChange={(on) => patch({ notify_review_requested: on })}
            />
            <Check
              label="CI failed"
              help="Checks on your pull request turn red."
              checked={draft.notify_ci_red}
              disabled={!draft.notify_enabled}
              onChange={(on) => patch({ notify_ci_red: on })}
            />
            <Check
              label="Approved"
              help="Your pull request is approved."
              checked={draft.notify_approved}
              disabled={!draft.notify_enabled}
              onChange={(on) => patch({ notify_approved: on })}
            />
            <Check
              label="Changes requested"
              help="A reviewer asks for changes on your pull request."
              checked={draft.notify_changes_requested}
              disabled={!draft.notify_enabled}
              onChange={(on) => patch({ notify_changes_requested: on })}
            />
            <Check
              label="New comments"
              help="A new review thread on a pull request you wrote or were asked to review. Off until you turn it on."
              checked={draft.notify_comment}
              disabled={!draft.notify_enabled}
              onChange={(on) => patch({ notify_comment: on })}
            />
            {notificationHint(permission) && <p className="text-xs text-slate-500">{notificationHint(permission)}</p>}
        </section>
      )}
      <SaveBar {...bar} submit />
    </form>
  );
}

function Field({ label, help, children }: { label: string; help: string; children: ReactNode }) {
  return (
    <label className="block text-sm">
      {label}
      <span className="mt-0.5 block text-xs text-slate-500">{help}</span>
      {children}
    </label>
  );
}

function Check({
  label,
  help,
  checked,
  disabled = false,
  onChange,
}: {
  label: string;
  help: string;
  checked: boolean;
  disabled?: boolean;
  onChange: (on: boolean) => void;
}) {
  return (
    <div>
      <Switch label={label} className="text-sm" checked={checked} disabled={disabled} onChange={onChange}>
        {label}
      </Switch>
      <p className="mt-1 text-xs text-slate-500">{help}</p>
    </div>
  );
}
