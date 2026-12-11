import { describe, expect, test } from "vitest";
import { approvableSelection, isOwnPullRequest } from "./approveSelection";

describe("isOwnPullRequest", () => {
  test("matches the viewer's login regardless of case", () => {
    expect(isOwnPullRequest("ada", "ada")).toBe(true);
    expect(isOwnPullRequest("Ada", "ada")).toBe(true);
    expect(isOwnPullRequest(" ada ", "ADA")).toBe(true);
  });

  test("another author, or an unknown viewer, is not the viewer's own", () => {
    expect(isOwnPullRequest("grace", "ada")).toBe(false);
    expect(isOwnPullRequest("ada", "")).toBe(false);
    expect(isOwnPullRequest("", "")).toBe(false);
  });
});

describe("approvableSelection", () => {
  const rows = new Map([
    [1, { author_login: "ada" }],
    [2, { author_login: "grace" }],
    [3, { author_login: "Ada" }],
    [4, { author_login: "octocat" }],
  ]);

  test("a selection of only own PRs leaves nothing to approve", () => {
    expect(approvableSelection([1, 3], rows, "ada")).toEqual([]);
  });

  test("a mixed selection keeps only the PRs others wrote, in order", () => {
    expect(approvableSelection([1, 2, 3, 4], rows, "ada")).toEqual([2, 4]);
  });

  test("a selection of others' PRs is unchanged", () => {
    expect(approvableSelection([2, 4], rows, "ada")).toEqual([2, 4]);
  });

  test("an unknown viewer hides nothing", () => {
    expect(approvableSelection([1, 2, 3], rows, "")).toEqual([1, 2, 3]);
  });

  test("a selected PR whose row is not loaded stays approvable", () => {
    expect(approvableSelection([1, 9], rows, "ada")).toEqual([9]);
  });

  test("an empty selection has nothing to approve", () => {
    expect(approvableSelection([], rows, "ada")).toEqual([]);
  });
});
