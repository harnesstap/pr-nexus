import type { GithubQueryResult } from "../api";

/** How long a finished search counts as current. Switching back sooner shows it without asking GitHub again. */
export const GITHUB_FRESH_MS = 30_000;

/** Searches kept per window. The oldest-used one goes first. */
const MAX_ENTRIES = 40;

/** One finished search for a view: the ids GitHub answered with, in search order. */
export interface GithubEntry {
  /** The page size it was asked with. */
  limit: number;
  ids: number[];
  total: number;
  openOnly: boolean;
  /** A plain sentence when the last try failed. The ids are from the last good try, if any. */
  error: string;
  fetchedAt: number;
  /** Something changed since: shown at once, but asked again on the next visit. */
  stale: boolean;
}

/**
 * The GitHub search results of each view, in memory (§6). Switching to a view
 * shows what it had last time while the search runs again in the background,
 * so the list never goes blank. Rows themselves come from the synced store on
 * every read, so a cached id list never shows old PR state, only old membership.
 */
export class GithubResultCache {
  private readonly entries = new Map<string, GithubEntry>();

  /** Profile and account first, so one profile's lists are never another's. */
  static key(profile: string, login: string, viewKey: string, query: string, repos: readonly string[]): string {
    return [profile, login, viewKey, query, repos.join("\n")].join("\0");
  }

  get(key: string): GithubEntry | undefined {
    const entry = this.entries.get(key);
    if (entry) {
      this.entries.delete(key);
      this.entries.set(key, entry);
    }
    return entry;
  }

  /** Current: it succeeded, nothing changed since, it covers `limit` and it is recent. */
  isFresh(key: string, limit: number, now: number): boolean {
    const entry = this.entries.get(key);
    return entry !== undefined && !entry.stale && entry.error === "" && entry.limit >= limit && now - entry.fetchedAt < GITHUB_FRESH_MS;
  }

  /** Records an answer. A failure keeps the last good ids so the list does not go blank. */
  store(key: string, result: GithubQueryResult, limit: number, now: number): GithubEntry {
    const previous = this.entries.get(key);
    const entry: GithubEntry = result.ok
      ? { limit, ids: result.ids, total: result.total, openOnly: result.openOnly, error: "", fetchedAt: now, stale: false }
      : {
          limit: previous?.limit ?? limit,
          ids: previous?.ids ?? [],
          total: previous?.total ?? 0,
          openOnly: previous?.openOnly ?? true,
          error: result.message,
          fetchedAt: now,
          stale: true,
        };
    this.entries.delete(key);
    this.entries.set(key, entry);
    while (this.entries.size > MAX_ENTRIES) {
      const oldest = this.entries.keys().next().value;
      if (oldest === undefined) {
        break;
      }
      this.entries.delete(oldest);
    }
    return entry;
  }

  /** PR state changed (a sync, a merge, a close): keep showing the ids, ask again next time. */
  markAllStale(): void {
    for (const entry of this.entries.values()) {
      entry.stale = true;
    }
  }

  markStale(key: string): void {
    const entry = this.entries.get(key);
    if (entry) {
      entry.stale = true;
    }
  }

  /** The account or its organizations changed, or GitHub was disconnected. */
  clear(): void {
    this.entries.clear();
  }

  get size(): number {
    return this.entries.size;
  }
}
