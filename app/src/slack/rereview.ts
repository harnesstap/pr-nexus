import { createContext, useContext } from "react";
import type { DismissedReview, ListRow, ReviewTarget, SlackPerson, SlackWorkspace } from "../api";

/** Opens the "Ask to re-review" dialog for one dismissed review (§7.15). Null where no dialog host is mounted. */
export type AskRereview = (row: ListRow, review: DismissedReview) => void;

export const RereviewContext = createContext<AskRereview | null>(null);

export function useAskRereview(): AskRereview | null {
  return useContext(RereviewContext);
}

/** "Approval dismissed", or "Re-review requested" once the user asked in Slack. */
export function dismissedLabel(review: Pick<DismissedReview, "previous_state" | "asked_at">): string {
  if (review.asked_at) {
    return "Re-review requested";
  }
  switch (review.previous_state) {
    case "approved":
      return "Approval dismissed";
    case "changes_requested":
      return "Changes requested dismissed";
    default:
      return "Review dismissed";
  }
}

/** The first word of a name, or null. */
function firstWord(name: string | null | undefined): string | null {
  const word = name?.trim().split(/\s+/)[0]?.replace(/^@/, "");
  return word ? word : null;
}

/** How the message greets the reviewer: GitHub's first name, else Slack's, else the login. */
export function greetingName(review: Pick<DismissedReview, "name" | "login">, slackName?: string | null): string {
  return firstWord(review.name) ?? firstWord(slackName) ?? review.login;
}

/** Who the action names: "Ask Grace to re-review". */
export function askLabel(review: Pick<DismissedReview, "name" | "login">): string {
  return `Ask ${greetingName(review)} to re-review`;
}

/** Link text without the brackets that would end a Markdown link early. */
function linkText(text: string): string {
  return text.replace(/[[\]]/g, " ").replace(/\s+/g, " ").trim();
}

/**
 * The prefilled DM: short, editable, with a link to the pull request. Slack
 * gets standard Markdown (§7.6), so the link is `[text](url)`.
 */
export function defaultRereviewText(review: Pick<DismissedReview, "name" | "login" | "previous_state">, row: Pick<ListRow, "url" | "repo" | "number" | "title">, slackName?: string | null): string {
  const what = review.previous_state === "approved" ? "approval" : "review";
  const repo = row.repo.split("/").pop() ?? row.repo;
  const label = linkText(`${repo}#${row.number} ${row.title}`);
  return `Hi ${greetingName(review, slackName)}, your ${what} on [${label}](${row.url}) was dismissed after a new push. Could you take another look?`;
}

/** A Slack member id (`U…`, `W…`): the only target a re-review DM takes. */
export function isMemberTarget(target: Pick<ReviewTarget, "channel_id"> | null): boolean {
  return Boolean(target && /^[UW][A-Z0-9]{8,}$/.test(target.channel_id));
}

/** A saved person as a send target, labeled with its workspace. */
export function personTarget(person: SlackPerson, workspaces: readonly SlackWorkspace[]): ReviewTarget {
  const workspace = workspaces.find((ws) => ws.team_id === person.team_id);
  return {
    workspace: workspace?.domain ?? person.workspace,
    team_id: person.team_id,
    workspace_name: workspace?.team_name ?? "",
    channel_id: person.member_id,
    channel_name: person.display_name,
  };
}

/** The saved person to preselect: the newest one whose workspace is turned on. */
export function savedPerson(people: readonly SlackPerson[], workspaces: readonly SlackWorkspace[]): SlackPerson | null {
  return people.find((person) => workspaces.some((ws) => ws.team_id === person.team_id && ws.enabled)) ?? null;
}

/** A search hit with its workspace's team filled in from the domain, so the send names one workspace. */
export function withTeam(target: ReviewTarget, workspaces: readonly SlackWorkspace[]): ReviewTarget {
  if (target.team_id) {
    return target;
  }
  const matches = workspaces.filter((ws) => ws.domain.toLowerCase() === target.workspace.toLowerCase());
  return matches.length === 1 ? { ...target, team_id: matches[0].team_id, workspace_name: target.workspace_name || matches[0].team_name } : target;
}

/** Opens the re-review dialog: one reviewer's, or the grouped one for every dismissed reviewer. */
export type AskRereviewGroup = (row: ListRow, reviews: DismissedReview[]) => void;

export const RereviewGroupContext = createContext<AskRereviewGroup | null>(null);

export function useAskRereviewGroup(): AskRereviewGroup | null {
  return useContext(RereviewGroupContext);
}

/** The chip label for several dismissed reviews: "4 approvals dismissed", "3 reviews dismissed", or "Re-review requested". */
export function groupDismissedLabel(reviews: readonly Pick<DismissedReview, "previous_state" | "asked_at">[]): string {
  if (reviews.length > 0 && reviews.every((review) => review.asked_at)) {
    return "Re-review requested";
  }
  const approvals = reviews.every((review) => review.previous_state === "approved");
  return `${reviews.length} ${approvals ? "approvals" : "reviews"} dismissed`;
}

/** The grouped button: counts only the reviewers not asked yet, unless all were. */
export function groupAskLabel(reviews: readonly Pick<DismissedReview, "asked_at">[]): string {
  const pending = reviews.filter((review) => !review.asked_at).length;
  const count = pending > 0 ? pending : reviews.length;
  return `Ask ${count} reviewer${count === 1 ? "" : "s"} to re-review`;
}

/**
 * The shared bulk DM: no first name, so it reads the same for every
 * recipient. "approval" only when every listed review was an approval.
 */
export function defaultBulkRereviewText(reviews: readonly Pick<DismissedReview, "previous_state">[], row: Pick<ListRow, "url" | "repo" | "number" | "title">): string {
  const what = reviews.length > 0 && reviews.every((review) => review.previous_state === "approved") ? "approval" : "review";
  const repo = row.repo.split("/").pop() ?? row.repo;
  const label = linkText(`${repo}#${row.number} ${row.title}`);
  return `Hi, your ${what} on [${label}](${row.url}) was dismissed after a new push. Could you take another look?`;
}
