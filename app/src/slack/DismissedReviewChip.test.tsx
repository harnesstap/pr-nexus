import { fireEvent, render, screen } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import type { DismissedReview, ListRow } from "../api";
import { DismissedReviewChip } from "./DismissedReviewChip";
import { RereviewContext } from "./rereview";

const row = { id: 7, number: 42, title: "Add passkeys" } as ListRow;
const review: DismissedReview = { login: "grace-dev", name: "Grace Example", avatar_url: null, dismissed_at: "2026-12-01T10:00:00Z", previous_state: "approved", asked_at: null };

test("the chip opens the ask dialog and never sends by itself", () => {
  const ask = vi.fn();
  render(
    <RereviewContext.Provider value={ask}>
      <DismissedReviewChip row={row} review={review} />
    </RereviewContext.Provider>,
  );
  fireEvent.click(screen.getByRole("button", { name: "Approval dismissed: Ask Grace to re-review" }));
  expect(ask).toHaveBeenCalledWith(row, review);
});

test("once asked the chip says so, and without a dialog host it is plain text", () => {
  render(<DismissedReviewChip row={row} review={{ ...review, asked_at: "2026-12-01T11:00:00Z" }} />);
  expect(screen.getByText("Re-review requested")).toBeInTheDocument();
  expect(screen.queryByRole("button")).not.toBeInTheDocument();
});
