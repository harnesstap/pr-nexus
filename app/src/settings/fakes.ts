import type { Api, ReviewStats, StatsFilter, StatsPeriod, McpActivityEntry, McpCapability, McpClientId, McpClientState, McpOutcome, McpSettings, McpToolInfo, McpView, Preferences, SlackProposal, SlackWorkspace } from "../api";

/** The §7.12 defaults, as the backend returns them on a fresh database. */
export const DEFAULT_PREFERENCES: Preferences = {
  review_requester: "",
  min_bump_interval_hours: 24,
  bulk_bump_max_threads: 3,
  bump_broadcast: true,
  blocked_review_required_is_ready: true,
  ticket_key_regex: "([A-Z][A-Z0-9]+-\\d+)",
  focused_interval_s: 180,
  unfocused_interval_s: 900,
  keep_closed_days: 7,
  live_updates: true,
  jira_base_url: "",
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
};

type SettingsApi = Pick<
  Api,
  | "loadPreferences"
  | "savePreferences"
  | "listMappings"
  | "saveMapping"
  | "resetMapping"
  | "previewMappingImport"
  | "applyMappingImport"
  | "exportMapping"
  | "saveMappingFile"
  | "appInfo"
  | "checkUpdate"
  | "slackWorkspaces"
  | "slackChannelNames"
  | "pickMappingFile"
  | "mcpSettings"
  | "mcpTools"
  | "saveMcpSettings"
  | "mcpToken"
  | "regenerateMcpToken"
  | "mcpClientStates"
  | "mcpAddToClient"
  | "mcpOpenClientConfig"
  | "mcpActivity"
  | "clearMcpActivity"
  | "reviewStats"
  | "mcpSlackProposals"
  | "decideMcpSlackProposal"
  | "notificationPermission"
  | "requestNotificationPermission"
>;

export const FAKE_MCP_TOKEN = "pnx_0123456789abcdef0123456789abcdef0123456789abcdef0123456789ab7f3e";

/** An in-memory MCP server: enabling it "runs" on port 43117 unless a port is set. */
type FakeMcp = Pick<
  Api,
  | "mcpSettings"
  | "mcpTools"
  | "saveMcpSettings"
  | "mcpToken"
  | "regenerateMcpToken"
  | "mcpClientStates"
  | "mcpAddToClient"
  | "mcpOpenClientConfig"
  | "mcpActivity"
  | "clearMcpActivity"
  | "reviewStats"
  | "openExternal"
  | "slackWorkspaces"
  | "slackConnect"
  | "mcpSlackProposals"
  | "decideMcpSlackProposal"
>;

/** Made-up config paths under a fake home, one per client. */
export const FAKE_CLIENT_PATHS: Record<McpClientId, string> = {
  "claude-desktop": "~/Library/Application Support/Claude/claude_desktop_config.json",
  "claude-code": "~/.claude.json",
  cursor: "~/.cursor/mcp.json",
  vscode: "~/Library/Application Support/Code/User/mcp.json",
  codex: "~/.codex/config.toml",
  opencode: "~/.config/opencode/opencode.jsonc",
};

function sampleTools(category: McpCapability, rows: readonly (readonly [string, string])[], defaultsOn = true): McpToolInfo[] {
  return rows.map(([name, description]) => ({ name, description, category, defaults_on: defaultsOn }));
}

/**
 * The registry the screenshot harness and tests stand in for. Names match
 * the server; descriptions are the first sentence, shortened where the
 * real one is a paragraph. `mcp_tools` is the source in the app.
 */
export const SAMPLE_MCP_TOOLS: McpToolInfo[] = [
  ...sampleTools("reads", [
    ["list_profiles", "List PR Nexus profiles (id, name, active)."],
    ["list_projects", "List PR Nexus projects in display order."],
    ["get_project", "One project with its description, JIRA links, counts and a page of pull requests."],
    ["list_prs", "List synced pull requests, starred first, then most recently updated."],
    ["get_pr", "One pull request by PR Nexus id, including the private note and star."],
    ["get_review_stats", "Review statistics for the user's own pull requests."],
  ]),
  ...sampleTools("local_writes", [
    ["create_project", "Create a project, a named group of pull requests."],
    ["update_project", "Change a project's name, description or color."],
    ["archive_project", "Archive a project so it leaves the sidebar."],
    ["unarchive_project", "Bring an archived project back to the sidebar."],
    ["add_prs_to_project", "Link pull requests to a project by hand."],
    ["remove_prs_from_project", "Unlink pull requests from a project."],
    ["set_project_jira_links", "Replace all of a project's JIRA links."],
    ["add_jira_link", "Append one JIRA link to a project."],
    ["remove_jira_link", "Remove one JIRA link from a project."],
    ["set_pr_note", "Replace the user's private note on a pull request."],
    ["set_pr_starred", "Star or unstar a pull request."],
  ]),
  ...sampleTools("slack_reads", [
    ["slack_list_workspaces", "The Slack workspaces the user exposed to agents."],
    ["slack_resolve", "Turn a Slack link or ID into tool arguments."],
    ["slack_search_public", "Search Slack messages."],
    ["slack_search_channels", "Find channels by name or topic."],
    ["slack_search_users", "Find people by name, title or handle."],
    ["slack_list_user_channels", "Channels the user is a member of."],
    ["slack_read_channel", "Recent messages of one channel, newest first."],
    ["slack_read_thread", "A message and its replies."],
    ["slack_read_user_profile", "One person's name, title, time zone and status."],
    ["slack_get_reactions", "The emoji reactions on one message."],
    ["slack_list_channel_members", "Who is in one channel."],
    ["slack_search_emojis", "Custom emoji whose name matches a query."],
    ["slack_read_file", "The text of one file shared in Slack."],
    ["slack_read_canvas", "One canvas as Markdown."],
    ["slack_read_list", "The items of one Slack list."],
    ["slack_list_scheduled_messages", "The messages scheduled for later."],
  ]),
  ...sampleTools("slack_sends", [
    ["slack_send_message", "Send a message to a channel or a person."],
    ["slack_schedule_message", "Schedule a message for later."],
    ["slack_delete_scheduled_message", "Cancel a message scheduled for later."],
    ["slack_send_message_draft", "Save a draft without sending it."],
    ["slack_add_reaction", "Add an emoji reaction to a message."],
    ["slack_remove_reaction", "Remove the user's own emoji reaction from a message."],
    ["slack_get_proposal", "The state of a send this session asked for."],
    ["request_reviews", "Ask for reviews of the user's open pull requests on Slack."],
  ]),
  ...sampleTools(
    "slack_sends",
    [
      ["slack_create_canvas", "Create a Slack canvas from a title and Markdown."],
      ["slack_update_message", "Edit the text of a message the user posted."],
      ["slack_update_canvas", "Change an existing Slack canvas: insert, replace, delete or rename."],
    ],
  ),
];

/** Two made-up workspaces: `acme`, and `acme-labs` on an Enterprise Grid. */
export const FAKE_SLACK_WORKSPACES: SlackWorkspace[] = [
  { id: 1, team_name: "Acme", domain: "acme", user_name: "ada", signed_in: true, needs_sign_in: false, team_id: "T0ACME0001", enabled: true, priority: 0 },
  { id: 2, team_name: "Acme Labs", domain: "acme-labs", user_name: "ada", signed_in: true, needs_sign_in: false, team_id: "T0ACMELAB1", enabled: true, priority: 1 },
];

/** Settings screens other than Agents bring their own Slack sign-in fake. */
function withoutConnect(mcp: FakeMcp): Omit<FakeMcp, "slackConnect"> {
  const rest: Partial<FakeMcp> = { ...mcp };
  delete rest.slackConnect;
  return rest as Omit<FakeMcp, "slackConnect">;
}

/** A few minutes of an agent tidying up, newest first, relative to `now`. */
export function sampleActivity(now = new Date()): McpActivityEntry[] {
  const at = (minutes: number) => new Date(now.getTime() - minutes * 60_000).toISOString();
  const row = (id: number, minutes: number, tool: string, outcome: McpOutcome, summary: string, error: string | null = null): McpActivityEntry => ({
    id,
    at: at(minutes),
    client: "claude-code",
    tool,
    capability: tool.startsWith("slack_") ? "slack_reads" : tool.startsWith("list") || tool.startsWith("get") ? "reads" : "local_writes",
    outcome,
    summary,
    error,
  });
  return [
    row(7, 0, "set_pr_note", "allowed", "set note on acme/api#482"),
    row(6, 1, "set_pr_starred", "allowed", "starred acme/api#482"),
    row(5, 2, "add_prs_to_project", "allowed", "added 3 PRs to project 2"),
    row(4, 3, "remove_jira_link", "error", "removed a JIRA link from project 2", "Project 2 has no JIRA link ACME-9"),
    row(3, 26, "set_pr_starred", "denied", "starred PR id 482", "set_pr_starred is turned off in PR Nexus Settings → MCP server."),
    row(2, 27, "list_prs", "allowed", "listed pull requests"),
    row(1, 95, "list_projects", "allowed", "listed projects"),
  ];
}

/** Two Slack writes in `acme`: a message, then a reply in its thread. */
export function sampleSlackActivity(now = new Date()): McpActivityEntry[] {
  const at = (minutes: number) => new Date(now.getTime() - minutes * 60_000).toISOString();
  const base = { client: "claude-code", tool: "slack_send_message", capability: "slack_sends", outcome: "allowed" as const, error: null };
  return [
    {
      ...base,
      id: 12,
      at: at(0),
      summary: "replied in a thread in #release (auto-send)",
      link: "https://acme.slack.com/archives/C0123456789/p1700000500000200?thread_ts=1700000000.000100&cid=C0123456789",
    },
    { ...base, id: 11, at: at(4), summary: "sent a message in #release (auto-send)", link: "https://acme.slack.com/archives/C0123456789/p1700000000000100" },
    { ...base, id: 10, at: at(30), tool: "list_prs", capability: "reads", summary: "listed pull requests" },
  ];
}

const HOUR = 3_600;

/** Made-up review stats for tests and the preview; the period scales the counts. */
export function sampleReviewStats(days: StatsPeriod = 30, filter: StatsFilter = {}, now = new Date()): ReviewStats {
  const scale = days / 30;
  const n = (value: number) => Math.max(0, Math.round(value * scale));
  const repos = ["acme/api", "acme/web", "acme-labs/ml-pipeline"];
  const narrowed = Boolean(filter.repo || filter.org);
  const k = (value: number) => (narrowed ? Math.ceil(value / 2) : value);
  return {
    period_days: days,
    since: new Date(now.getTime() - days * 86_400_000).toISOString(),
    opened: k(n(24)),
    merged: k(n(19)),
    waiting: k(3),
    reminders: k(n(7)),
    first_review: { count: k(n(21)), median_secs: Math.round(2.6 * HOUR), average_secs: Math.round(5.1 * HOUR) },
    slack_to_first_review: { count: k(n(9)), median_secs: Math.round(1.4 * HOUR), average_secs: Math.round(2.2 * HOUR) },
    reviewers: [
      { target: { kind: "user", name: "grace" }, requests: k(n(14)), responded: k(n(12)), response_rate: 12 / 14, median_response_secs: Math.round(1.8 * HOUR) },
      { target: { kind: "team", name: "acme/platform" }, requests: k(n(9)), responded: k(n(8)), response_rate: 8 / 9, median_response_secs: Math.round(3.2 * HOUR) },
      { target: { kind: "slack_channel", name: "team-reviews" }, requests: k(n(9)), responded: k(n(7)), response_rate: 7 / 9, median_response_secs: Math.round(1.4 * HOUR) },
      { target: { kind: "user", name: "linus" }, requests: k(n(7)), responded: k(n(4)), response_rate: 4 / 7, median_response_secs: Math.round(9.5 * HOUR) },
      { target: { kind: "user", name: "margaret" }, requests: k(n(4)), responded: k(n(4)), response_rate: 1, median_response_secs: 40 * 60 },
    ],
    repos,
  };
}

export function fakeMcp(
  initial: Partial<McpSettings> = {},
  activity: McpActivityEntry[] = [],
  initialWorkspaces: SlackWorkspace[] = [],
  initialProposals: SlackProposal[] = [],
  initialClients: Partial<Record<McpClientId, McpClientState["status"]>> = {},
  tools: McpToolInfo[] = SAMPLE_MCP_TOOLS,
): FakeMcp {
  let clients = { ...initialClients };
  let log = [...activity];
  let proposals = [...initialProposals];
  let workspaces = [...initialWorkspaces];
  let settings: McpSettings = {
    enabled: false,
    reads: true,
    local_writes: false,
    slack_sends: false,
    slack_reads: false,
    slack_private_search: false,
    slack_workspaces: [],
    slack_auto_send_channels: [],
    slack_send_mode: "allowlist",
    slack_elicit: true,
    port: null,
    extra_allowed_hosts: [],
    disabled_tools: [],
    enabled_slack_send_tools: [],
    ...initial,
  };
  let token: string | null = settings.enabled ? FAKE_MCP_TOKEN : null;
  const view = (): McpView => {
    const port = settings.port ?? 43117;
    return {
      settings,
      status: settings.enabled
        ? { state: "running", url: `http://127.0.0.1:${port}/mcp`, port, error: null }
        : { state: "off", url: null, port: null, error: null },
      token_masked: token ? `pnx_••••••••••••${token.slice(-4)}` : null,
    };
  };
  const clientState = (client: McpClientId): McpClientState => {
    const status = clients[client] ?? "not_added";
    const shown = FAKE_CLIENT_PATHS[client];
    return { client, status, path: shown.replace(/^~/, "/Users/acme"), display_path: shown, exists: status !== "not_added" };
  };
  return {
    mcpSettings: () => Promise.resolve(view()),
    mcpTools: () => Promise.resolve(tools),
    slackWorkspaces: () => Promise.resolve(workspaces),
    // Signing in again grants every scope to the first workspace missing some.
    slackConnect: () => {
      const stale = workspaces.find((ws) => (ws.scopes_missing ?? []).length > 0) ?? workspaces[0];
      if (!stale) {
        return Promise.reject(new Error("No workspace"));
      }
      const fresh = { ...stale, scopes_missing: [] };
      workspaces = workspaces.map((ws) => (ws.team_id === fresh.team_id ? fresh : ws));
      return Promise.resolve(fresh);
    },
    saveMcpSettings: (next) => {
      settings = { ...next };
      token ??= settings.enabled ? FAKE_MCP_TOKEN : null;
      return Promise.resolve(view());
    },
    mcpToken: () => {
      token ??= FAKE_MCP_TOKEN;
      return Promise.resolve(token);
    },
    mcpClientStates: () =>
      settings.enabled
        ? Promise.resolve(
            (Object.keys(FAKE_CLIENT_PATHS) as McpClientId[]).map((client) => clientState(client)),
          )
        : Promise.reject(new Error("Turn the server on first")),
    mcpAddToClient: (client) => {
      if (clients[client] === "unreadable") {
        return Promise.reject(new Error(`${FAKE_CLIENT_PATHS[client]} has a syntax error; left unchanged.`));
      }
      clients = { ...clients, [client]: "added" };
      return Promise.resolve(clientState(client));
    },
    mcpOpenClientConfig: () => Promise.resolve(),
    regenerateMcpToken: () => {
      token = FAKE_MCP_TOKEN.slice(0, -4) + "c0de";
      clients = Object.fromEntries(Object.entries(clients).map(([id, status]) => [id, status === "added" ? "outdated" : status]));
      return Promise.resolve(view());
    },
    openExternal: () => Promise.resolve(),
    mcpActivity: (outcome) => Promise.resolve(log.filter((entry) => !outcome || entry.outcome === outcome)),
    clearMcpActivity: () => {
      const removed = log.length;
      log = [];
      return Promise.resolve(removed);
    },
    reviewStats: (days, filter) => Promise.resolve({ stats: sampleReviewStats(days, filter), fetched_at: new Date().toISOString(), partial: false }),
    mcpSlackProposals: () => Promise.resolve([...proposals].reverse()),
    decideMcpSlackProposal: (id, approve) => {
      const found = proposals.find((p) => p.id === id);
      if (!found || found.status !== "pending") {
        return Promise.reject(new Error(`Proposal ${id} is not waiting`));
      }
      const decided: SlackProposal = approve
        ? { ...found, status: "sent", result: { ok: true, ts: "1767225600.000100" }, decided_at: new Date().toISOString() }
        : { ...found, status: "rejected", decided_at: new Date().toISOString() };
      proposals = proposals.map((p) => (p.id === id ? decided : p));
      return Promise.resolve(decided);
    },
  };
}

/** In-memory Settings endpoints for tests and the browser preview. */
export function fakeSettingsApi(overrides: Partial<SettingsApi> = {}): SettingsApi {
  return {
    loadPreferences: () => Promise.resolve(DEFAULT_PREFERENCES),
    savePreferences: (prefs) => Promise.resolve(prefs),
    listMappings: () => Promise.resolve([]),
    saveMapping: () => Promise.resolve(),
    resetMapping: () => Promise.resolve(true),
    previewMappingImport: () => Promise.resolve({ added: [], changed: [], unchanged: 0, user_shadowed: [] }),
    applyMappingImport: () => Promise.resolve({ rows: 0 }),
    exportMapping: () => Promise.resolve(""),
    saveMappingFile: (_csv, fileName) => Promise.resolve(fileName),
    appInfo: () =>
      Promise.resolve({
        version: "0.1.0",
        repository: "acme/pr-nexus",
        db_path: "/Users/ada/Library/Application Support/pr-nexus/pr-nexus.db",
        log_dir: "/Users/ada/Library/Logs/pr-nexus",
        keyring_in_memory: false,
        os: "macos",
      }),
    checkUpdate: () => Promise.resolve(null),
    pickMappingFile: () => Promise.resolve(null),
    slackChannelNames: (channels) => Promise.resolve(channels.map(() => null)),
    ...withoutConnect(fakeMcp()),
    slackWorkspaces: () => Promise.resolve([]),
    notificationPermission: () => Promise.resolve("granted"),
    requestNotificationPermission: () => Promise.resolve("granted"),
    ...overrides,
  };
}
