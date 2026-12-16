import { expect, test } from "vitest";
import { matchRange, nameMatches, sidebarMatches, visibleViewKeys } from "./sidebarSearchFilter";
import type { SidebarView } from "./viewCatalog";

const views: SidebarView[] = [
  { key: "mine", name: "My PRs", query: "is:open author:@me", builtin: true, sort_order: 0 },
  { key: "custom:1", name: "Drafts", query: "is:draft", builtin: false, sort_order: 3, parent: "mine" },
  { key: "to_review", name: "To review", query: "is:open review-requested:@me", builtin: true, sort_order: 1 },
  { key: "custom:2", name: "Web platform", query: "team-review-requested:acme/web-platform", builtin: false, sort_order: 4, parent: "to_review" },
  { key: "bumps_due", name: "Bumps due", query: "is:open author:@me bump:due", builtin: true, sort_order: 2 },
  { key: "custom:3", name: "Release checklist", query: "label:release", builtin: false, sort_order: 6 },
];
const projects = [
  { id: 1, name: "Checkout redesign" },
  { id: 2, name: "Passkeys" },
];

test("names match case-insensitively, and a blank query matches all", () => {
  expect(nameMatches("Checkout redesign", "CHECK")).toBe(true);
  expect(nameMatches("Checkout redesign", "  design ")).toBe(true);
  expect(nameMatches("Checkout redesign", "pass")).toBe(false);
  expect(nameMatches("Checkout redesign", "   ")).toBe(true);
  expect(matchRange("Checkout redesign", "DESIGN")).toEqual([11, 17]);
  expect(matchRange("Checkout redesign", "pass")).toBeNull();
});

test("a matching child keeps its parent, and a matching parent keeps its children", () => {
  expect([...visibleViewKeys(views, "web")].sort()).toEqual(["custom:2", "to_review"]);
  expect([...visibleViewKeys(views, "to review")].sort()).toEqual(["custom:2", "to_review"]);
  expect([...visibleViewKeys(views, "release")]).toEqual(["custom:3"]);
  expect(visibleViewKeys(views, "zzz").size).toBe(0);
});

test("Enter picks views in sidebar order first, then projects", () => {
  expect(sidebarMatches(views, projects, "re").map((match) => match.key)).toEqual(["to_review", "custom:3", "project:1"]);
  expect(sidebarMatches(views, projects, "pass").map((match) => match.key)).toEqual(["project:2"]);
  expect(sidebarMatches(views, projects, "zzz")).toEqual([]);
});
