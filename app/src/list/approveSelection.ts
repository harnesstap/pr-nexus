/**
 * Which selected pull requests the selection bar's **Approve** covers.
 *
 * GitHub does not let anyone approve their own pull request, so a selection
 * made only of the viewer's own PRs has nothing to approve and the button is
 * hidden. A mixed selection keeps the button, and the confirmation only gets
 * the PRs the viewer did not write. The confirmation still re-reads each PR
 * from GitHub and skips an own PR it finds there, so this only decides what
 * the list offers before that check.
 */

/** GitHub logins are case-insensitive. An unknown viewer matches nobody. */
export function isOwnPullRequest(authorLogin: string, viewerLogin: string): boolean {
  const viewer = viewerLogin.trim().toLowerCase();
  return viewer !== "" && authorLogin.trim().toLowerCase() === viewer;
}

/**
 * The selected PRs Approve would cover: every selected one the viewer did
 * not write. A selected ID whose row is not loaded counts as approvable,
 * because its author is unknown.
 */
export function approvableSelection<T extends { author_login: string }>(
  activeIds: readonly number[],
  byId: ReadonlyMap<number, T>,
  viewerLogin: string,
): number[] {
  return activeIds.filter((id) => {
    const row = byId.get(id);
    return !row || !isOwnPullRequest(row.author_login, viewerLogin);
  });
}
