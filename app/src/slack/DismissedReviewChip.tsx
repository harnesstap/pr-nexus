import type { DismissedReview, ListRow } from "../api";
import { Avatar } from "../detail/Avatar";
import { Tooltip } from "../Tooltip";
import { askLabel, dismissedLabel, greetingName, useAskRereview } from "./rereview";

/**
 * A dismissed review on the user's own pull request (§7.15): the reviewer's
 * avatar and "Approval dismissed", or "Re-review requested" once asked. A
 * click opens the "Ask to re-review" dialog; it never sends by itself.
 */
export function DismissedReviewChip({ row, review }: { row: ListRow; review: DismissedReview }) {
  const ask = useAskRereview();
  const asked = Boolean(review.asked_at);
  const label = dismissedLabel(review);
  const who = review.name ?? review.login;
  const detail = asked ? `You asked ${who} in Slack. Click to ask again.` : `${who}'s review was dismissed. Click to ask ${greetingName(review)} to re-review in a Slack DM.`;
  const tone = asked ? "bg-sky-500/15 text-sky-200" : "bg-amber-500/15 text-amber-200";
  const body = (
    <>
      <Avatar person={{ kind: "user", login: review.login, name: review.name, avatar_url: review.avatar_url }} size={14} ring="" />
      {label}
    </>
  );
  const className = `inline-flex shrink-0 items-center gap-1 rounded-full py-px pl-0.5 pr-1.5 text-[11px] leading-4 ${tone}`;
  return (
    <Tooltip label={`${label} · ${who}`} detail={ask ? detail : undefined} className="shrink-0">
      {ask ? (
        <button
          type="button"
          aria-label={`${label}: ${askLabel(review)}`}
          className={`${className} hover:brightness-125`}
          onClick={(event) => {
            event.stopPropagation();
            ask(row, review);
          }}
        >
          {body}
        </button>
      ) : (
        <span className={className}>{body}</span>
      )}
    </Tooltip>
  );
}
