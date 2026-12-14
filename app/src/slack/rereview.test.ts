import { expect, test } from "vitest";
import type { DismissedReview, SlackPerson, SlackWorkspace } from "../api";
import { askLabel, defaultRereviewText, dismissedLabel, greetingName, isMemberTarget, personTarget, savedPerson, withTeam } from "./rereview";

const review: DismissedReview = {
  login: "grace-dev",
  name: "Grace Example",
  avatar_url: null,
  dismissed_at: "2026-12-01T10:00:00Z",
  previous_state: "approved",
  asked_at: null,
};

const row = { url: "https://github.com/acme/widgets/pull/42", repo: "acme/widgets", number: 42, title: "Add [passkeys] (beta) | login" };

const acme: SlackWorkspace = { id: 1, team_name: "Acme", domain: "acme", user_name: "ada", signed_in: true, needs_sign_in: false, team_id: "T0ACME0001", enabled: true, priority: 0 } as SlackWorkspace;
const labs: SlackWorkspace = { ...acme, id: 2, team_name: "Acme Labs", domain: "acme-labs", team_id: "T0LABS0001", enabled: false };

test("the label says what was dismissed, then that a re-review was asked", () => {
  expect(dismissedLabel(review)).toBe("Approval dismissed");
  expect(dismissedLabel({ ...review, previous_state: "changes_requested" })).toBe("Changes requested dismissed");
  expect(dismissedLabel({ ...review, previous_state: null })).toBe("Review dismissed");
  expect(dismissedLabel({ ...review, asked_at: "2026-12-01T11:00:00Z" })).toBe("Re-review requested");
});

test("the greeting uses the GitHub first name, else Slack's, else the login", () => {
  expect(greetingName(review)).toBe("Grace");
  expect(greetingName({ ...review, name: null }, "@Gracie Example")).toBe("Gracie");
  expect(greetingName({ ...review, name: "  " }, null)).toBe("grace-dev");
  expect(askLabel(review)).toBe("Ask Grace to re-review");
});

test("the default DM links the pull request and keeps the link intact", () => {
  expect(defaultRereviewText(review, row)).toBe(
    "Hi Grace, your approval on [widgets#42 Add passkeys (beta) | login](https://github.com/acme/widgets/pull/42) was dismissed after a new push. Could you take another look?",
  );
  expect(defaultRereviewText({ ...review, previous_state: "changes_requested" }, row)).toContain("your review on");
});

test("only Slack members are DM targets", () => {
  expect(isMemberTarget({ channel_id: "U0GRACE001" })).toBe(true);
  expect(isMemberTarget({ channel_id: "W0GRACE001" })).toBe(true);
  expect(isMemberTarget({ channel_id: "C0ACME0001" })).toBe(false);
  expect(isMemberTarget({ channel_id: "D0ACME0001" })).toBe(false);
  expect(isMemberTarget(null)).toBe(false);
});

test("a saved person in an enabled workspace is preselected, labeled with that workspace", () => {
  const people: SlackPerson[] = [
    { github_login: "grace-dev", team_id: "T0LABS0001", member_id: "U0GRACE002", display_name: "Grace", workspace: "acme-labs" },
    { github_login: "grace-dev", team_id: "T0ACME0001", member_id: "U0GRACE001", display_name: "Grace Example", workspace: "acme" },
  ];
  const saved = savedPerson(people, [acme, labs]);
  expect(saved?.member_id).toBe("U0GRACE001");
  expect(personTarget(saved!, [acme, labs])).toEqual({ workspace: "acme", team_id: "T0ACME0001", workspace_name: "Acme", channel_id: "U0GRACE001", channel_name: "Grace Example" });
  expect(savedPerson(people.slice(0, 1), [acme, labs])).toBeNull();
});

test("a search hit gets its team from a unique domain only", () => {
  const hit = { workspace: "acme", channel_id: "U0GRACE001", channel_name: "Grace" };
  expect(withTeam(hit, [acme, labs]).team_id).toBe("T0ACME0001");
  expect(withTeam(hit, [acme, { ...labs, domain: "acme" }]).team_id).toBeUndefined();
  expect(withTeam({ ...hit, team_id: "T0LABS0001" }, [acme]).team_id).toBe("T0LABS0001");
});
