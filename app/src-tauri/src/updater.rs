//! In-app updates (§10 D10): `tauri-plugin-updater` reads `latest.json` from
//! the latest GitHub release, checks the minisign signature of the platform
//! artifact against the public key in `tauri.conf.json`, installs it and
//! restarts. Builds that cannot replace themselves (dev builds, deb and rpm
//! installs) and any failure fall back to the release page check in
//! `preferences::check_update`.

use std::sync::Mutex;

use pr_nexus_core::update;
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, State};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::error::AppError;

/// The update found by the last check, kept so "Update & restart" installs
/// exactly what the banner announced. `busy` stops a second install.
#[derive(Default)]
pub struct PendingUpdate {
    update: Mutex<Option<Update>>,
    busy: Mutex<bool>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InAppStatus {
    /// A newer signed release can be installed here.
    Available,
    /// The updater answered and nothing newer exists.
    None,
    /// This build cannot update in place, or the updater failed: use the
    /// release page instead. `reason` says why.
    Unavailable,
}

#[derive(Debug, Clone, Serialize)]
pub struct InAppUpdate {
    pub status: InAppStatus,
    pub current: String,
    pub version: Option<String>,
    pub notes: Option<String>,
    /// Release page for `version`, for "What's new" and "Open release".
    pub url: Option<String>,
    pub reason: Option<String>,
}

impl InAppUpdate {
    fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            status: InAppStatus::Unavailable,
            current: env!("CARGO_PKG_VERSION").to_owned(),
            version: None,
            notes: None,
            url: None,
            reason: Some(reason.into()),
        }
    }
}

/// Progress of "Update & restart", sent over the command's channel.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum UpdateProgress {
    Downloading { downloaded: u64, total: Option<u64> },
    Installing,
}

fn blocker() -> Option<&'static str> {
    update::in_app_blocker(
        cfg!(debug_assertions),
        std::env::consts::OS,
        std::env::var_os("APPIMAGE").is_some(),
    )
}

fn repo() -> String {
    update::repo_slug(env!("CARGO_PKG_REPOSITORY")).unwrap_or_default()
}

/// Ask the updater whether a newer signed release exists for this platform.
/// Never an error: anything that goes wrong is `unavailable` with a reason,
/// and the UI falls back to the release page.
#[tauri::command]
pub async fn in_app_update_check(
    app: AppHandle,
    pending: State<'_, PendingUpdate>,
) -> Result<InAppUpdate, AppError> {
    if let Some(reason) = blocker() {
        return Ok(InAppUpdate::unavailable(reason));
    }
    let updater = match app.updater() {
        Ok(updater) => updater,
        Err(err) => {
            tracing::warn!(error = %err, "updater unavailable");
            return Ok(InAppUpdate::unavailable(err.to_string()));
        }
    };
    match updater.check().await {
        Ok(Some(found)) => {
            let answer = InAppUpdate {
                status: InAppStatus::Available,
                current: found.current_version.clone(),
                url: Some(update::release_page(&repo(), &found.version)),
                version: Some(found.version.clone()),
                notes: found.body.clone().filter(|notes| !notes.trim().is_empty()),
                reason: None,
            };
            *pending.update.lock().unwrap_or_else(|err| err.into_inner()) = Some(found);
            Ok(answer)
        }
        Ok(None) => {
            *pending.update.lock().unwrap_or_else(|err| err.into_inner()) = None;
            Ok(InAppUpdate {
                status: InAppStatus::None,
                current: env!("CARGO_PKG_VERSION").to_owned(),
                version: None,
                notes: None,
                url: None,
                reason: None,
            })
        }
        Err(err) => {
            // No latest.json yet (releases before in-app updates), offline,
            // or no artifact for this platform.
            tracing::info!(error = %err, "in-app update check failed");
            Ok(InAppUpdate::unavailable(err.to_string()))
        }
    }
}

/// Download the update found by the last check, report progress, install it
/// and restart. On Windows the installer closes the app itself.
#[tauri::command]
pub async fn install_app_update(
    app: AppHandle,
    pending: State<'_, PendingUpdate>,
    on_progress: Channel<UpdateProgress>,
) -> Result<(), AppError> {
    if let Some(reason) = blocker() {
        return Err(AppError::new("update_unavailable", reason));
    }
    let found = pending
        .update
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clone()
        .ok_or_else(|| {
            AppError::new(
                "update_unavailable",
                "No update to install. Check for updates again.",
            )
        })?;
    {
        let mut busy = pending.busy.lock().unwrap_or_else(|err| err.into_inner());
        if *busy {
            return Err(AppError::new(
                "update_busy",
                "The update is already being installed.",
            ));
        }
        *busy = true;
    }
    let result = install(&found, &on_progress).await;
    *pending.busy.lock().unwrap_or_else(|err| err.into_inner()) = false;
    result?;
    tracing::info!(version = %found.version, "update installed, restarting");
    app.restart()
}

async fn install(found: &Update, on_progress: &Channel<UpdateProgress>) -> Result<(), AppError> {
    let mut downloaded: u64 = 0;
    let mut last_sent: u64 = 0;
    let bytes = found
        .download(
            |chunk, total| {
                downloaded += chunk as u64;
                // About every 256 KiB, so the channel is not flooded.
                if downloaded - last_sent >= 256 * 1024 || total == Some(downloaded) {
                    last_sent = downloaded;
                    let _ = on_progress.send(UpdateProgress::Downloading { downloaded, total });
                }
            },
            || {
                let _ = on_progress.send(UpdateProgress::Installing);
            },
        )
        .await
        .map_err(|err| {
            tracing::warn!(error = %err, "update download failed");
            AppError::new("update_failed", format!("Download failed: {err}"))
        })?;
    found.install(bytes).map_err(|err| {
        tracing::warn!(error = %err, "update install failed");
        AppError::new("update_failed", format!("Install failed: {err}"))
    })
}
