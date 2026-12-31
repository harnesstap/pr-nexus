import { emit } from "@tauri-apps/api/event";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "../App";
import { ErrorBoundary } from "../ErrorBoundary";
import "../index.css";
import { candidatesFromRows, pageFromRows, type PageRequest } from "../list/paging";
import { DATA_CHANGED_EVENT } from "../api";
import type { BulkRequest, JiraLinkDto, JiraLinkInput, ListRow, McpClientId, McpOutcome, McpSettings, PrWarning, RequestMessage, ReviewTarget, StatsPeriod } from "../api";
import { fakeMcp, sampleActivity } from "../settings/fakes";
import {
  boot,
  branchFixtures,
  detail,
  detailRowId,
  draftOverview,
  draftRowId,
  jiraBaseUrl,
  mergeableOverview,
  mergeableRowId,
  notes,
  overview,
  projects,
  pendingOwnerChoices,
  pendingOwnerDetail,
  pendingOwnerOverview,
  reviewChoices,
  reviewText,
  reviewAgeScene,
  followUpLabelScene,
  rows,
  excludeRows,
  searchTargets,
  slackThreads,
  people,
  slackVariants,
  teamCollisionScene,
} from "./fixtures";


function pendingOwners(): boolean {
  return (window as { __pendingOwners?: boolean }).__pendingOwners === true;
}

const baseOverviewFor = (id: unknown) => (id === draftRowId ? draftOverview : id === mergeableRowId ? mergeableOverview : overview);
const overviewFor = (id: unknown) => {
  if (pendingOwners() && Number(id) === detailRowId) {
    return pendingOwnerOverview;
  }
  return { ...baseOverviewFor(id), ...(branchFixtures[Number(id)]?.overview ?? {}) };
};
const branchFor = (id: unknown) => branchFixtures[Number(id)]?.branch ?? branchFixtures[1].branch;

/**
 * The real app over mocked Tauri IPC, for the README screenshot
 * (`app/scripts/readme-screenshot.mjs`). Commands not listed return null.
 */
const stamp = () => new Date().toISOString();
let agreed = false;
let nextLink = 100;

/** Mirrors the backend: a browse URL keeps its key, a bare key links once a base URL is set. */
function jiraLink(input: JiraLinkInput): JiraLinkDto {
  const text = input.text.trim();
  const fromUrl = /\/browse\/([A-Z][A-Z0-9]*-\d+)/.exec(text);
  nextLink += 1;
  if (text.startsWith("http")) {
    return { id: nextLink, key: fromUrl?.[1] ?? "", url: text, href: text };
  }
  return { id: nextLink, key: text.toUpperCase(), url: "", href: `${jiraBaseUrl}/browse/${text.toUpperCase()}` };
}

/** Script defaults (§7.6). The real preview comes from the Rust builder; this mock only fills the screenshot. */
const templateDefaults: Record<string, string> = {
  single_request: "Hello team\nCould someone please review {title}?{who}\n{url}\nThanks!",
  batch_request: "Hello team\nCould someone please review these pull requests?{who}\n{items}\nThanks!",
  single_remind: "Hello, I'm still looking for a review on {title} when you have a moment :pray:\n{url}\nThanks!",
  batch_remind: "Hello, I'm still looking for a review on these pull requests when you have a moment :pray:\n{items}\nThanks!",
  item: "• {title}\n{url}",
};
const samplePrs = [
  ["`fix: handle user_id in 'parser'`", "https://github.com/acme/widgets/pull/42"],
  ["`feat: add retry_count to the client`", "https://github.com/acme/widgets/pull/43"],
];
function mockTemplatePreview(kind: string, text: string): string {
  const batch = kind.startsWith("batch_") || kind === "item";
  const unknown = /\{(?!\{)([^}]*)\}/g;
  for (const match of text.matchAll(unknown)) {
    const name = match[1];
    const allowed = batch && kind !== "item" ? ["items", "who", "requester", "count"] : ["title", "url", "who", "requester", "count"];
    if (!allowed.includes(name)) throw { kind: "validation", message: `unknown placeholder \`{${name}}\`` };
  }
  const required = kind === "batch_request" || kind === "batch_remind" ? "{items}" : "{url}";
  if (!text.includes(required)) throw { kind: "validation", message: `the template must contain \`${required}\`` };
  const fill = (template: string, title: string, url: string, items = "") =>
    template.replace(/\{(\w+)\}/g, (_, name: string) => ({ title, url, who: " (Ada Park)", requester: "Ada Park", count: batch ? "2" : "1", items })[name] ?? "");
  if (!batch) return fill(text, samplePrs[0][0], samplePrs[0][1]).trimEnd() + "\n";
  const item = kind === "item" ? text : templateDefaults.item;
  const items = samplePrs.map(([title, url]) => fill(item, title, url)).join("\n");
  return fill(kind === "item" ? templateDefaults.batch_request : text, "", "", items).trimEnd() + "\n";
}

const mcp = fakeMcp({ enabled: true, local_writes: true }, sampleActivity(), [], [], { codex: "added", cursor: "outdated" });

type SlackShot = "" | "connected" | "expired" | "refreshing";

function slackScene(): SlackShot {
  const value = (window as { __slackScene?: string }).__slackScene;
  if (value === "connected" || value === "expired" || value === "refreshing") {
    return value;
  }
  return "";
}

/** Placeholder rows for the Slack settings shots. No real workspace is named. */
function sceneWorkspaces() {
  const scene = slackScene();
  const fresh = new Date().toISOString();
  const stale = new Date(Date.now() - 10 * 60 * 1000).toISOString();
  const checkedAt = scene === "refreshing" ? stale : fresh;
  return boot.slack_workspaces.map((workspace) => {
    const expired = scene === "expired" && workspace.domain === "acme-labs";
    return {
      ...workspace,
      check: expired ? ("expired" as const) : ("connected" as const),
      checked_at: checkedAt,
      check_error: "",
      signed_in: !expired,
      needs_sign_in: expired,
    };
  });
}

function sidebarTree(): boolean {
  return (globalThis as { __sidebarTree?: boolean }).__sidebarTree === true;
}

/** One child under My PRs and two under To review, for the sidebar screenshots. */
function treeViews() {
  return [
    { key: "mine", name: "My PRs", query: "is:open author:@me", builtin: true, sort_order: 0 },
    { key: "custom:1", name: "Drafts", query: "is:draft", builtin: false, sort_order: 3, parent: "mine" },
    { key: "to_review", name: "To review", query: "is:open review-requested:@me", builtin: true, sort_order: 1 },
    { key: "custom:2", name: "Web platform", query: "team-review-requested:acme/web-platform", builtin: false, sort_order: 4, parent: "to_review" },
    { key: "custom:3", name: "Payments", query: "team-review-requested:acme/payments", builtin: false, sort_order: 5, parent: "to_review" },
    { key: "bumps_due", name: "Bumps due", query: "is:open author:@me bump:due", builtin: true, sort_order: 2 },
  ];
}

const handlers: Record<string, (args: Record<string, unknown>) => unknown> = {
  mcp_settings: () => mcp.mcpSettings(),
  mcp_tools: () => mcp.mcpTools(),
  save_mcp_settings: (args) => mcp.saveMcpSettings(args.settings as McpSettings),
  mcp_token: () => mcp.mcpToken(),
  regenerate_mcp_token: () => mcp.regenerateMcpToken(),
  mcp_client_states: () => mcp.mcpClientStates(),
  mcp_add_to_client: (args) => {
    const client = args.client as McpClientId;
    const hang = (globalThis as { __mcpAddHang?: string }).__mcpAddHang;
    if (hang && hang === client) {
      return new Promise(() => undefined);
    }
    return mcp.mcpAddToClient(client);
  },
  mcp_open_client_config: (args) => mcp.mcpOpenClientConfig(args.client as McpClientId),
  mcp_activity: (args) => mcp.mcpActivity((args.outcome as McpOutcome | null) ?? undefined),
  clear_mcp_activity: () => mcp.clearMcpActivity(),
  mcp_slack_proposals: () => mcp.mcpSlackProposals(),
  decide_mcp_slack_proposal: (args) => mcp.decideMcpSlackProposal(Number(args.id), args.approve === true),
  review_stats: (args) => mcp.reviewStats(args.days as StatsPeriod, { repo: args.repo as string | null, org: args.org as string | null }, false),
  load_message_templates: () => Object.entries(templateDefaults).map(([kind, text]) => ({ kind, text, default_text: text })),
  preview_message_template: (args) => mockTemplatePreview(String(args.kind), String(args.text)),
  save_message_template: () => null,
  bootstrap: () => {
    const scene = slackScene();
    if (!scene) {
      return boot;
    }
    return { ...boot, slack_client_id: "111.222", slack_workspaces: sceneWorkspaces() };
  },
  sync_status: () => boot.sync,
  activate_reviews: () => boot.sync,
  load_more_reviews: () => boot.sync,
  search_reviews: () => boot.sync,
  filter_reviews: () => boot.sync,
  list_projects: () => projects.map((project) => ({ ...project })),
  archive_project: (args) => {
    const id = Number(args.id);
    const archived = Boolean(args.archived);
    const project = projects.find((item) => item.id === id);
    if (project) {
      project.archived = archived;
    }
    return null;
  },
  link_candidates: (args) => {
    const projectId = Number(args.projectId);
    const query = String(args.query ?? "");
    const limit = Number(args.limit ?? 12);
    const linked = new Set(rows.filter((row) => row.project_ids.includes(projectId)).map((row) => row.id));
    return candidatesFromRows(rows, projects, linked, query, limit);
  },
  link_prs: (args) => {
    const projectId = Number(args.projectId);
    const prIds = (args.prIds as number[]) ?? [];
    let changed = 0;
    for (const prId of prIds) {
      const row = rows.find((item) => item.id === prId);
      if (row && !row.project_ids.includes(projectId)) {
        row.project_ids.push(projectId);
        changed += 1;
      }
    }
    return { changed, undo: [] };
  },
  list_sidebar_views: () => (sidebarTree() ? treeViews() : null),
  save_sidebar_views: (args) => (sidebarTree() ? args.views : null),
  sidebar_collapse: () => ({ views: false, projects: false, parents: [] }),
  save_sidebar_collapse: (args) => args.collapse,
  list_page: (args) => {
    const scene = (window as { __prLinkScene?: string }).__prLinkScene;
    const source =
      scene === "other"
        ? rows.map((row) => (row.number === 61 ? { ...row, involvement: 2 } : row))
        : (window as { __excludeMyPrs?: boolean }).__excludeMyPrs
          ? excludeRows
          : rows;
    return pageFromRows(source, projects, args.request as PageRequest);
  },
  lookup_pull_request: () => {
    const scene = (window as { __prLinkScene?: string }).__prLinkScene;
    if (scene !== "fetch") {
      return { status: "missing", message: "No pull request acme/widgets#332, or no access." };
    }
    const row: ListRow = {
      ...rows[0],
      id: 0,
      number: 332,
      title: "Add a retry budget",
      url: "https://github.com/acme/widgets/pull/332",
      owner: "acme",
      repo: "acme/widgets",
      author_login: "lee",
      head_ref: "feature/retry",
      state: "open",
      involvement: 0,
      project_ids: [],
      slack: null,
      starred: false,
      unread: false,
    };
    return { status: "opened", row, overview: { ...overview, head_ref: "feature/retry", fetched_at: "2026-11-20T09:00:00Z" } };
  },
  load_view_state: () => {
    const scene = (window as { __githubScene?: string }).__githubScene;
    if (!scene) {
      return null;
    }
    const github = scene === "error" ? "author:no-such-user repo:acme/missing" : "is:pr author:octocat sort:updated-desc";
    return JSON.stringify({ filters: { github } });
  },
  search_github_query: () => {
    const scene = (window as { __githubScene?: string }).__githubScene;
    if (scene === "error") {
      return {
        ok: false,
        message:
          "GitHub could not run that query. The listed users and repositories cannot be searched either because the resources do not exist or you do not have permission to view them.",
        ids: [],
        total: 0,
        openOnly: true,
      };
    }
    return { ok: true, message: "", ids: [2, 13], total: 2, openOnly: false };
  },
  slack_workspaces: (args) => {
    const list = slackScene() ? sceneWorkspaces() : boot.slack_workspaces;
    if (args.validate === false) {
      return list;
    }
    if ((window as { __agentScopes?: boolean }).__agentScopes) {
      return list.map((workspace, index) => ({
        ...workspace,
        scopes_missing:
          index === 0
            ? ["reactions:read", "files:read", "canvases:read", "lists:read", "search:read.im"]
            : ["reactions:read"],
      }));
    }
    return list;
  },
  slack_refresh_workspaces: () => {
    if (slackScene() === "refreshing") {
      return new Promise(() => undefined);
    }
    return sceneWorkspaces();
  },
  // `--update` scenes set the answer before the app loads.
  check_update: () => (window as { __update?: unknown }).__update ?? null,
  in_app_update_check: () =>
    (window as { __inAppUpdate?: unknown }).__inAppUpdate ?? {
      status: "unavailable",
      current: "0.1.0",
      version: null,
      notes: null,
      url: null,
      reason: "Screenshot build",
    },
  // `--update` scenes: stop at 48% so the bar stays on the progress state,
  // or fail the download.
  install_app_update: (args) => {
    const channel = args.onProgress as { onmessage?: (value: unknown) => void } | undefined;
    if ((window as { __installScene?: string }).__installScene === "fail") {
      return new Promise((_, reject) =>
        window.setTimeout(() => reject({ kind: "update_failed", message: "Download failed: connection reset by peer" }), 300),
      );
    }
    window.setTimeout(() => channel?.onmessage?.({ phase: "downloading", downloaded: 18_874_368, total: 39_321_600 }), 300);
    return new Promise(() => undefined);
  },
  pr_detail: () => (pendingOwners() ? pendingOwnerDetail : detail),
  review_teams: () => {
    const current = pendingOwners() ? pendingOwnerDetail : detail;
    return { teams: current.mandatory_teams.length > 0 ? current.mandatory_teams : current.candidate_teams, owner_groups: current.owner_groups, source: "cache" };
  },
  review_owners: () => (pendingOwners() ? pendingOwnerDetail : detail),
  // The stored overview follows the row, the same way `set_pr_draft` refreshes
  // the cache. A later read must not put a draft flag back onto a PR that
  // was just marked ready.
  pr_overview: (args) => {
    const agree =
      (window as { __agreeDetail?: boolean }).__agreeDetail &&
      args.id === detailRowId &&
      (args.refresh === true || agreed);
    if (agree) {
      if (!agreed) {
        agreed = true;
        const row = rows.find((item) => item.id === detailRowId);
        if (row) {
          row.checks = "success";
          row.conflicts = false;
          row.review_decision = "approved";
          row.pending_reviewers = [];
          row.reviewers_requested = false;
          row.is_draft = false;
          row.updated_at = new Date().toISOString();
        }
        boot.sync.revision += 1;
        void emit(DATA_CHANGED_EVENT);
      }
      return {
        ...mergeableOverview,
        head_ref: "feature/479",
        approvals: 1,
        required_approvals: 1,
        review_decision: "approved",
        merge_state: "clean",
        mergeable: "mergeable",
        is_draft: false,
        reviewers: mergeableOverview.reviewers.slice(0, 1),
        fetched_at: "2026-11-19T12:00:00.000Z",
      };
    }
    const row = rows.find((item) => item.id === args.id);
    return { ...overviewFor(args.id), ...(row ? { is_draft: row.is_draft } : {}), fetched_at: new Date().toISOString() };
  },
  merge_pr: (args) => ({ ...overviewFor(args.id), state: "merged", fetched_at: new Date().toISOString() }),
  close_pull_requests: (args) => {
    const ids = Array.isArray(args.ids) ? args.ids : [];
    const comment = String(args.comment ?? "").trim();
    return ids.map((id) => {
      const row = rows.find((item) => item.id === Number(id));
      return {
        id: Number(id),
        repo: row?.repo ?? "acme/storefront",
        number: row?.number ?? 0,
        title: row?.title ?? "",
        outcome: "closed",
        comment_posted: comment.length > 0,
        message: null,
      };
    });
  },
  pr_branch_status: (args) =>
    (window as { __agreeDetail?: boolean }).__agreeDetail && args.id === detailRowId
      ? { ...branchFor(args.id), state: "up_to_date", behind_by: 0 }
      : branchFor(args.id),
  update_pr_branch: (args) => ({ overview: { ...baseOverviewFor(args.id), fetched_at: new Date().toISOString() }, branch: branchFixtures[1].branch }),
  list_mappings: () => [],
  app_info: () => ({
    version: "0.1.0",
    repository: "acme/pr-nexus",
    db_path: "/tmp/pr-nexus.db",
    log_dir: "/tmp/pr-nexus-logs",
    keyring_in_memory: false,
    os: "linux",
  }),
  load_preferences: () => ({
    review_requester: "Ada Park",
    min_bump_interval_hours: 4,
    bulk_bump_max_threads: 5,
    bump_broadcast: true,
    blocked_review_required_is_ready: true,
    ticket_key_regex: "[A-Z][A-Z0-9]+-\\d+",
    focused_interval_s: 300,
    unfocused_interval_s: 900,
    keep_closed_days: 14,
    live_updates: true,
    jira_base_url: jiraBaseUrl,
    notify_enabled: true,
    notify_review_requested: true,
    notify_ci_red: true,
    notify_approved: true,
    notify_changes_requested: true,
    notify_comment: false,
    bump_due_hours: 48,
    bump_due_working_days: true,
    review_sla_hours: 48,
    review_sla_working_days: false,
    review_request_warn_hours: 12,
    my_prs_wip_limit: null,
    bot_logins: [],
  }),
  set_pr_starred: (args) => {
    const row = rows.find((item) => item.id === args.prId);
    if (row) {
      row.starred = args.starred === true;
    }
    return args.starred === true;
  },
  pr_note: (args) => ({ pr_id: args.prId, note: notes[Number(args.prId)] ?? "", updated_at: notes[Number(args.prId)] ? stamp() : null }),
  set_pr_note: (args) => {
    notes[Number(args.prId)] = String(args.note ?? "").trim();
    return { pr_id: args.prId, note: notes[Number(args.prId)], updated_at: stamp() };
  },
  set_project_description: (args) => {
    const project = projects.find((item) => item.id === args.projectId)!;
    project.description = String(args.description ?? "").trim();
    return project;
  },
  add_jira_link: (args) => {
    const project = projects.find((item) => item.id === args.projectId)!;
    const link = jiraLink(args.link as JiraLinkInput);
    project.jira_links = [...project.jira_links, link];
    return link;
  },
  set_jira_links: (args) => {
    const project = projects.find((item) => item.id === args.projectId)!;
    project.jira_links = (args.links as JiraLinkInput[]).map(jiraLink);
    return project.jira_links;
  },
  remove_jira_link: (args) => {
    for (const project of projects) {
      project.jira_links = project.jira_links.filter((link) => link.id !== args.linkId);
    }
    return null;
  },
  list_project_rules: () => [],
  list_project_links: (args) =>
    rows.filter((row) => row.project_ids.includes(Number(args.projectId))).map((row) => ({ pr_id: row.id, source: "manual", rule_id: null })),
  rows_by_id: (args) => rows.filter((row) => (args.ids as number[]).includes(row.id)),
  review_targets: (args) => {
    if (pendingOwners()) {
      return pendingOwnerChoices;
    }
    const timing = (window as { __reviewTiming?: boolean }).__reviewTiming === true;
    if (args.cachedNames === false && timing) {
      const renamed = reviewChoices.map((choice) => ({
        ...choice,
        target: { ...choice.target, channel_name: "web-reviews-live" },
      }));
      return new Promise((resolve) => {
        (window as { __releaseReviewNames?: () => void }).__releaseReviewNames = () => resolve(renamed);
      });
    }
    return reviewChoices;
  },
  bulk_preview: (args) => {
    const request = args.request as BulkRequest;
    if ((window as { __batchNote?: boolean }).__batchNote === true) {
      return batchNotePreview(request);
    }
    if ((window as { __batchPending?: boolean }).__batchPending === true) {
      return batchPendingPreview(request);
    }
    if ((window as { __batchProgress?: boolean }).__batchProgress === true) {
      return batchProgressPreview(request);
    }
    const picked = rows.filter((item) => request.pr_ids.includes(item.id));
    const scene = (window as { __readyPreview?: boolean }).__readyPreview === true;
    const cleared = (window as { __ciCleared?: number[] }).__ciCleared ?? [];
    // Two drafts stay out of the message while their stored rollup is failure.
    // Marking ready clears the rollup only for the first of them.
    const blocked = scene ? picked.filter((item) => (item.id === 4 || item.id === 12) && !cleared.includes(item.id)) : [];
    const included = picked.filter((item) => !blocked.some((skip) => skip.id === item.id));
    const prs = included.map((item) => ({ pr_id: item.id, number: item.number, title: item.title, repo: item.repo }));
    const listed = included.length > 0 ? included : picked;
    const text = `Hello team\nCould someone please review these pull requests? (Ada Park)\n${listed
      .map((item) => `• \`${item.title}\`\nhttps://github.com/${item.repo}/pull/${item.number}`)
      .join("\n")}\nThanks!\n`;
    const target = request.target ?? reviewChoices[0].target;
    return {
      cards: included.length === 0
        ? []
        : [
            {
              target,
              messages: [{ action: "request", prs, text, permalink: null }],
              warnings: [],
              signed_in: true,
              single_top_level: true,
              can_switch: true,
              fingerprint: "fp-screenshot",
            },
          ],
      skipped: blocked.map((item) => ({
        pr: { pr_id: item.id, number: item.number, title: item.title, repo: item.repo },
        detail: "Blocked: check ci is fail",
      })),
      pr_warnings: picked.flatMap(draftWarnings),
    };
  },
  review_preview: (args) => {
    const target = args.target as ReviewTarget;
    const row = rows.find((item) => item.id === args.prId);
    return {
      target,
      action: "request",
      text: reviewText(row?.title ?? "", row ? `https://github.com/${row.repo}/pull/${row.number}` : ""),
      warnings: [],
      pr_warnings: row ? draftWarnings(row) : [],
      signed_in: true,
      bump_count: 0,
      permalink: null,
      broadcast: true,
    };
  },
  slack_search_targets: (args) => searchTargets(String(args.query ?? "")),
  slack_people: (args) =>
    (window as { __bulkRereview?: boolean }).__bulkRereview
      ? ((
          {
            kim: [{ github_login: "kim", team_id: "T0ACME0001", member_id: "U0ACME0008", display_name: "Kim Lee", workspace: "acme" }],
            alex: [{ github_login: "alex", team_id: "T0ACME0001", member_id: "U0ACME0009", display_name: "Alex Chen", workspace: "acme" }],
            sam: [{ github_login: "sam", team_id: "T0ACME0001", member_id: "U0ACME0011", display_name: "Sam Rivera", workspace: "acme" }],
          } as Record<string, unknown[]>
        )[String(args.login)] ?? [])
      : [],
  forget_slack_person: () => null,
  send_rereview_dm: (args) => {
    const target = args.target as ReviewTarget;
    const asked = rows.find((row) => row.id === args.prId)?.dismissed_reviews?.find((review) => review.login === args.login);
    if (asked) {
      asked.asked_at = new Date().toISOString();
    }
    return {
      slack: { requested_at: new Date().toISOString(), last_bumped_at: null, bump_count: 0, workspace: target.workspace, team_id: target.team_id ?? null, workspace_name: target.workspace_name ?? "", workspace_disabled: false, channel_id: target.channel_id, channel_name: target.channel_name, permalink: null, root_ts: "1700000000.000300", source: "app" },
      person: { github_login: String(args.login), team_id: target.team_id ?? "", member_id: target.channel_id, display_name: target.channel_name, workspace: target.workspace },
    };
  },
  slack_channel_names: (args) => (Array.isArray(args.channels) ? args.channels.map(() => null) : []),
  set_pr_draft: (args) => {
    const row = rows.find((item) => item.id === args.id);
    if (row) {
      row.is_draft = args.draft === true;
    }
    // The status read after a successful ready flip: one PR's checks are now
    // green, the other is still failing. Marking ready does not clear both.
    if ((window as { __readyPreview?: boolean }).__readyPreview && args.id === 4 && args.draft !== true) {
      const cleared = (window as { __ciCleared?: number[] }).__ciCleared ?? [];
      (window as { __ciCleared?: number[] }).__ciCleared = [...cleared, 4];
    }
    return {
      ...draftOverview,
      is_draft: args.draft === true,
      merge_state: args.draft === true ? "draft" : "blocked",
      fetched_at: new Date().toISOString(),
    };
  },
  pr_slack_context: (args) =>
    args.prId === draftRowId || args.prId === mergeableRowId || pendingOwners()
      ? []
      : (slackVariants[(window as { __slackVariant?: string }).__slackVariant ?? ""] ?? slackThreads),
  pr_slack_mentions: () => [],
  slack_request_messages: () => requestMessages(),
  edit_slack_request: (args) => {
    const found = requestMessages().find((message) => message.id === args.messageId);
    return found ? { ...found, text: args.text } : Promise.reject({ kind: "not_found", message: "This Slack request is not stored anymore." });
  },
};

/** Request messages for Edit Slack request; `__editRequests = "several"` adds a second channel. */
function requestMessages(): RequestMessage[] {
  const posted = new Date(Date.now() - 20 * 3_600_000).toISOString();
  const first: RequestMessage = {
    id: 1,
    workspace: "Acme",
    channel_id: "C0ACME0001",
    channel_name: "web-reviews",
    ts: "1700000000.000100",
    text: "Hello team\nCould someone please review `Add address autocomplete to checkout`?\nhttps://github.com/acme/storefront/pull/479\nThanks!",
    permalink: "https://acme.slack.com/archives/C0ACME0001/p1700000000000100",
    posted_at: posted,
    other_prs: 0,
    blocked: null,
  };
  if ((window as { __editRequests?: string }).__editRequests !== "several") {
    return [first];
  }
  return [
    first,
    { ...first, id: 2, workspace: "Acme Labs", channel_id: "C0ACMELAB2", channel_name: "platform-reviews", ts: "1700000400.000200", other_prs: 1 },
  ];
}

/** The backend's `slack::pr_warnings`: open drafts only. */
function draftWarnings(row: ListRow): PrWarning[] {
  return row.state === "open" && row.is_draft
    ? [{ kind: "draft", pr_id: row.id, number: row.number, message: `#${row.number} is still a draft. Reviewers may skip it until it's marked ready.` }]
    : [];
}

// `--pending-owners` opens #479 waiting on a second code-owner team.
if ((window as { __pendingOwners?: boolean }).__pendingOwners) {
  const row = rows.find((item) => item.id === detailRowId);
  if (row) {
    row.slack = null;
    row.review_decision = "review_required";
    row.reviewers_requested = true;
    row.merge_state = "blocked";
    row.checks = "success";
    row.conflicts = false;
    row.is_draft = false;
  }
}

// `--agree` starts #479 stale so a detail refresh can bring the row in line.
if ((window as { __agreeDetail?: boolean }).__agreeDetail) {
  const row = rows.find((item) => item.id === detailRowId);
  if (row) {
    row.checks = "failure";
    row.conflicts = true;
    row.review_decision = "review_required";
    row.slack = null;
    row.is_draft = false;
    row.created_at = new Date(Date.now() - 69 * 60 * 60 * 1000).toISOString();
  }
}

// `--slack-draft` scenes turn extra rows into drafts before the app loads.
for (const id of (window as { __extraDrafts?: number[] }).__extraDrafts ?? []) {
  const row = rows.find((item) => item.id === id);
  if (row) {
    row.is_draft = true;
  }
}

/** Plays an agent's MCP `set_pr_starred` + `set_pr_note` from the page, for the live-refresh screenshot. */
(window as { __agentStarAndNote?: (id: number, note: string) => Promise<void> }).__agentStarAndNote = async (id, note) => {
  const row = rows.find((item) => item.id === id);
  if (row) {
    row.starred = true;
  }
  notes[id] = note;
  boot.sync.revision += 1; // the backend bumps it on every agent write
  await emit(DATA_CHANGED_EVENT);
};

// `--review-age` adds To review rows at several ages, and a request time on the
// Checkout redesign row, which already has a Slack time. The default list is unchanged.
if ((window as { __reviewAge?: boolean }).__reviewAge) {
  const nowMs = Date.now();
  rows.push(...reviewAgeScene(nowMs));
  const checkout = rows.find((row) => row.number === 479);
  if (checkout) {
    checkout.review_wait = { at: new Date(nowMs - 90 * 60 * 1000).toISOString(), exact: true, basis: "request" };
  }
  boot.sync.message = `Synced · ${rows.length} pull requests`;
}


// `--follow-up-label` replaces the list with a long wait that has no Slack
// request, and one whose Slack request is due a follow-up.
if ((window as { __followUpLabel?: boolean }).__followUpLabel) {
  rows.splice(0, rows.length, ...followUpLabelScene());
  boot.sync.message = `Synced · ${rows.length} pull requests`;
}

// `--team-collision` replaces the list with two orgs that share a Platform team.
if ((window as { __teamCollision?: boolean }).__teamCollision) {
  const legacy = (window as { __teamCollisionLegacy?: boolean }).__teamCollisionLegacy === true;
  rows.splice(0, rows.length, ...teamCollisionScene(legacy));
  boot.sync.message = `Synced · ${rows.length} pull requests`;
}

// `--repo-filter` adds two repositories that share a name, and drops ticket chips.
if ((window as { __repoScene?: boolean }).__repoScene) {
  for (const project of projects) {
    project.jira_links = [];
  }
  const base = rows[0];
  if (base) {
    rows.push(
      { ...base, id: 90, number: 90, title: "Widgets on acme", repo: "acme/widgets", owner: "acme", project_ids: [1], slack: null },
      { ...base, id: 91, number: 91, title: "Widgets on labs", repo: "acme-labs/widgets", owner: "acme-labs", project_ids: [1], slack: null },
      { ...base, id: 92, number: 92, title: "Billing service", repo: "acme-labs/billing", owner: "acme-labs", project_ids: [2], slack: null },
    );
  }
}

// `--rereview` gives #482 an approval Kim gave and a push dismissed, so the row
// and the panel offer "Ask Kim to re-review" (§7.15). The default list is unchanged.
if ((window as { __rereview?: boolean }).__rereview) {
  const target = rows.find((row) => row.number === 482);
  if (target) {
    target.slack = null;
    target.review_decision = "review_required";
    target.dismissed_reviews = [
      { login: "kim", name: "Kim Lee", avatar_url: people.kim.avatar_url, dismissed_at: new Date(Date.now() - 2 * 60 * 60 * 1000).toISOString(), previous_state: "approved", asked_at: null },
    ];
  }
}

// `--bulk-rereview` gives #482 four approvals that a push dismissed, so the row
// and the panel offer one grouped "Ask 4 reviewers to re-review" (§7.15).
if ((window as { __bulkRereview?: boolean }).__bulkRereview) {
  const target = rows.find((row) => row.number === 482);
  if (target) {
    target.slack = null;
    target.review_decision = "review_required";
    const ago = (hours: number) => new Date(Date.now() - hours * 60 * 60 * 1000).toISOString();
    target.dismissed_reviews = [people.kim, people.alex, people.sam, people.pat].map((person, index) => ({
      login: person.login,
      name: person.name,
      avatar_url: person.avatar_url,
      dismissed_at: ago(3 - index * 0.1),
      previous_state: "approved",
      asked_at: null,
    }));
  }
}

mockWindows("main");
mockIPC((cmd, args) => handlers[cmd]?.((args ?? {}) as Record<string, unknown>) ?? null, { shouldMockEvents: true });

const root = document.getElementById("root");
if (!root) {
  throw new Error("root element missing");
}
function CrashForScreenshot(): never {
  throw new Error("The list could not be drawn.");
}

const crash = new URLSearchParams(window.location.search).get("crash") === "1";

createRoot(root).render(
  <StrictMode>
    <ErrorBoundary>{crash ? <CrashForScreenshot /> : <App />}</ErrorBoundary>
  </StrictMode>,
);

/**
 * Batch dialog scene: two channels. #479 and #131 go to #web-reviews and offer
 * the same two teams (one merged chip row); #77 and #79 go to #api-reviews with
 * different team choices (two labelled rows). Channel notes are appended like
 * the backend does.
 */
function batchNotePreview(request: BulkRequest) {
  const web = { workspace: "acme", team_id: "T0ACME0001", workspace_name: "Acme", channel_id: "C0ACME0001", channel_name: "web-reviews" };
  const apiChannel = { workspace: "acme", team_id: "T0ACME0001", workspace_name: "Acme", channel_id: "C0ACME0002", channel_name: "api-reviews" };
  const pick = (ids: number[]) =>
    rows
      .filter((item) => ids.includes(item.id) && request.pr_ids.includes(item.id))
      .map((item) => ({ pr_id: item.id, number: item.number, title: item.title, repo: item.repo }));
  const text = (prs: { number: number; title: string; repo: string }[], channel: string) => {
    const note = request.channel_notes?.find((item) => item.channel_id === channel)?.text.trim() ?? "";
    const body = `Hello team\nCould someone please review these pull requests?\n${prs
      .map((item) => `• \`${item.title}\`\nhttps://github.com/${item.repo}/pull/${item.number}`)
      .join("\n")}\nThanks!\n`;
    return note ? `${body.trimEnd()}\n\n${note}\n` : body;
  };
  const choice = (group_id: string, fallback: string) => request.group_choices?.find((item) => item.group_id === group_id)?.team ?? fallback;
  const webTeam = choice("web-owners", "acme/web-foundation");
  const cards = [];
  const groups = [];
  const webPrs = pick([2, 3]);
  if (webPrs.length > 0) {
    cards.push({ target: web, messages: [{ action: "request", prs: webPrs, text: text(webPrs, web.channel_id), permalink: null }], warnings: [], signed_in: true, single_top_level: false, can_switch: false, fingerprint: `fp-web-${webTeam}` });
    for (const item of webPrs) {
      groups.push({ pr_id: item.pr_id, number: item.number, group_id: "web-owners", pattern: "*", teams: ["acme/web-foundation", "acme/web-platform-staff"], selected: webTeam, hint: null, channel_id: web.channel_id, workspace: "acme" });
    }
  }
  const apiPrs = pick([5, 6]);
  if (apiPrs.length > 0) {
    cards.push({ target: apiChannel, messages: [{ action: "request", prs: apiPrs, text: text(apiPrs, apiChannel.channel_id), permalink: null }], warnings: [], signed_in: true, single_top_level: false, can_switch: false, fingerprint: "fp-api" });
    const sets: Record<number, [string, string[]]> = {
      5: ["auth-owners", ["acme/auth", "acme/platform"]],
      6: ["infra-owners", ["acme/infra", "acme/platform"]],
    };
    for (const item of apiPrs) {
      const [group_id, teams] = sets[item.pr_id];
      groups.push({ pr_id: item.pr_id, number: item.number, group_id, pattern: "*", teams, selected: choice(group_id, teams[0]), hint: null, channel_id: apiChannel.channel_id, workspace: "acme" });
    }
  }
  return { cards, groups, skipped: [], pr_warnings: [] };
}

/**
 * Batch dialog scene where the first plan comes from stored owners: four
 * drafts look unmapped until the live pass finds their team channels. The
 * live answer waits for `window.__releaseBatchProgress()`.
 */
function batchProgressPreview(request: BulkRequest) {
  const drafts = rows.filter((item) => [8, 9, 10, 11].includes(item.id) && request.pr_ids.includes(item.id));
  const prs = drafts.map((item) => ({ pr_id: item.id, number: item.number, title: item.title, repo: item.repo }));
  const warnings = drafts.map((item) => ({ kind: "draft" as const, pr_id: item.id, number: item.number, message: "" }));
  if (request.cached_names) {
    return {
      cards: [],
      skipped: prs.map((item) => ({ pr: item, detail: "No mapped channel for its teams. Request it alone, or send all to one channel." })),
      pr_warnings: warnings,
      owners_pending: true,
    };
  }
  const target = { workspace: "acme", team_id: "T0ACME0001", workspace_name: "Acme", channel_id: "C0ACME0003", channel_name: "mobile-reviews" };
  const text = `Hello team\nCould someone please review these pull requests?\n${drafts
    .map((item) => `• \`${item.title}\`\nhttps://github.com/${item.repo}/pull/${item.number}`)
    .join("\n")}\nThanks!\n`;
  const settled = {
    cards: [{ target, messages: [{ action: "request", prs, text, permalink: null }], warnings: [], signed_in: true, single_top_level: false, can_switch: false, fingerprint: "fp-progress" }],
    groups: prs.map((item) => ({ pr_id: item.pr_id, number: item.number, group_id: "mobile-owners", pattern: "*", teams: ["acme/mobile", "acme/mobile-staff"], selected: "acme/mobile", hint: null, channel_id: target.channel_id, workspace: "acme" })),
    skipped: [],
    pr_warnings: warnings,
  };
  return new Promise((resolve) => {
    (window as { __releaseBatchProgress?: () => void }).__releaseBatchProgress = () => resolve(settled);
  });
}

/**
 * Batch dialog scene: #479, #131 and #77 go to #web-reviews; #79 has checks
 * still running and is included by default unless left out.
 */
function batchPendingPreview(request: BulkRequest) {
  const web = { workspace: "acme", team_id: "T0ACME0001", workspace_name: "Acme", channel_id: "C0ACME0001", channel_name: "web-reviews" };
  const leftOut = request.exclude_pending?.includes(6) ?? false;
  const ids = leftOut ? [2, 3, 5] : [2, 3, 5, 6];
  const picked = rows.filter((item) => ids.includes(item.id) && request.pr_ids.includes(item.id));
  const prs = picked.map((item) => ({ pr_id: item.id, number: item.number, title: item.title, repo: item.repo }));
  const held = rows.find((item) => item.id === 6)!;
  const text = `Hello team\nCould someone please review these pull requests?\n${picked
    .map((item) => `• \`${item.title}\`\nhttps://github.com/${item.repo}/pull/${item.number}`)
    .join("\n")}\nThanks!\n`;
  return {
    cards: prs.length === 0 ? [] : [{ target: web, messages: [{ action: "request", prs, text, permalink: null }], warnings: [], signed_in: true, single_top_level: false, can_switch: false, fingerprint: `fp-pending-${leftOut}` }],
    skipped:
      leftOut && request.pr_ids.includes(6)
        ? [{ pr: { pr_id: 6, number: held.number, title: held.title, repo: held.repo }, detail: "Blocked: check ci is pending", pending_checks: ["ci"] }]
        : [],
    pr_warnings: !leftOut && request.pr_ids.includes(6) ? [{ kind: "pending", pr_id: 6, number: held.number, message: "#79 still has checks running." }] : [],
  };
}
