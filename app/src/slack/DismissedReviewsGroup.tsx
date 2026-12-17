import type { DismissedReview, ListRow } from "../api";
import { Avatar } from "../detail/Avatar";
import { Tooltip } from "../Tooltip";
import { groupAskLabel, groupDismissedLabel, useAskRereviewGroup } from "./rereview";

/** Up to four overlapping reviewer avatars. */
export function AvatarStack({ reviews, size = 14 }: { reviews: readonly DismissedReview[]; size?: number }) {
  const shown = reviews.slice(0, 4);
  return (
    <span className="inline-flex shrink-0 items-center -space-x-1.5" aria-hidden="true">
      {shown.map((review) => (
        <Avatar key={review.login} person={{ kind: "user", login: review.login, name: review.name, avatar_url: review.avatar_url }} size={size} ring="ring-1 ring-slate-900" />
      ))}
    </span>
  );
}

function names(reviews: readonly DismissedReview[]): string {
  return reviews.map((review) => review.name ?? review.login).join(", ");
}

/**
 * Several dismissed reviews on the user's own pull request, as one compact
 * chip (§7.15): overlapping avatars and "4 approvals dismissed", or
 * "Re-review requested" once every reviewer was asked. A click opens the
 * grouped "Ask reviewers to re-review" dialog; it never sends by itself.
 */
export function DismissedReviewsGroupChip({ row, reviews }: { row: ListRow; reviews: DismissedReview[] }) {
  const ask = useAskRereviewGroup();
  const label = groupDismissedLabel(reviews);
  const allAsked = reviews.every((review) => review.asked_at);
  const pending = reviews.filter((review) => !review.asked_at);
  const asked = reviews.filter((review) => review.asked_at);
  const detail = allAsked
    ? `You asked ${names(reviews)} in Slack. Click to ask again.`
    : `${names(pending)} ${pending.length === 1 ? "has" : "have"} a dismissed review.${asked.length > 0 ? ` Already asked: ${names(asked)}.` : ""} Click to ask them to re-review.`;
  const tone = allAsked ? "bg-sky-500/15 text-sky-200" : "bg-amber-500/15 text-amber-200";
  const className = `inline-flex shrink-0 items-center gap-1 rounded-full py-px pl-0.5 pr-1.5 text-[11px] leading-4 ${tone}`;
  const body = (
    <>
      <AvatarStack reviews={reviews} />
      {label}
    </>
  );
  return (
    <Tooltip label={`${label} · ${names(reviews)}`} detail={ask ? detail : undefined} className="shrink-0">
      {ask ? (
        <button
          type="button"
          aria-label={`${label}: ${groupAskLabel(reviews)}`}
          className={`${className} hover:brightness-125`}
          onClick={(event) => {
            event.stopPropagation();
            ask(row, reviews);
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
