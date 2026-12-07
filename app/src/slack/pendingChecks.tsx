/**
 * Running checks stop a Slack request at the first click (kind
 * `checks_pending`, nothing sent). The dialog says which checks are running and
 * its button reads "Send anyway"; the second click sends with `allowPending`.
 */

/** The backend's message when a send was stopped only by running checks; null for any other error. */
export function pendingChecksMessage(err: unknown): string | null {
  if (err && typeof err === "object" && (err as { kind?: unknown }).kind === "checks_pending") {
    const message = (err as { message?: unknown }).message;
    return typeof message === "string" ? message : "Checks are still running. Nothing was sent.";
  }
  return null;
}

/** `button` is the label the send button shows now, e.g. "Send anyway". */
export function PendingChecksNote({ message, button, bump }: { message: string; button: string; bump: boolean }) {
  return (
    <p
      role="status"
      aria-label="Checks running"
      className="mt-3 rounded-md border border-amber-400/40 bg-amber-500/10 px-3 py-2 text-xs text-amber-100"
    >
      {message} Click “{button}” to {bump ? "bump" : "request"} the review now.
    </p>
  );
}
