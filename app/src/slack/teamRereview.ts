import type { Api, BulkPreview, ListRow, OwnerGroup, ReviewTarget, SlackIndicator, TargetChoice } from "../api";
import { isSendable } from "../api";
import { needsGroupSends, groupOnCard } from "./OwnerGroups";
import { firstSendableChoice, pendingOwnerTeams, rankTargetChoices, suggestionTeams } from "./pendingOwners";

/** Where "Ask the review team" posts, as the existing review request path would (§7.15). */
export type TeamPlan =
  | { kind: "none"; hint: string }
  | { kind: "single"; choice: TargetChoice; teams: string[]; target: ReviewTarget }
  | { kind: "groups"; preview: BulkPreview };

/** One message the team option sends: its channel (as previewed), action and text. */
export interface TeamMessage {
  target: ReviewTarget;
  action: "request" | "bump" | "remind";
  text: string;
  permalink: string | null;
  teams: string[];
  signed_in: boolean;
}

type TeamApi = Pick<Api, "reviewTargets" | "reviewPreview" | "bulkPreview" | "sendReview"> & Partial<Pick<Api, "reviewTeams" | "prDetail">>;

const NO_CHANNEL = "No mapped team channel for this PR. Use Request review to pick a channel.";

/** A direct message or a member: never a team channel (a re-review DM is stored as a request there). */
export function isDirectTarget(target: { channel_id: string }): boolean {
  return /^[DUW]/.test(target.channel_id.trim());
}

function sendableChannel(choice: TargetChoice): boolean {
  return choice.source !== "unresolved" && isSendable(choice.target) && !isDirectTarget(choice.target);
}

/**
 * The channel the review request dialog would open on. An open request in a
 * channel still mapped to the teams (or a channel request with no mapping)
 * comes first, so the team option bumps its thread. A `previous` thread, left
 * behind by a remap, is never picked, as in the review request dialog.
 */
export function teamChoice(choices: TargetChoice[], teams: string[], evidence: { approved_teams?: string[]; requested_teams?: string[]; owner_groups?: OwnerGroup[] }): TargetChoice | undefined {
  const open = choices.find((choice) => choice.source === "request" && sendableChannel(choice));
  if (open) {
    return open;
  }
  const mapped = rankTargetChoices(choices.filter((choice) => choice.source !== "previous" && !isDirectTarget(choice.target)), pendingOwnerTeams(teams, evidence));
  return firstSendableChoice(mapped, teams, evidence);
}

async function ownersOf(api: TeamApi, prId: number) {
  if (api.reviewTeams) {
    const stored = await api.reviewTeams(prId);
    const teams = suggestionTeams({ mandatory_teams: stored.teams, candidate_teams: [], approved_teams: [], requested_teams: [], owner_groups: stored.owner_groups });
    return { teams, groups: stored.owner_groups, approved_teams: [] as string[], requested_teams: [] as string[] };
  }
  const detail = await api.prDetail!(prId);
  return { teams: suggestionTeams(detail), groups: detail.owner_groups, approved_teams: detail.approved_teams ?? [], requested_teams: detail.requested_teams ?? [] };
}

function groupBody(prId: number) {
  return { pr_ids: [prId], target: null, single_top_level: [], group_choices: [], group_channels: [], skipped_groups: [] };
}

/** Plans the team option from stored owners, then live channel names. Read-only. */
export async function loadTeamPlan(api: TeamApi, row: ListRow): Promise<TeamPlan> {
  const owners = await ownersOf(api, row.id);
  if (needsGroupSends(owners.groups)) {
    let preview = await api.bulkPreview({ ...groupBody(row.id), cached_names: true });
    if (preview.names_pending) {
      preview = await api.bulkPreview({ ...groupBody(row.id), cached_names: false }).catch(() => preview);
    }
    const cards = preview.cards.filter((card) => isSendable(card.target) && !isDirectTarget(card.target));
    return cards.length === 0 ? { kind: "none", hint: NO_CHANNEL } : { kind: "groups", preview: { ...preview, cards } };
  }
  const choices = await api.reviewTargets(row.id, owners.teams, false);
  const choice = teamChoice(choices, owners.teams, owners);
  if (!choice) {
    return { kind: "none", hint: NO_CHANNEL };
  }
  return { kind: "single", choice, teams: owners.teams, target: choice.target };
}

/** The messages a plan sends, each with the channel its preview shows. */
export async function teamMessages(api: TeamApi, row: ListRow, plan: TeamPlan): Promise<{ messages: TeamMessage[]; warnings: string[] }> {
  if (plan.kind === "single") {
    const preview = await api.reviewPreview(row.id, plan.target, false);
    return { messages: [{ target: preview.target, action: preview.action, text: preview.text, permalink: preview.permalink, teams: plan.choice.teams.length ? plan.choice.teams : plan.teams, signed_in: preview.signed_in }], warnings: preview.warnings };
  }
  if (plan.kind === "groups") {
    const groups = plan.preview.groups ?? [];
    return {
      messages: plan.preview.cards.flatMap((card) =>
        card.messages.map((message) => ({
          target: card.target,
          action: message.action,
          text: message.text,
          permalink: message.permalink,
          teams: groups.filter((group) => groupOnCard(group, card.target) && group.selected).map((group) => group.selected as string),
          signed_in: card.signed_in,
        })),
      ),
      warnings: plan.preview.cards.flatMap((card) => card.warnings),
    };
  }
  return { messages: [], warnings: [] };
}

/**
 * Sends the previewed messages through the existing review request command,
 * one per message, to the channel that message's preview shows. Stops at the
 * first failure; messages already sent are not sent again on a retry.
 */
export async function sendTeamMessages(api: TeamApi, row: ListRow, messages: TeamMessage[], allowPending: boolean): Promise<{ last: SlackIndicator | null; sent: number }> {
  let last: SlackIndicator | null = null;
  let sent = 0;
  for (const message of messages) {
    try {
      last = await api.sendReview(row.id, message.target, message.teams, "", message.action, row.is_draft, allowPending);
      sent += 1;
    } catch (err) {
      if (err && typeof err === "object") {
        throw Object.assign(err, { sentBefore: sent });
      }
      throw Object.assign(new Error(String(err)), { sentBefore: sent });
    }
  }
  return { last, sent };
}

/** The send button's label for the team option. */
export function teamSendLabel(messages: TeamMessage[]): string {
  if (messages.length > 1) {
    return `Send ${messages.length} messages`;
  }
  return messages[0]?.action === "bump" ? "Bump in thread" : "Send request";
}
