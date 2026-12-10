import { useState } from "react";
import { errorMessage, type Api, type Bootstrap, type MentionsScope, type SlackWorkspace } from "../api";
import { OrgOption } from "../orgs";
import { DEFAULT_REDIRECT, type SlackFields } from "../slack/SlackPanel";
import { SlackSettings } from "../slack/SlackSettings";
import { Switch } from "../Switch";
import { SaveBar, useSaveBar } from "./SaveBar";

export type AccountsSection = "github" | "slack";

interface Props {
  api: Api;
  boot: Bootstrap;
  /** After orgs are saved: the list re-syncs. */
  onOrgsSaved: (orgs: string[], personal: boolean) => Promise<void>;
  onMentionsChange: (scope: MentionsScope) => void;
  onWorkspacesChange?: (workspaces: SlackWorkspace[]) => void;
  /** Reruns setup at Connect GitHub: a new token, or the same one after SSO authorization. */
  onReconnectGithub?: () => void;
  /** After Disconnect GitHub removed the account: reload and reopen setup. */
  onGithubDisconnected?: () => Promise<void>;
  /**
   * Which half to show. Omit to show both (the old Accounts page).
   * Null keeps the draft mounted and shows nothing.
   */
  section?: AccountsSection | null;
}

export interface AccountsDraft {
  orgs: string[];
  personal: boolean;
  slack: SlackFields;
  mentions: MentionsScope;
}

export function accountsFromBoot(boot: Bootstrap): AccountsDraft {
  return {
    orgs: [...boot.tracked_orgs].sort(),
    personal: boot.include_personal,
    slack: { clientId: boot.slack_client_id, clientSecret: "", redirectUri: boot.slack_redirect_uri || DEFAULT_REDIRECT },
    mentions: boot.slack_mentions,
  };
}

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

/** GitHub and Slack share one draft and one save bar. */
export function AccountsSettings({ api, boot, onOrgsSaved, onMentionsChange, onWorkspacesChange, onReconnectGithub, onGithubDisconnected, section }: Props) {
  const [confirmDisconnect, setConfirmDisconnect] = useState(false);
  const [disconnecting, setDisconnecting] = useState(false);
  const [disconnectError, setDisconnectError] = useState<string | null>(null);
  const disconnect = async () => {
    setDisconnecting(true);
    setDisconnectError(null);
    try {
      await api.disconnectGithub();
      setConfirmDisconnect(false);
      await onGithubDisconnected?.();
    } catch (err) {
      setDisconnectError(errorMessage(err));
    } finally {
      setDisconnecting(false);
    }
  };
  const { draft, setDraft, bar } = useSaveBar(accountsFromBoot(boot), async (next, saved) => {
    if (!same(next.slack, saved.slack)) {
      await api.saveSlack(next.slack.clientId.trim(), next.slack.clientSecret, next.slack.redirectUri.trim());
    }
    if (next.mentions !== saved.mentions) {
      await api.saveSlackMentions(next.mentions);
      onMentionsChange(next.mentions);
    }
    if (next.orgs.join() !== saved.orgs.join() || next.personal !== saved.personal) {
      await api.saveOrgs(next.orgs, next.personal);
      await onOrgsSaved(next.orgs, next.personal);
    }
    return { ...next, slack: { ...next.slack, clientSecret: "" } };
  });
  const toggleOrg = (org: string) =>
    setDraft((current) => ({
      ...current,
      orgs: (current.orgs.includes(org) ? current.orgs.filter((item) => item !== org) : [...current.orgs, org]).sort(),
    }));

  if (section === null) {
    return null;
  }
  const github = section === undefined || section === "github";
  const slack = section === undefined || section === "slack";

  return (
    <div className="space-y-8">
      {github && (
        <>
      <section aria-labelledby="accounts-providers">
        <h2 id="accounts-providers" className="text-base font-semibold">
          Providers
        </h2>
        <p className="mt-2 text-sm text-slate-300">GitHub{boot.github_login ? ` · signed in as ${boot.github_login}` : ""} · Slack</p>
        {onReconnectGithub ? (
          <div className="mt-2 flex flex-wrap gap-2">
            <button type="button" className="rounded border border-slate-600 px-2.5 py-1 text-sm text-slate-200 hover:bg-slate-800" onClick={onReconnectGithub}>
              Reconnect GitHub
            </button>
            {boot.github_connected && !confirmDisconnect && (
              <button type="button" className="rounded border border-slate-600 px-2.5 py-1 text-sm text-rose-200 hover:bg-slate-800" onClick={() => setConfirmDisconnect(true)}>
                Disconnect GitHub
              </button>
            )}
          </div>
        ) : (
          <p className="mt-1 text-xs text-slate-500">To change the GitHub account, use Setup.</p>
        )}
        {onReconnectGithub && boot.github_connected && (
          <p className="mt-1 text-xs text-slate-500">
            To switch to another GitHub account in this profile, reconnect and pick it. It replaces {boot.github_login ?? "the current account"}, whose cached pull requests, notes and Slack request history are removed.
          </p>
        )}
        {confirmDisconnect && (
          <div role="alertdialog" aria-labelledby="disconnect-github-title" className="mt-3 rounded border border-rose-900 bg-rose-950/40 p-3 text-sm">
            <p id="disconnect-github-title" className="text-rose-100">
              Disconnect {boot.github_login ?? "GitHub"}?
            </p>
            <p className="mt-1 text-slate-300">
              This removes the stored token and this profile's cached pull requests, with their notes and Slack request history. gh itself is not signed out. Setup opens next so you can connect an account.
            </p>
            <div className="mt-2 flex gap-2">
              <button type="button" disabled={disconnecting} className="rounded bg-rose-700 px-2.5 py-1 text-white hover:bg-rose-600 disabled:opacity-60" onClick={() => void disconnect()}>
                {disconnecting ? "Disconnecting…" : "Disconnect"}
              </button>
              <button type="button" disabled={disconnecting} className="rounded border border-slate-600 px-2.5 py-1 text-slate-200 hover:bg-slate-800" onClick={() => setConfirmDisconnect(false)}>
                Cancel
              </button>
            </div>
          </div>
        )}
        {disconnectError && (
          <p role="alert" className="mt-2 text-sm text-rose-300">
            {disconnectError}
          </p>
        )}
      </section>
      <section aria-labelledby="accounts-orgs">
        <h2 id="accounts-orgs" className="text-base font-semibold">
          Tracked orgs
        </h2>
        <p className="mt-2 text-sm text-slate-400">
          Nothing is selected by default. The list stays empty until you pick at least one org or include personal repos.
        </p>
        <ul className="mt-4 space-y-2">
          {boot.org_choices.map((org) => (
            <li key={org}>
              <OrgOption
                org={org}
                checked={draft.orgs.includes(org)}
                needsSso={boot.orgs_needing_sso.includes(org)}
                onToggle={() => toggleOrg(org)}
                onOpen={(url) => void api.openExternal(url)}
              />
            </li>
          ))}
        </ul>
        <Switch className="mt-4" label="Include my personal repos" checked={draft.personal} onChange={(personal) => setDraft((current) => ({ ...current, personal }))}>
          Include my personal repos
        </Switch>
      </section>
        </>
      )}
      {slack && (
      <SlackSettings
        api={api}
        fields={draft.slack}
        onFieldsChange={(slack) => setDraft((current) => ({ ...current, slack }))}
        mentions={draft.mentions}
        onMentionsChange={(mentions) => setDraft((current) => ({ ...current, mentions }))}
        secretSaved={boot.slack_secret_saved}
        savedClientId={boot.slack_client_id}
        initialWorkspaces={boot.slack_workspaces}
        onWorkspacesChange={onWorkspacesChange}
      />
      )}
      <SaveBar {...bar} />
    </div>
  );
}
