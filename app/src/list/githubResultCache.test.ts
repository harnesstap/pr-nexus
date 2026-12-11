import { expect, test } from "vitest";
import type { GithubQueryResult } from "../api";
import { GITHUB_FRESH_MS, GithubResultCache } from "./githubResultCache";

const ok = (ids: number[], total = ids.length): GithubQueryResult => ({ ok: true, message: "", ids, total, openOnly: true });
const failed = (message: string): GithubQueryResult => ({ ok: false, message, ids: [], total: 0, openOnly: true });
const key = (view: string, query = "author:@me") => GithubResultCache.key("default", "ada", view, query, []);

test("a stored search is returned for its view and nobody else's", () => {
  const cache = new GithubResultCache();
  cache.store(key("mine"), ok([3, 1, 2]), 100, 1_000);
  expect(cache.get(key("mine"))?.ids).toEqual([3, 1, 2]);
  expect(cache.get(key("to_review"))).toBeUndefined();
  expect(cache.get(key("mine", "author:@me draft:true"))).toBeUndefined();
  expect(cache.get(GithubResultCache.key("work", "ada", "mine", "author:@me", []))).toBeUndefined();
  expect(cache.get(GithubResultCache.key("default", "grace", "mine", "author:@me", []))).toBeUndefined();
  expect(cache.get(GithubResultCache.key("default", "ada", "mine", "author:@me", ["acme/widgets"]))).toBeUndefined();
});

test("a search is current for a short while, and only for the page size it was asked with", () => {
  const cache = new GithubResultCache();
  cache.store(key("mine"), ok([1]), 100, 1_000);
  expect(cache.isFresh(key("mine"), 100, 1_000 + GITHUB_FRESH_MS - 1)).toBe(true);
  expect(cache.isFresh(key("mine"), 100, 1_000 + GITHUB_FRESH_MS)).toBe(false);
  expect(cache.isFresh(key("mine"), 200, 1_500)).toBe(false);
  expect(cache.isFresh(key("to_review"), 100, 1_500)).toBe(false);
});

test("stale entries keep their ids but are asked for again", () => {
  const cache = new GithubResultCache();
  cache.store(key("mine"), ok([1, 2]), 100, 1_000);
  cache.store(key("to_review", "is:draft"), ok([5]), 100, 1_000);
  cache.markStale(key("mine"));
  expect(cache.isFresh(key("mine"), 100, 1_001)).toBe(false);
  expect(cache.get(key("mine"))?.ids).toEqual([1, 2]);
  expect(cache.isFresh(key("to_review", "is:draft"), 100, 1_001)).toBe(true);
  cache.markAllStale();
  expect(cache.isFresh(key("to_review", "is:draft"), 100, 1_001)).toBe(false);
  expect(cache.get(key("to_review", "is:draft"))?.ids).toEqual([5]);
});

test("a failed search keeps the last good ids and shows the error", () => {
  const cache = new GithubResultCache();
  cache.store(key("mine"), ok([1, 2], 40), 100, 1_000);
  const entry = cache.store(key("mine"), failed("GitHub rate limit"), 100, 2_000);
  expect(entry.ids).toEqual([1, 2]);
  expect(entry.total).toBe(40);
  expect(entry.error).toBe("GitHub rate limit");
  expect(cache.isFresh(key("mine"), 100, 2_001)).toBe(false);
  // A view that never worked has nothing to keep.
  expect(cache.store(key("other"), failed("Bad query"), 100, 2_000).ids).toEqual([]);
  // The next good answer clears the error.
  const again = cache.store(key("mine"), ok([4]), 100, 3_000);
  expect(again.error).toBe("");
  expect(again.ids).toEqual([4]);
  expect(cache.isFresh(key("mine"), 100, 3_001)).toBe(true);
});

test("clear forgets every view", () => {
  const cache = new GithubResultCache();
  cache.store(key("mine"), ok([1]), 100, 1_000);
  cache.store(key("to_review"), ok([2]), 100, 1_000);
  cache.clear();
  expect(cache.size).toBe(0);
  expect(cache.get(key("mine"))).toBeUndefined();
});

test("the cache keeps the most recently used 40 searches", () => {
  const cache = new GithubResultCache();
  for (let index = 0; index < 40; index += 1) {
    cache.store(key(`custom:${index}`), ok([index]), 100, 1_000);
  }
  cache.get(key("custom:0"));
  cache.store(key("custom:40"), ok([40]), 100, 1_000);
  expect(cache.size).toBe(40);
  expect(cache.get(key("custom:0"))?.ids).toEqual([0]);
  expect(cache.get(key("custom:1"))).toBeUndefined();
});
