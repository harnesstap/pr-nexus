//! The tools agents see. Each one is a thin call into [`crate::services`]
//! plus a schema and a description written for an agent.
//!
//! Adding a tool: add a [`ToolSpec`] to [`registry`] with the
//! [`Capability`] it needs. Listing, gating and auditing follow. A new
//! tool defaults on in Settings, Slack send tools included, for existing
//! installs too; it is off only when the user switches it off.

use std::sync::Arc;

use rmcp::handler::server::common::schema_for_type;
use rmcp::model::{JsonObject, Tool, ToolAnnotations};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Capability;
use crate::error::AppError;
use crate::services::projects;
use crate::services::prs::{self, PrFilter};
use crate::state::AppState;

pub type Handler = fn(&AppState, JsonObject) -> Result<Value, AppError>;

pub struct ToolSpec {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub capability: Capability,
    /// May drop or overwrite data the user had (an agent should confirm).
    pub destructive: bool,
    /// Calling again with the same arguments changes nothing more.
    pub idempotent: bool,
    pub input_schema: fn() -> Arc<JsonObject>,
    pub handler: Handler,
}

impl ToolSpec {
    pub fn tool(&self) -> Tool {
        let mut schema = (*super::profiles::with_arg((self.input_schema)())).clone();
        compact_schema(&mut schema);
        if self.name == "list_prs"
            && let Some(Value::Object(properties)) = schema.get_mut("properties")
        {
            properties.insert(
                "verbose".into(),
                json!({
                    "type": "boolean",
                    "description": "Every list field instead of the short item. Default false.",
                }),
            );
        }
        let read_only = matches!(
            self.capability,
            Capability::Reads | Capability::SlackReads | Capability::SlackPrivateSearch
        );
        debug_assert!(!read_only || (!self.destructive && self.idempotent));
        Tool::new(self.name, self.description, Arc::new(schema))
            .with_title(self.title)
            .with_annotations(
                ToolAnnotations::with_title(self.title)
                    .read_only(read_only)
                    .destructive(self.destructive)
                    .idempotent(self.idempotent)
                    .open_world(!matches!(
                        self.capability,
                        Capability::Reads | Capability::LocalWrites
                    )),
            )
    }
}

/// Drop JSON Schema keywords that repeat on every tool without helping an
/// agent: `$schema`, the root `title` (the tool already has one), `format`
/// hints such as `uint32` (the `type` and bounds say the same), and
/// `"default": null` on optional fields.
fn compact_schema(schema: &mut JsonObject) {
    fn walk(value: &mut Value) {
        match value {
            Value::Object(map) => {
                map.remove("format");
                if map.get("default") == Some(&Value::Null) {
                    map.remove("default");
                }
                map.values_mut().for_each(walk);
            }
            Value::Array(items) => items.iter_mut().for_each(walk),
            _ => {}
        }
    }
    schema.remove("$schema");
    schema.remove("title");
    schema.values_mut().for_each(walk);
}

/// One tool as Settings lists it. `description` is the first sentence of
/// the agent-facing text.
#[derive(Debug, Clone, Serialize)]
pub struct ToolInfo {
    pub name: &'static str,
    pub description: String,
    pub category: Capability,
    /// Always true: every tool defaults on, Slack send tools included.
    /// Settings uses it to decide which list records a switch.
    pub defaults_on: bool,
}

/// The tools Settings shows, in registry order. This is the same list the
/// server gates, not a second copy. Every tool defaults on.
pub fn catalog() -> Vec<ToolInfo> {
    registry()
        .into_iter()
        .map(|spec| ToolInfo {
            name: spec.name,
            description: one_line(spec.description),
            category: spec.capability,
            defaults_on: true,
        })
        .collect()
}

/// The first sentence, whitespace collapsed, for a settings row.
fn one_line(description: &str) -> String {
    let flat = description.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.find(". ") {
        Some(end) => flat[..=end].to_owned(),
        None => flat,
    }
}

/// Every tool this build has, in the order `tools/list` returns them.
pub fn registry() -> Vec<ToolSpec> {
    let mut tools = read_tools();
    tools.extend(super::writes::write_tools());
    tools.extend(super::slack::slack_tools());
    tools.extend(super::slack::sends::send_tools());
    tools.extend(super::slack::reviews::review_tools());
    tools
}

fn read_tools() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "list_profiles",
            title: "List profiles",
            description: "List PR Nexus profiles (`id`, `name`, `active`). Each profile has its own GitHub account, \
                Slack workspaces, projects and settings. Every tool acts on the active profile unless \
                its `profile` argument names another one (by name or id).",
            capability: Capability::Reads,
            destructive: false,
            idempotent: true,
            input_schema: schema_for_type::<super::profiles::ListProfilesArgs>,
            handler: super::profiles::list_profiles,
        },
        ToolSpec {
            name: "list_projects",
            title: "List projects",
            description: "List PR Nexus projects (user-defined groups of pull requests) in display order. \
                Each has `id`, `name`, `description`, `jira_links` (key, url, href), `archived`, \
                `pr_count` (linked, visible PRs in any state) and `open_pr_count`. \
                Archived projects are left out unless `include_archived` is true. \
                Use an `id` with `get_project` or as `project_id` in `list_prs`.",
            capability: Capability::Reads,
            destructive: false,
            idempotent: true,
            input_schema: schema_for_type::<ListProjectsArgs>,
            handler: list_projects,
        },
        ToolSpec {
            name: "get_project",
            title: "Get project",
            description: "One project with its description, JIRA links, counts and a page of its linked pull requests \
                (same item shape and order as `list_prs`: starred first, then most recently updated). \
                Page with `limit` and the returned `prs.next_cursor`.",
            capability: Capability::Reads,
            destructive: false,
            idempotent: true,
            input_schema: schema_for_type::<GetProjectArgs>,
            handler: get_project,
        },
        ToolSpec {
            name: "list_prs",
            title: "List pull requests",
            description: "List synced pull requests, starred first, then most recently updated. Every filter narrows; \
                omit a filter to not filter on it. Filters and statuses are described in the input schema. \
                Items are short by default (triage fields, plus the Slack request when there is one); \
                `verbose: true` returns every list field, and `get_pr` gives one PR in full. Returns `items`, `total` (over all pages) and `next_cursor`. Review requests sync \
                lazily, newest first: `reviews` says how many of GitHub's `total` are loaded and whether the list \
                is `partial`; pass `more_reviews: true` or `review_search` to fetch more.",
            capability: Capability::Reads,
            destructive: false,
            idempotent: true,
            input_schema: schema_for_type::<PrFilter>,
            handler: list_prs,
        },
        ToolSpec {
            name: "get_pr",
            title: "Get pull request",
            description: "One pull request by PR Nexus `id` (from `list_prs`, not the GitHub number): the list fields \
                and statuses, the user's private `note` (empty when none), `starred`, the Slack review request (`slack`: \
                channel, requested_at, bump_count, permalink; null when none), `branch` (behind count and update \
                state; null until the PR was opened once in the app) and, on the user's own open pull requests, \
                `dismissed_reviews` (reviewers whose review was dismissed and who have not reviewed since: login, \
                name, dismissed_at, previous_state, asked_at when the user already asked them in Slack; omitted when \
                none). To ask one to re-review, find them with `slack_search_users` and DM them with \
                `slack_send_message` (their user ID as the channel).",
            capability: Capability::Reads,
            destructive: false,
            idempotent: true,
            input_schema: schema_for_type::<GetPrArgs>,
            handler: get_pr,
        },
        ToolSpec {
            name: "get_review_stats",
            title: "Get review stats",
            description: "Review statistics for the user's own pull requests created in the last `days` (7, 30 or 90; \
                default 30), optionally narrowed to one `repo` (owner/name) or `org`: `first_review` (median and \
                average seconds from ready for review to the first review by someone else, bots excluded), \
                `slack_to_first_review`, `opened`, `merged`, `waiting`, `reminders` and `reviewers` (requests, \
                responded, response_rate, median_response_secs). Reads what the app's Stats view last fetched; \
                `stats` is null until the user opened that view.",
            capability: Capability::Reads,
            destructive: false,
            idempotent: true,
            input_schema: schema_for_type::<ReviewStatsArgs>,
            handler: get_review_stats,
        },
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ReviewStatsArgs {
    /// The period in days: 7, 30 or 90. Default 30.
    pub days: u32,
    /// Only this repository, as `owner/name`.
    pub repo: Option<String>,
    /// Only repositories of this organization or user.
    pub org: Option<String>,
}

impl Default for ReviewStatsArgs {
    fn default() -> Self {
        Self {
            days: 30,
            repo: None,
            org: None,
        }
    }
}

fn get_review_stats(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let args: ReviewStatsArgs = parse(arguments)?;
    let stats = crate::services::stats::cached_review_stats(
        state,
        args.days,
        pr_nexus_core::stats::StatsFilter {
            repo: args.repo,
            org: args.org,
        },
    )?;
    Ok(json!({ "stats": stats }))
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ListProjectsArgs {
    /// Include archived projects. Default false.
    pub include_archived: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetProjectArgs {
    /// Project `id` from `list_projects`.
    pub project_id: i64,
    /// Linked PRs per page, 1 to 200. Default 50.
    #[serde(default)]
    #[schemars(range(min = 1, max = 200))]
    pub limit: Option<usize>,
    /// `prs.next_cursor` of the previous page.
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetPrArgs {
    /// PR Nexus pull request `id` from `list_prs` (not the GitHub number).
    pub pr_id: i64,
}

/// Arguments as `T`; a mismatch is a `validation` error naming the field.
pub fn parse<T: DeserializeOwned>(arguments: JsonObject) -> Result<T, AppError> {
    serde_json::from_value(Value::Object(arguments))
        .map_err(|err| AppError::new("validation", format!("Invalid arguments: {err}")))
}

/// `limit` outside 1..=200 is refused (not clamped), so an agent learns the
/// range instead of silently getting a different page size.
pub(super) fn check_limit(limit: Option<usize>) -> Result<(), AppError> {
    match limit {
        Some(limit) if !(1..=prs::MAX_LIMIT).contains(&limit) => Err(AppError::new(
            "validation",
            format!(
                "Invalid arguments: limit must be between 1 and {}",
                prs::MAX_LIMIT
            ),
        )),
        _ => Ok(()),
    }
}

pub(super) fn to_value<T: serde::Serialize>(value: T) -> Result<Value, AppError> {
    serde_json::to_value(value).map_err(|err| AppError::new("internal", err.to_string()))
}

fn list_projects(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let args: ListProjectsArgs = parse(arguments)?;
    Ok(json!({ "projects": projects::project_summaries(state, args.include_archived)? }))
}

fn get_project(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let args: GetProjectArgs = parse(arguments)?;
    check_limit(args.limit)?;
    let project = projects::project_summary(state, args.project_id)?;
    let page = prs::list_prs(
        state,
        &PrFilter {
            project_id: Some(args.project_id),
            limit: args.limit,
            cursor: args.cursor,
            ..PrFilter::default()
        },
    )?;
    Ok(json!({ "project": project, "prs": page }))
}

fn list_prs(state: &AppState, mut arguments: JsonObject) -> Result<Value, AppError> {
    let verbose = match arguments.remove("verbose") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(verbose)) => verbose,
        Some(_) => {
            return Err(AppError::new(
                "validation",
                "Invalid arguments: verbose must be true or false",
            ));
        }
    };
    let filter: PrFilter = parse(arguments)?;
    check_limit(filter.limit)?;
    // Review requests sync lazily (§6): the first read asks for them and
    // answers from what is stored, flagged partial, instead of waiting.
    if crate::state::activate_reviews(state) {
        crate::live::request_sync(state);
    }
    if filter.more_reviews == Some(true) {
        crate::state::load_more_reviews(state)?;
    }
    if let Some(terms) = filter.review_search.as_deref() {
        crate::state::search_reviews(state, terms)?;
    }
    let mut value = to_value(prs::list_prs(state, &filter)?)?;
    if !verbose {
        compact_prs(&mut value);
    }
    if let Value::Object(map) = &mut value {
        map.insert("reviews".into(), reviews_value(state));
        if !verbose {
            map.insert("detail".into(), Value::from("compact"));
        }
    }
    Ok(value)
}

/// The short `list_prs` item: the triage facts, without the UI-only and
/// nested detail `get_pr` still returns.
const COMPACT_PR_FIELDS: [&str; 15] = [
    "id",
    "number",
    "repo",
    "title",
    "author_login",
    "state",
    "is_draft",
    "starred",
    "statuses",
    "checks",
    "review_decision",
    "conflicts",
    "unresolved_threads",
    "updated_at",
    "project_ids",
];

fn compact_prs(value: &mut Value) {
    let Some(items) = value["items"].as_array_mut() else {
        return;
    };
    for item in items.iter_mut() {
        let Some(full) = item.as_object() else {
            continue;
        };
        let mut short = serde_json::Map::new();
        for field in COMPACT_PR_FIELDS {
            match full.get(field) {
                // Leave out defaults that say nothing.
                None | Some(Value::Null) => {}
                Some(Value::Bool(false))
                    if matches!(field, "is_draft" | "starred" | "conflicts") => {}
                Some(Value::Array(list)) if list.is_empty() => {}
                Some(found) => {
                    short.insert(field.to_owned(), found.clone());
                }
            }
        }
        if let Some(slack) = full.get("slack").filter(|slack| slack.is_object()) {
            let mut brief = serde_json::Map::new();
            for (from, to) in [
                ("channel_name", "channel"),
                ("requested_at", "requested_at"),
                ("bump_count", "bumps"),
                ("permalink", "permalink"),
            ] {
                if let Some(found) = slack.get(from).filter(|v| !v.is_null()) {
                    brief.insert(to.to_owned(), found.clone());
                }
            }
            short.insert("slack".into(), Value::Object(brief));
        }
        if let Some(waiting) = full
            .get("pending_reviewers")
            .and_then(Value::as_array)
            .filter(|list| !list.is_empty())
        {
            let names: Vec<Value> = waiting
                .iter()
                .filter_map(|reviewer| reviewer.get("login").cloned())
                .collect();
            short.insert("pending_reviewers".into(), Value::Array(names));
        }
        if let Some(notes) = full
            .get("readiness_notes")
            .and_then(Value::as_array)
            .filter(|list| !list.is_empty())
        {
            short.insert("readiness_notes".into(), Value::Array(notes.clone()));
        }
        *item = Value::Object(short);
    }
}

/// Where the lazy review-request sync stands, and how to read more.
fn reviews_value(state: &AppState) -> Value {
    let dto = crate::commands::sync_dto(state).reviews;
    let partial =
        dto.state != "ready" || dto.total.is_some_and(|total| (dto.loaded as u64) < total);
    json!({
        "state": dto.state,
        "loaded": dto.loaded,
        "total": dto.total,
        "partial": partial,
        "hint": if partial {
            "Review requests load the newest first. Pass more_reviews: true for the next window, or \
             review_search with terms to search GitHub for older ones; while state is loading, list again shortly."
        } else {
            ""
        },
    })
}

fn get_pr(state: &AppState, arguments: JsonObject) -> Result<Value, AppError> {
    let args: GetPrArgs = parse(arguments)?;
    to_value(prs::pr_info(state, args.pr_id)?)
}
