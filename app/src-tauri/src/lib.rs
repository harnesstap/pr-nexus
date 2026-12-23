mod blocking;
mod bulk;
mod bumps;
mod commands;
mod context;
mod demo;
mod error;
mod explain;
mod github_query;
mod item_cache;
mod listing;
mod live;
mod logging;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod macos_notifications;
mod mapping_file;
mod mcp;
mod parallel;
mod preferences;
mod presence;
mod profiles;
mod project_info;
mod schedule;
pub mod services;
mod slack;
mod slack_edit;
mod slack_link;
mod state;
mod stats;
mod templates;
mod updater;

use std::sync::Arc;

use tauri::{Emitter, Manager};

/// Desktop shell. The store and the GitHub client block on OS threads.
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(updater::PendingUpdate::default())
        // Remembers size, position and maximized state; VISIBLE stays with the config.
        .plugin(
            tauri_plugin_window_state::Builder::new()
                .with_state_flags(window_state_flags())
                .build(),
        )
        .setup(|app| {
            let path = state::database_path(app);
            let logs = app
                .path()
                .app_log_dir()
                .unwrap_or_else(|_| std::path::PathBuf::from("logs"));
            if let Err(err) = logging::init(&logs) {
                eprintln!("pr-nexus: file logs disabled: {err}");
            }
            tracing::info!(version = env!("CARGO_PKG_VERSION"), "PR Nexus started");
            app.manage(preferences::AppPaths {
                db: path.clone(),
                logs,
            });
            let shared = Arc::new(state::AppState::open(path)?);
            // First keychain read is interactive and starts now, before
            // background sync or Slack work can queue a silent one.
            shared.vault.prompt_at_launch();
            state::spawn_scheduler(Arc::clone(&shared));
            live::spawn(Arc::clone(&shared));
            let tokens = Arc::clone(&shared);
            tauri::async_runtime::spawn(async move {
                slack::validate_tokens(&tokens).await;
                slack::warm_sessions(tokens);
            });
            let handle = app.handle().clone();
            let on_write: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                let _ = handle.emit(mcp::DATA_CHANGED_EVENT, ());
            });
            let agents = Arc::new(mcp::control::McpControl::new(
                Arc::clone(&shared),
                Some(on_write),
            )?);
            if agents.settings().enabled {
                let agents = Arc::clone(&agents);
                tauri::async_runtime::spawn(async move { agents.apply().await });
            }
            app.manage(agents);
            let ui = Arc::clone(&shared);
            app.manage(shared);
            if let Err(err) = presence::install(app.handle()) {
                tracing::warn!(error = %err, "menu bar icon unavailable");
            }
            if let Some(window) = app.get_webview_window("main") {
                fit_to_monitor(&window);
                if !has_saved_window_state(app.handle()) {
                    // First launch: open maximized (§7.1). Later launches restore the last geometry.
                    let _ = window.maximize();
                }
                // A visible window may ask the keychain once. Background work
                // stays silent until then.
                let visible = window.is_visible().unwrap_or(true);
                state::set_focused(&ui, visible);
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            match event {
                // Closing the window leaves the process in the menu bar (§8.5).
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    if !presence::is_quitting() {
                        api.prevent_close();
                        let _ = window.hide();
                        let state = window.state::<Arc<state::AppState>>();
                        state::set_focused(&state, false);
                    }
                }
                tauri::WindowEvent::Focused(focused) => {
                    let state = window.state::<Arc<state::AppState>>();
                    state::set_focused(&state, *focused);
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::bootstrap,
            profiles::commands::list_profiles,
            profiles::commands::switch_profile,
            profiles::commands::profile_reuse_options,
            profiles::commands::create_profile,
            profiles::commands::rename_profile,
            profiles::commands::delete_profile,
            profiles::commands::gh_accounts,
            commands::keyring_status,
            commands::keyring_retry,
            commands::save_providers,
            commands::save_onboarding,
            commands::connect_github,
            commands::disconnect_github,
            commands::start_device_flow,
            commands::poll_device_flow,
            commands::save_orgs,
            commands::save_slack_settings,
            slack::slack_workspaces,
            slack::slack_connect,
            slack::slack_cancel_connect,
            slack::slack_remove_workspace,
            slack::review_targets,
            slack::review_preview,
            slack::slack_search_targets,
            slack::slack_channel_names,
            slack::slack_set_workspace_enabled,
            slack::slack_set_workspace_order,
            slack::slack_refresh_workspaces,
            slack::send_review,
            slack::send_rereview_dm,
            slack::slack_people,
            slack::forget_slack_person,
            bulk::bulk_preview,
            bulk::send_bulk,
            bumps::due_bumps,
            bumps::snooze_bump,
            bumps::skip_bump,
            project_info::set_project_description,
            project_info::add_jira_link,
            project_info::remove_jira_link,
            project_info::set_jira_links,
            project_info::pr_note,
            project_info::set_pr_note,
            project_info::set_pr_starred,
            project_info::mark_prs_read,
            project_info::set_prs_snooze,
            project_info::set_prs_muted,
            stats::review_stats,
            context::pr_slack_context,
            context::pr_slack_mentions,
            context::save_slack_mentions,
            slack_edit::slack_request_messages,
            slack_edit::edit_slack_request,
            templates::load_message_templates,
            templates::save_message_template,
            templates::preview_message_template,
            preferences::load_preferences,
            preferences::save_preferences,
            presence::notification_permission,
            presence::request_notification_permission,
            preferences::list_mappings,
            preferences::save_mapping,
            preferences::reset_mapping,
            preferences::preview_mapping_import,
            preferences::apply_mapping_import,
            preferences::export_mapping,
            preferences::app_info,
            preferences::check_update,
            updater::in_app_update_check,
            updater::install_app_update,
            commands::slack_manifest_url,
            commands::import_mapping,
            mapping_file::read_mapping_file,
            mapping_file::save_mapping_file,
            commands::finish_onboarding,
            commands::sync_now,
            commands::set_sync_hint,
            commands::activate_reviews,
            commands::load_more_reviews,
            commands::search_reviews,
            commands::search_github_query,
            commands::filter_reviews,
            commands::full_resync,
            commands::sync_status,
            commands::set_focus,
            commands::list_page,
            commands::probe_gh,
            commands::rows_by_id,
            commands::link_candidates,
            commands::list_projects,
            commands::create_project,
            commands::create_project_with_prs,
            commands::rename_project,
            commands::archive_project,
            commands::delete_project,
            commands::set_project_color,
            commands::list_project_rules,
            commands::save_project_rule,
            commands::delete_project_rule,
            commands::preview_rule,
            commands::list_project_links,
            commands::link_prs,
            commands::undo_link_prs,
            commands::unlink_pr,
            commands::restore_pr,
            commands::load_view_state,
            commands::save_view_state,
            commands::list_sidebar_views,
            commands::save_sidebar_views,
            commands::sidebar_collapse,
            commands::save_sidebar_collapse,
            commands::open_external,
            commands::pr_detail,
            commands::review_teams,
            commands::review_owners,
            commands::pr_stack,
            commands::pr_overview,
            commands::lookup_pull_request,
            commands::set_auto_merge,
            commands::set_pr_draft,
            commands::merge_pr,
            commands::enqueue_pull_request,
            commands::dequeue_pull_request,
            commands::enqueue_pull_requests,
            commands::close_pull_requests,
            commands::preview_approvals,
            commands::approve_pull_requests,
            commands::pr_branch_status,
            commands::update_pr_branch,
            mcp::control::mcp_settings,
            mcp::control::mcp_tools,
            mcp::control::save_mcp_settings,
            mcp::control::mcp_token,
            mcp::control::regenerate_mcp_token,
            mcp::control::mcp_client_states,
            mcp::control::mcp_add_to_client,
            mcp::control::mcp_open_client_config,
            mcp::control::mcp_activity,
            mcp::control::clear_mcp_activity,
            mcp::control::mcp_slack_proposals,
            mcp::control::decide_mcp_slack_proposal,
        ])
        .build(tauri::generate_context!())
        .expect("error while building PR Nexus")
        .run(|app, event| match event {
            tauri::RunEvent::ExitRequested { .. } => presence::begin_quit(),
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => presence::show_main(app),
            _ => {
                let _ = app;
            }
        });
}

fn window_state_flags() -> tauri_plugin_window_state::StateFlags {
    use tauri_plugin_window_state::StateFlags;
    StateFlags::all() - StateFlags::VISIBLE
}

fn has_saved_window_state(app: &tauri::AppHandle) -> bool {
    app.path()
        .app_config_dir()
        .map(|dir| {
            dir.join(tauri_plugin_window_state::DEFAULT_FILENAME)
                .exists()
        })
        .unwrap_or(false)
}

/// Keeps the default 1280×800 window inside small screens (90% of the monitor).
fn fit_to_monitor(window: &tauri::WebviewWindow) {
    let Ok(Some(monitor)) = window.current_monitor() else {
        return;
    };
    let scale = monitor.scale_factor();
    let screen = monitor.size().to_logical::<f64>(scale);
    let (width, height) = fitted_size(screen.width, screen.height);
    if width < DEFAULT_SIZE.0 || height < DEFAULT_SIZE.1 {
        let _ = window.set_size(tauri::LogicalSize::new(width, height));
        let _ = window.center();
    }
}

const DEFAULT_SIZE: (f64, f64) = (1280.0, 800.0);
const MIN_SIZE: (f64, f64) = (960.0, 600.0);

fn fitted_size(screen_width: f64, screen_height: f64) -> (f64, f64) {
    let width = DEFAULT_SIZE
        .0
        .min(screen_width * 0.9)
        .max(MIN_SIZE.0.min(screen_width));
    let height = DEFAULT_SIZE
        .1
        .min(screen_height * 0.9)
        .max(MIN_SIZE.1.min(screen_height));
    (width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_defaults_to_1280_by_800_and_shrinks_on_small_screens() {
        assert_eq!(fitted_size(1920.0, 1200.0), (1280.0, 800.0));
        assert_eq!(fitted_size(1280.0, 720.0), (1152.0, 648.0));
        assert_eq!(fitted_size(800.0, 500.0), (800.0, 500.0));
    }

    #[test]
    fn slack_manifest_link_is_built_from_the_asset() {
        let url = slack_link::create_slack_app_url("http://127.0.0.1:9/callback").unwrap();
        assert!(url.contains("manifest_json="));
    }

    #[test]
    fn github_factory_builds_without_a_network_call() {
        let built = pr_nexus_providers::build_vcs(
            pr_nexus_core::domain::VcsKind::GitHub,
            pr_nexus_core::domain::AccountId(1),
            "token".into(),
        );
        assert!(built.is_ok());
    }
}
