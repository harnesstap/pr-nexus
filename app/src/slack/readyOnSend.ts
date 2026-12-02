import type { Api } from "../api";
import { offerOverview, recordMarkedReady, takeGeneration } from "../detail/draftRecord";

/** A send marked these drafts ready for review first: the detail panel, the list row and the open dialogs follow. */
export function noteMarkedReady(ids: number[], onReady?: (id: number) => void): void {
  for (const id of ids) {
    recordMarkedReady(id);
    onReady?.(id);
  }
}

/**
 * A send that was allowed to mark a draft ready failed. It may have marked it
 * before the failure (a Slack error comes after), so read the PR again
 * instead of leaving the draft note on screen.
 */
export async function resyncAfterFailedSend(api: Api, id: number, onReady?: (id: number) => void): Promise<void> {
  const observed = takeGeneration();
  try {
    const fresh = await api.prOverview(id, false);
    if (!fresh) {
      return;
    }
    offerOverview(id, fresh, observed);
    if (!fresh.is_draft) {
      onReady?.(id);
    }
  } catch {
    // The error from the send is already on screen.
  }
}
