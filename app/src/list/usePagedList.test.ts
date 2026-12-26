import { act, renderHook, waitFor } from "@testing-library/react";
import { expect, test } from "vitest";
import type { PageDto, PageEntry, PageRequest } from "./paging";
import { usePagedList, type PageParams } from "./usePagedList";

const NOW = new Date("2026-10-26T12:00:00Z");

interface Call {
  request: PageRequest;
  resolve: (page: PageDto) => void;
  reject: (err: unknown) => void;
}

/** A `loadPage` whose answers the test hands out one call at a time. */
function pages() {
  const calls: Call[] = [];
  const loadPage = (request: PageRequest) =>
    new Promise<PageDto>((resolve, reject) => {
      calls.push({ request, resolve, reject });
    });
  return { calls, loadPage };
}

function page(ids: number[], next_cursor: string | null): PageDto {
  const entries: PageEntry[] = ids.map((id) => ({ section: "all", row: { id } as PageEntry["row"] }));
  return { entries, next_cursor } as unknown as PageDto;
}

function params(view_key: string): PageParams {
  return { view_key } as unknown as PageParams;
}

function ids(entries: PageEntry[]): (number | undefined)[] {
  return entries.map((entry) => entry.row?.id);
}

test("a next page started while a refresh is in flight is dropped once the refresh lands", async () => {
  const { calls, loadPage } = pages();
  const { result, rerender } = renderHook(({ version }) => usePagedList(loadPage, params("mine"), version, NOW), { initialProps: { version: 0 } });
  await act(async () => calls[0].resolve(page([1, 2], "c2")));
  expect(ids(result.current.entries)).toEqual([1, 2]);

  // A sync bumps the version, and the sentinel asks for more before the re-read answers.
  rerender({ version: 1 });
  act(() => result.current.loadMore());
  expect(calls).toHaveLength(3);
  expect(calls[2].request.cursor).toBe("c2");

  // Row 1 went away: the re-read now ends at row 3, and the old cursor's page starts at row 3 too.
  await act(async () => calls[1].resolve(page([2, 3], "c3")));
  await act(async () => calls[2].resolve(page([3, 4], null)));
  expect(ids(result.current.entries)).toEqual([2, 3]);
  expect(result.current.hasMore).toBe(true);
});

test("a next page that failed is not read again on its own until the list is re-read", async () => {
  const { calls, loadPage } = pages();
  const { result, rerender } = renderHook(({ version }) => usePagedList(loadPage, params("mine"), version, NOW), { initialProps: { version: 0 } });
  await act(async () => calls[0].resolve(page([1], "c1")));

  act(() => result.current.loadMore());
  await act(async () => calls[1].reject(new Error("database is locked")));
  expect(result.current.loadingMore).toBe(false);
  act(() => result.current.loadMore());
  expect(calls).toHaveLength(2);

  rerender({ version: 1 });
  await act(async () => calls[2].resolve(page([1], "c1")));
  act(() => result.current.loadMore());
  expect(calls).toHaveLength(4);
  expect(calls[3].request.cursor).toBe("c1");
});

test("a failed first load for new params shows the error instead of the previous rows", async () => {
  const { calls, loadPage } = pages();
  const { result, rerender } = renderHook(({ view }) => usePagedList(loadPage, params(view), 0, NOW), { initialProps: { view: "mine" } });
  await act(async () => calls[0].resolve(page([1, 2], null)));
  expect(ids(result.current.entries)).toEqual([1, 2]);

  rerender({ view: "reviews" });
  await act(async () => calls[1].reject(new Error("database is locked")));
  await waitFor(() => expect(result.current.pending).toBe(false));
  expect(result.current.error).toBe("database is locked");
  expect(result.current.page).toBeNull();
  expect(result.current.entries).toEqual([]);
});

test("a failed re-read keeps the rows on screen", async () => {
  const { calls, loadPage } = pages();
  const { result, rerender } = renderHook(({ version }) => usePagedList(loadPage, params("mine"), version, NOW), { initialProps: { version: 0 } });
  await act(async () => calls[0].resolve(page([1, 2], null)));

  rerender({ version: 1 });
  await act(async () => calls[1].reject(new Error("database is locked")));
  expect(ids(result.current.entries)).toEqual([1, 2]);
  expect(result.current.page).not.toBeNull();
});
