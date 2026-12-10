//! What the Settings → Agents (MCP) tab saves.

use pr_nexus_core::settings;
use pr_nexus_core::store::Store;
use serde::{Deserialize, Serialize};

use super::hosts;
use crate::error::AppError;
use crate::profiles::StoreSlot;
use pr_nexus_core::profiles::SEND_POLICY_KEY;

/// Settings key holding [`McpSettings`] as JSON.
pub const SETTINGS_KEY: &str = "mcp.server";

/// What a tool needs to run. Each has its own toggle in Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// Read projects and pull requests.
    Reads,
    /// Change local data: projects, links, notes, stars.
    LocalWrites,
    /// Send, schedule or draft Slack messages and add reactions. Whether
    /// each one waits for the user's approval follows [`SlackSendMode`].
    SlackSends,
    /// Search and read Slack through each exposed workspace's official
    /// MCP session (public channels and the user's own channels).
    SlackReads,
    /// Search private channels and DMs too (`slack_search_public_and_private`).
    SlackPrivateSearch,
}

impl Capability {
    /// Whether this build has any tool for it. The UI shows the others as
    /// "coming soon" and the server refuses them whatever is saved.
    pub fn available(self) -> bool {
        matches!(
            self,
            Capability::Reads
                | Capability::LocalWrites
                | Capability::SlackSends
                | Capability::SlackReads
                | Capability::SlackPrivateSearch
        )
    }
}

/// Which Slack writes from agents wait for the user's approval.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlackSendMode {
    /// Every write waits for approval; the allowlist is ignored.
    ApproveAll,
    /// Every write goes out at once, with no proposal to approve.
    Automatic,
    /// Writes to `slack_auto_send_channels` go out at once unless the
    /// session read another workspace; the rest wait. The default, so
    /// settings saved before the modes existed keep their behavior.
    #[default]
    Allowlist,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpSettings {
    /// Master switch: the server runs only while this is on.
    pub enabled: bool,
    pub reads: bool,
    pub local_writes: bool,
    pub slack_sends: bool,
    pub slack_reads: bool,
    pub slack_private_search: bool,
    /// Team IDs (`T…`) of the Slack workspaces agents may see. Empty by
    /// default: turning Slack reads on exposes nothing until one is ticked.
    pub slack_workspaces: Vec<String>,
    /// Qualified channel IDs (`T…/C…`, `E…/C…`) where Slack sends go out
    /// without asking, unless the session read another workspace. Empty
    /// by default: every send waits for approval.
    pub slack_auto_send_channels: Vec<String>,
    /// How Slack writes are approved. Missing in older saves, which read
    /// as [`SlackSendMode::Allowlist`].
    pub slack_send_mode: SlackSendMode,
    /// Ask in the agent (MCP elicitation) before holding a write for
    /// approval in PR Nexus, when the client supports it. On by default,
    /// older saves included.
    pub slack_elicit: bool,
    /// Fixed port on 127.0.0.1; `None` picks a free one at each start.
    pub port: Option<u16>,
    /// Hostnames (or an IPv4 address), optionally `host:port`, whose Host
    /// and Origin headers are allowed besides `127.0.0.1`, `localhost`,
    /// and `[::1]`. Empty by default. `*` is not accepted.
    pub extra_allowed_hosts: Vec<String>,
    /// Tool names the user switched off. Empty by default, including
    /// settings saved before per-tool switches, so a tool that defaults on
    /// stays on. Turning a capability off does not change this list.
    pub disabled_tools: Vec<String>,
    /// Kept for compatibility with settings saved before every Slack send
    /// tool defaulted on: it named the send tools outside
    /// [`SLACK_SEND_BASELINE`] the user had switched on. Every send tool
    /// now defaults on, so this list no longer changes anything; a tool is
    /// off only when named in [`McpSettings::disabled_tools`].
    pub enabled_slack_send_tools: Vec<String>,
    /// Every Slack send tool defaults on, tools added in later releases
    /// included; one is off only when named in
    /// [`McpSettings::disabled_tools`]. Read from
    /// [`SLACK_SEND_DEFAULTS_KEY`], not from the saved settings, so a save
    /// from Settings never changes it. Set when the first Slack workspace
    /// is connected and no MCP settings were saved before (§10.1.1).
    #[serde(skip)]
    pub slack_send_tools_default_on: bool,
}

/// Slack send tools that existed when per-tool switches shipped. Kept so
/// the saved format and its documentation stay readable; it no longer
/// decides a default, because every Slack send tool defaults on, tools
/// added in later releases included (§9, §10.1.3).
pub const SLACK_SEND_BASELINE: &[&str] = &[
    "request_reviews",
    "slack_add_reaction",
    "slack_get_proposal",
    "slack_schedule_message",
    "slack_send_message",
    "slack_send_message_draft",
];

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            reads: true,
            local_writes: false,
            slack_sends: false,
            slack_reads: false,
            slack_private_search: false,
            slack_workspaces: Vec::new(),
            slack_auto_send_channels: Vec::new(),
            slack_send_mode: SlackSendMode::default(),
            slack_elicit: true,
            port: None,
            extra_allowed_hosts: Vec::new(),
            disabled_tools: Vec::new(),
            enabled_slack_send_tools: Vec::new(),
            slack_send_tools_default_on: false,
        }
    }
}

impl McpSettings {
    /// Whether tools needing `capability` are listed and callable, before
    /// the per-tool switch.
    pub fn allows(&self, capability: Capability) -> bool {
        capability.available()
            && match capability {
                Capability::Reads => self.reads,
                Capability::LocalWrites => self.local_writes,
                // §10.1.2 and §10.1.3: both need Slack reads. Turning reads
                // off saves only that switch and leaves these as they were.
                Capability::SlackSends => self.slack_reads && self.slack_sends,
                Capability::SlackReads => self.slack_reads,
                Capability::SlackPrivateSearch => self.slack_reads && self.slack_private_search,
            }
    }

    /// The per-tool switch, ignoring the capability master. A capability
    /// that is off leaves this as the user set it.
    pub fn tool_selected(&self, _capability: Capability, name: &str) -> bool {
        !self.disabled_tools.iter().any(|tool| tool == name)
    }

    /// Listed and callable: the capability is on and the tool is selected.
    pub fn allows_tool(&self, capability: Capability, name: &str) -> bool {
        self.allows(capability) && self.tool_selected(capability, name)
    }

    /// Clears what this build cannot do, so a saved `true` never outlives
    /// the toggle being disabled.
    pub fn normalized(mut self) -> Self {
        self.local_writes &= Capability::LocalWrites.available();
        self.slack_sends &= Capability::SlackSends.available();
        self.slack_private_search &= Capability::SlackPrivateSearch.available();
        self.slack_workspaces.retain(|team| !team.trim().is_empty());
        self.slack_workspaces.sort();
        self.slack_workspaces.dedup();
        for channel in &mut self.slack_auto_send_channels {
            *channel = channel.trim().to_owned();
        }
        self.slack_auto_send_channels.retain(|channel| {
            super::slack::ids::parse(channel).is_some_and(|id| id.qualifier.is_some())
        });
        self.slack_auto_send_channels.sort();
        self.slack_auto_send_channels.dedup();
        if self.port == Some(0) {
            self.port = None;
        }
        self.extra_allowed_hosts = hosts::normalize(&self.extra_allowed_hosts);
        tidy_names(&mut self.disabled_tools);
        tidy_names(&mut self.enabled_slack_send_tools);
        self.enabled_slack_send_tools
            .retain(|name| !self.disabled_tools.contains(name));
        self
    }
}

fn tidy_names(names: &mut Vec<String>) {
    for name in names.iter_mut() {
        *name = name.trim().to_owned();
    }
    names.retain(|name| !name.is_empty());
    names.sort();
    names.dedup();
}

/// The Slack part of [`McpSettings`], kept per profile (§8.4) under
/// [`pr_nexus_core::profiles::SEND_POLICY_KEY`]: which workspaces agents
/// see and how their writes are approved. The rest is app-wide.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SendPolicy {
    pub slack_workspaces: Vec<String>,
    pub slack_auto_send_channels: Vec<String>,
    pub slack_send_mode: SlackSendMode,
    pub slack_elicit: bool,
}

impl Default for SendPolicy {
    fn default() -> Self {
        Self::of(&McpSettings::default())
    }
}

impl SendPolicy {
    fn of(settings: &McpSettings) -> Self {
        Self {
            slack_workspaces: settings.slack_workspaces.clone(),
            slack_auto_send_channels: settings.slack_auto_send_channels.clone(),
            slack_send_mode: settings.slack_send_mode,
            slack_elicit: settings.slack_elicit,
        }
    }

    fn apply(self, settings: &mut McpSettings) {
        settings.slack_workspaces = self.slack_workspaces;
        settings.slack_auto_send_channels = self.slack_auto_send_channels;
        settings.slack_send_mode = self.slack_send_mode;
        settings.slack_elicit = self.slack_elicit;
    }
}

fn read<T: serde::de::DeserializeOwned>(store: &Store, key: &str) -> Result<Option<T>, AppError> {
    let Some(entry) = store.get_setting(key.to_owned())? else {
        return Ok(None);
    };
    serde_json::from_str(&entry.value_json)
        .map(Some)
        .map_err(|err| AppError::new("internal", format!("decode {key}: {err}")))
}

/// The app-wide settings with the active profile's send policy. The
/// default profile's policy falls back to what was saved before profiles.
pub fn load(store: &StoreSlot) -> Result<McpSettings, AppError> {
    let mut settings: McpSettings = read(store.home(), SETTINGS_KEY)?.unwrap_or_default();
    settings.slack_send_tools_default_on =
        read::<bool>(store.home(), SLACK_SEND_DEFAULTS_KEY)?.unwrap_or(false);
    match read::<SendPolicy>(store.get(), SEND_POLICY_KEY)? {
        Some(policy) => policy.apply(&mut settings),
        None if store.is_home() => {}
        None => SendPolicy::default().apply(&mut settings),
    }
    Ok(settings.normalized())
}

/// Saves the app-wide part for every profile and the send policy for the
/// active one only.
pub fn save(store: &StoreSlot, value: &McpSettings) -> Result<McpSettings, AppError> {
    let value = value.clone().normalized();
    if value.port.is_some_and(|port| port < 1024) {
        return Err(AppError::new(
            "validation",
            "Pick a port from 1024 to 65535, or leave it empty for any free port.",
        ));
    }
    let mut global = value.clone();
    // The default profile's pre-profiles policy stays where it was, so a
    // profile without its own policy never picks up another one's.
    if let Some(home) = read::<McpSettings>(store.home(), SETTINGS_KEY)? {
        SendPolicy::of(&home).apply(&mut global);
    } else {
        SendPolicy::default().apply(&mut global);
    }
    settings::put_json(store.home(), SETTINGS_KEY, &global)?;
    settings::put_json(store.get(), SEND_POLICY_KEY, &SendPolicy::of(&value))?;
    let mut value = value;
    value.slack_send_tools_default_on =
        read::<bool>(store.home(), SLACK_SEND_DEFAULTS_KEY)?.unwrap_or(false);
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_search_and_sends_stop_when_slack_reads_is_off() {
        let on = McpSettings {
            slack_reads: true,
            slack_private_search: true,
            slack_sends: true,
            ..McpSettings::default()
        };
        assert!(on.allows(Capability::SlackPrivateSearch));
        assert!(on.allows(Capability::SlackSends));
        let reads_off = McpSettings {
            slack_reads: false,
            ..on
        };
        assert!(!reads_off.allows(Capability::SlackPrivateSearch));
        assert!(!reads_off.allows(Capability::SlackSends));
    }

    #[test]
    fn older_saves_keep_the_allowlist_mode_and_channels() {
        let saved: McpSettings = serde_json::from_str(
            r#"{"enabled":true,"slack_sends":true,"slack_auto_send_channels":["T0ACME0001/C0123456789"]}"#,
        )
        .unwrap();
        let saved = saved.normalized();
        assert_eq!(saved.slack_send_mode, SlackSendMode::Allowlist);
        assert_eq!(saved.slack_auto_send_channels, ["T0ACME0001/C0123456789"]);
        assert_eq!(
            McpSettings::default().slack_send_mode,
            SlackSendMode::Allowlist
        );
    }

    #[test]
    fn the_mode_round_trips_in_snake_case() {
        let value = McpSettings {
            slack_send_mode: SlackSendMode::ApproveAll,
            ..McpSettings::default()
        };
        let json = serde_json::to_value(&value).unwrap();
        assert_eq!(json["slack_send_mode"], "approve_all");
        let back: McpSettings = serde_json::from_value(json).unwrap();
        assert_eq!(back, value);
    }

    #[test]
    fn extra_allowed_hosts_default_empty_and_drop_invalid_entries() {
        let saved: McpSettings = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        assert!(saved.normalized().extra_allowed_hosts.is_empty());
        let noisy = McpSettings {
            extra_allowed_hosts: vec![
                " Host.Docker.Internal ".into(),
                "*".into(),
                "http://host.docker.internal".into(),
                "host.docker.internal/mcp".into(),
            ],
            ..McpSettings::default()
        }
        .normalized();
        assert_eq!(
            noisy.extra_allowed_hosts,
            vec!["host.docker.internal".to_owned()]
        );
    }

    /// An upgrader who had every Slack send tool on, with settings saved
    /// before `slack_create_canvas` and `slack_update_message` existed.
    fn upgrader() -> McpSettings {
        serde_json::from_str::<McpSettings>(
            r#"{"enabled":true,"reads":true,"slack_reads":true,"slack_sends":true}"#,
        )
        .unwrap()
        .normalized()
    }

    #[test]
    fn an_upgrader_with_every_send_tool_on_gets_the_new_send_tools_on() {
        let saved = upgrader();
        assert!(saved.disabled_tools.is_empty());
        assert!(saved.enabled_slack_send_tools.is_empty());
        assert!(!saved.slack_send_tools_default_on, "existing install");
        for tool in [
            "slack_send_message",
            "slack_create_canvas",
            "slack_update_message",
        ] {
            assert!(saved.tool_selected(Capability::SlackSends, tool), "{tool}");
            assert!(saved.allows_tool(Capability::SlackSends, tool), "{tool}");
        }
        // The category switches are unchanged: still what was saved.
        assert!(saved.slack_reads && saved.slack_sends);
    }

    #[test]
    fn an_explicit_off_persists_across_an_upgrade() {
        // Switched off on this version (a default-on tool goes to
        // disabled_tools), then upgraded again.
        let mut saved = upgrader();
        saved.disabled_tools = vec!["slack_update_message".into()];
        let json = serde_json::to_string(&saved).unwrap();
        let reloaded: McpSettings = serde_json::from_str(&json).unwrap();
        let reloaded = reloaded.normalized();
        assert!(!reloaded.tool_selected(Capability::SlackSends, "slack_update_message"));
        assert!(reloaded.tool_selected(Capability::SlackSends, "slack_create_canvas"));
        assert!(reloaded.tool_selected(Capability::SlackSends, "slack_send_message"));
    }

    #[test]
    fn a_future_send_tool_defaults_on() {
        let saved = upgrader();
        assert!(saved.tool_selected(Capability::SlackSends, "slack_future_send"));
        assert!(saved.allows_tool(Capability::SlackSends, "slack_future_send"));
        let off = McpSettings {
            disabled_tools: vec!["slack_future_send".into()],
            ..saved.clone()
        };
        assert!(!off.tool_selected(Capability::SlackSends, "slack_future_send"));

        // The capability stays the master. The per-tool choice is unchanged.
        let category_off = McpSettings {
            slack_sends: false,
            ..saved
        };
        assert!(category_off.tool_selected(Capability::SlackSends, "slack_send_message"));
        assert!(!category_off.allows_tool(Capability::SlackSends, "slack_send_message"));
        assert!(category_off.tool_selected(Capability::SlackSends, "slack_future_send"));
        assert!(!category_off.allows_tool(Capability::SlackSends, "slack_future_send"));
    }

    #[test]
    fn tool_lists_trim_sort_and_let_disabled_win() {
        let noisy = McpSettings {
            disabled_tools: vec![
                " list_projects ".into(),
                "list_projects".into(),
                String::new(),
            ],
            enabled_slack_send_tools: vec![
                "slack_future_send".into(),
                "list_projects".into(),
                " slack_future_send ".into(),
            ],
            ..McpSettings::default()
        }
        .normalized();
        assert_eq!(noisy.disabled_tools, vec!["list_projects".to_owned()]);
        assert_eq!(
            noisy.enabled_slack_send_tools,
            vec!["slack_future_send".to_owned()]
        );
    }

    #[test]
    fn slack_send_baseline_is_sorted_and_lists_the_first_send_tools() {
        let mut sorted = SLACK_SEND_BASELINE.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted, SLACK_SEND_BASELINE);
        assert_eq!(
            SLACK_SEND_BASELINE,
            [
                "request_reviews",
                "slack_add_reaction",
                "slack_get_proposal",
                "slack_schedule_message",
                "slack_send_message",
                "slack_send_message_draft",
            ]
        );
    }
}

/// Settings key saying a Slack workspace was connected after this version
/// shipped. Written once, before the first such workspace is stored.
pub const SLACK_CONNECTED_SINCE_KEY: &str = "mcp.slack_connected_since_send_defaults";

/// Settings key holding `true` when every Slack send tool defaults on.
pub const SLACK_SEND_DEFAULTS_KEY: &str = "mcp.slack_send_tools_default_on";

/// Whether any profile has a Slack workspace stored, kept history rows
/// included.
fn any_slack_workspace(state: &crate::state::AppState) -> Result<bool, AppError> {
    for profile in state.profiles.registry().profiles {
        let accounts = state.profiles.store(&profile.id)?.list_accounts()?;
        if accounts
            .iter()
            .any(|account| account.kind == pr_nexus_core::domain::AccountKind::Slack)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Call before a Slack workspace is stored (§10.1.1). When this is the
/// first Slack workspace in every profile, decide once whether the Slack
/// send tools default on: only when no MCP settings were saved before,
/// because a saved `mcp.server` cannot tell a user who never touched the
/// tool switches from one who did. Existing workspaces keep their rule.
pub fn note_slack_workspace_added(state: &crate::state::AppState) -> Result<(), AppError> {
    let store = &state.store;
    if read::<bool>(store.home(), SLACK_CONNECTED_SINCE_KEY)?.is_some() {
        return Ok(());
    }
    if any_slack_workspace(state)? {
        // Slack was connected before: remember it, so removing every
        // workspace and adding one later does not count as new.
        return settings::put_json(store.home(), SLACK_CONNECTED_SINCE_KEY, &false)
            .map_err(Into::into);
    }
    let untouched = store.home().get_setting(SETTINGS_KEY.to_owned())?.is_none();
    settings::put_json(store.home(), SLACK_CONNECTED_SINCE_KEY, &true)?;
    if untouched {
        settings::put_json(store.home(), SLACK_SEND_DEFAULTS_KEY, &true)?;
        // The "Slack sends" category too, so those tools can be used. The
        // approval, elicitation and auto-send rules are untouched.
        let settings = McpSettings {
            slack_reads: true,
            slack_sends: true,
            ..McpSettings::default()
        };
        settings::put_json(store.home(), SETTINGS_KEY, &settings)?;
    }
    Ok(())
}

/// A Slack workspace that is about to be stored (or was just stored in
/// demo mode), by team ID. On the new-default path, a workspace connected
/// for the first time is ticked under "Workspaces agents may read" in the
/// active profile, later workspaces included (§10.1.2). A workspace that is
/// already stored (signing in again) keeps the user's choice, so unticking
/// it sticks. Old-rule installs never tick a workspace by themselves.
pub fn expose_new_slack_workspace(
    state: &crate::state::AppState,
    team_id: &str,
) -> Result<(), AppError> {
    let store = &state.store;
    if !read::<bool>(store.home(), SLACK_SEND_DEFAULTS_KEY)?.unwrap_or(false) {
        return Ok(());
    }
    let team_id = team_id.trim();
    if team_id.is_empty() || slack_workspace_stored(state, team_id)? {
        return Ok(());
    }
    let mut policy = match read::<SendPolicy>(store.get(), SEND_POLICY_KEY)? {
        Some(policy) => policy,
        None if store.is_home() => {
            SendPolicy::of(&read::<McpSettings>(store.home(), SETTINGS_KEY)?.unwrap_or_default())
        }
        None => SendPolicy::default(),
    };
    if policy.slack_workspaces.iter().any(|team| team == team_id) {
        return Ok(());
    }
    policy.slack_workspaces.push(team_id.to_owned());
    settings::put_json(store.get(), SEND_POLICY_KEY, &policy)?;
    Ok(())
}

/// Whether the active profile already has this Slack team stored, kept
/// history rows included.
fn slack_workspace_stored(state: &crate::state::AppState, team_id: &str) -> Result<bool, AppError> {
    Ok(state.store.list_accounts()?.iter().any(|account| {
        account.kind == pr_nexus_core::domain::AccountKind::Slack
            && account.slack_team_id() == Some(team_id)
    }))
}

#[cfg(test)]
mod first_workspace_tests {
    use chrono::Utc;
    use pr_nexus_core::domain::{Account, AccountId, AccountKind, AuthMode};

    use super::*;
    use crate::state::AppState;

    fn slack(team: &str) -> Account {
        Account {
            id: AccountId(0),
            kind: AccountKind::Slack,
            display_name: "Acme".into(),
            host: "acme.slack.com".into(),
            external_id: format!("{team}:U0ADA"),
            slack_workspace: Some("acme".into()),
            login: "ada".into(),
            auth_mode: AuthMode::SlackMcpOauth,
            keychain_key: None,
            created_at: Utc::now(),
        }
    }

    fn flag(state: &AppState) -> bool {
        load(&state.store).unwrap().slack_send_tools_default_on
    }

    #[test]
    fn the_first_slack_workspace_turns_every_send_tool_on() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("test.db"), false);
        note_slack_workspace_added(&state).unwrap();
        state.store.upsert_account(slack("T0ACME0001")).unwrap();
        assert!(flag(&state));
        let settings = load(&state.store).unwrap();
        assert!(settings.slack_sends, "the Slack sends category is on too");
        assert!(settings.slack_reads, "Slack reads is on too");
        assert_eq!(settings.slack_send_mode, SlackSendMode::Allowlist);
        assert!(settings.slack_auto_send_channels.is_empty());
        for tool in [
            "slack_send_message",
            "slack_create_canvas",
            "slack_update_message",
            "slack_future_send",
        ] {
            assert!(
                settings.tool_selected(Capability::SlackSends, tool),
                "{tool}"
            );
        }
        // The user can still switch one tool or the category off, and that
        // choice is kept.
        let off = McpSettings {
            slack_sends: false,
            disabled_tools: vec!["slack_create_canvas".into()],
            ..settings
        };
        let off = save(&state.store, &off).unwrap();
        assert!(!off.slack_sends);
        assert!(!off.tool_selected(Capability::SlackSends, "slack_create_canvas"));
        note_slack_workspace_added(&state).unwrap();
        assert!(!load(&state.store).unwrap().slack_sends);

        // A second workspace changes nothing.
        note_slack_workspace_added(&state).unwrap();
        assert!(flag(&state));
    }

    /// Connects `team` the way `slack_connect` does: decide, tick, store.
    fn connect(state: &AppState, team: &str) {
        note_slack_workspace_added(state).unwrap();
        expose_new_slack_workspace(state, team).unwrap();
        state.store.upsert_account(slack(team)).unwrap();
    }

    fn ticked(state: &AppState) -> Vec<String> {
        load(&state.store).unwrap().slack_workspaces
    }

    #[test]
    fn the_new_default_path_ticks_each_newly_connected_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("test.db"), false);
        connect(&state, "T0ACME0001");
        assert_eq!(ticked(&state), ["T0ACME0001"]);
        connect(&state, "T0ACMELAB1");
        assert_eq!(ticked(&state), ["T0ACME0001", "T0ACMELAB1"]);

        // The user unticks the first workspace.
        let settings = load(&state.store).unwrap();
        let unticked = McpSettings {
            slack_workspaces: vec!["T0ACMELAB1".into()],
            ..settings
        };
        save(&state.store, &unticked).unwrap();
        // Signing in to it again does not tick it again.
        connect(&state, "T0ACME0001");
        assert_eq!(ticked(&state), ["T0ACMELAB1"]);
    }

    #[test]
    fn the_old_rule_never_ticks_a_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("test.db"), false);
        state.store.upsert_account(slack("T0ACME0001")).unwrap();
        connect(&state, "T0ACMELAB1");
        assert!(!flag(&state));
        assert!(ticked(&state).is_empty());
    }

    #[test]
    fn a_workspace_connected_before_keeps_the_baseline() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("test.db"), false);
        state.store.upsert_account(slack("T0ACME0001")).unwrap();
        note_slack_workspace_added(&state).unwrap();
        assert!(!flag(&state));
        assert!(!load(&state.store).unwrap().slack_sends);
        // Even after removing it and adding another one.
        let id = state.store.list_accounts().unwrap()[0].id;
        state.store.delete_account(id).unwrap();
        note_slack_workspace_added(&state).unwrap();
        assert!(!flag(&state));
    }

    #[test]
    fn saved_mcp_settings_keep_the_baseline_for_a_first_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("test.db"), false);
        save(&state.store, &McpSettings::default()).unwrap();
        note_slack_workspace_added(&state).unwrap();
        assert!(!flag(&state));
        assert!(!load(&state.store).unwrap().slack_sends);
    }

    #[test]
    fn a_save_from_settings_does_not_change_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::for_tests(&dir.path().join("test.db"), false);
        note_slack_workspace_added(&state).unwrap();
        // A Settings screen opened before the workspace was connected saves
        // its copy, which does not carry the flag.
        let stale: McpSettings = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        let saved = save(&state.store, &stale).unwrap();
        assert!(saved.slack_send_tools_default_on);
        assert!(flag(&state));
    }
}
