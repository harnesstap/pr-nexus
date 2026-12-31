import { expect, test } from "vitest";
import { teamFilterCandidates } from "./model";
import { membershipQuery, splitSearch, suggestionsFor } from "./searchText";
import { analyzeViewRule, matchesLocalRule } from "./viewRule";

const draft = {
  involvement: 1,
  state: "open",
  is_draft: true,
  pending_reviewers: [],
  owner_teams: ["acme/infra-owners"],
  assignees: [],
};

test("owner-team: stays on this machine and is suggested with the known teams", () => {
  expect(membershipQuery("is:draft owner-team:acme/infra-owners")).toBe("");
  expect(membershipQuery("label:bug owner-team:acme/infra-owners")).toBe("label:bug");
  expect(splitSearch("owner-team:acme/infra-owners").text).toBe("");
  expect(suggestionsFor("owner-t").map((item) => item.label)).toContain("owner-team:");
});

test("a view rule with owner-team: is local and keeps drafts owned by that team", () => {
  const rule = "is:open owner-team:acme/infra-owners";
  expect(analyzeViewRule(rule).fullyLocal).toBe(true);
  expect(analyzeViewRule(rule).github).toBe("");
  expect(matchesLocalRule(draft, false, rule)).toBe(true);
  expect(matchesLocalRule({ ...draft, owner_teams: [] }, false, rule)).toBe(false);
  expect(matchesLocalRule({ ...draft, owner_teams: [], pending_reviewers: [{ kind: "team", login: "acme/infra-owners" }] }, false, rule)).toBe(true);
});

test("the Reviewer team filter also matches CODEOWNERS owner teams", () => {
  expect(teamFilterCandidates(draft).map((team) => team.login)).toEqual(["acme/infra-owners"]);
  expect(
    teamFilterCandidates({ pending_reviewers: [{ kind: "team", login: "acme/infra-owners", name: "Infra", avatar_url: null }], owner_teams: ["acme/infra-owners"] }),
  ).toHaveLength(1);
});
