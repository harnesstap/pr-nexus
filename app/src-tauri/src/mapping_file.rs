//! Reads a mapping CSV the user picked in the native file dialog, and writes
//! an exported mapping CSV where the user saves it.
//!
//! The webview gets the path from `dialog:allow-open` and hands it here, so the
//! app needs no `fs` plugin scope. Parsing and validation stay with the import
//! commands; this only loads the text. For export, the save dialog runs in
//! Rust and the chosen path never reaches the webview, so no `dialog:allow-save`
//! permission is needed either.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;

use crate::blocking;
use crate::error::AppError;

/// Mapping files are a few hundred rows; anything this large is the wrong file.
const MAX_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct MappingFile {
    pub path: String,
    pub name: String,
    pub csv: String,
}

#[tauri::command]
pub async fn read_mapping_file(path: String) -> Result<MappingFile, AppError> {
    blocking::run(move || read(Path::new(&path))).await
}

fn read(path: &Path) -> Result<MappingFile, AppError> {
    let shown = path.display().to_string();
    let meta = fs::metadata(path)
        .map_err(|err| AppError::new("validation", format!("Cannot read {shown}: {err}")))?;
    if !meta.is_file() {
        return Err(AppError::new(
            "validation",
            format!("{shown} is not a file"),
        ));
    }
    if meta.len() > MAX_BYTES {
        return Err(AppError::new(
            "validation",
            format!("{shown} is larger than 1 MiB; is it a mapping CSV?"),
        ));
    }
    let bytes = fs::read(path)
        .map_err(|err| AppError::new("validation", format!("Cannot read {shown}: {err}")))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| AppError::new("validation", format!("{shown} is not UTF-8 text")))?;
    let csv = text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned();
    let name = path
        .file_name()
        .map_or_else(|| shown.clone(), |name| name.to_string_lossy().into_owned());
    Ok(MappingFile {
        path: shown,
        name,
        csv,
    })
}

/// Asks where to save an exported mapping CSV with the native save dialog and
/// writes `csv` there. Returns the saved path, or `None` when the user cancels.
#[tauri::command]
pub async fn save_mapping_file(
    app: AppHandle,
    csv: String,
    file_name: String,
) -> Result<Option<String>, AppError> {
    blocking::run(move || {
        let picked = app
            .dialog()
            .file()
            .set_title("Export mappings")
            .set_file_name(&file_name)
            .add_filter("CSV", &["csv"])
            .add_filter("All files", &["*"])
            .blocking_save_file();
        let Some(picked) = picked else {
            return Ok(None);
        };
        let path = picked
            .into_path()
            .map_err(|err| AppError::new("validation", format!("Cannot save there: {err}")))?;
        let path = with_csv_extension(path);
        write_csv(&path, &csv)?;
        Ok(Some(path.display().to_string()))
    })
    .await
}

/// A name typed without an extension gets `.csv`, so the file opens as CSV.
fn with_csv_extension(path: PathBuf) -> PathBuf {
    if path.extension().is_none() {
        let mut name = path
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_default();
        name.push(".csv");
        path.with_file_name(name)
    } else {
        path
    }
}

fn write_csv(path: &Path, csv: &str) -> Result<(), AppError> {
    let shown = path.display().to_string();
    if let Ok(meta) = fs::metadata(path)
        && !meta.is_file()
    {
        return Err(AppError::new(
            "validation",
            format!("{shown} is not a file"),
        ));
    }
    fs::write(path, csv.as_bytes())
        .map_err(|err| AppError::new("validation", format!("Cannot write {shown}: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_nexus_core::mapping;
    use std::io::Write;

    const CSV: &str = "github_org,github_team_slug,github_team_name,slack_channel_name,slack_channel_id\n\
                       acme,platform,Platform,platform-reviews,C0123456789\n";

    fn write(name: &str, bytes: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        fs::File::create(&path).unwrap().write_all(bytes).unwrap();
        (dir, path)
    }

    #[test]
    fn reads_a_picked_csv_that_the_import_parser_accepts() {
        let (_dir, path) = write("teams.csv", CSV.as_bytes());
        let file = read(&path).unwrap();
        assert_eq!(file.name, "teams.csv");
        assert_eq!(file.path, path.display().to_string());
        assert_eq!(file.csv, CSV);
        let rows = mapping::parse_csv(&file.csv, Some("acme")).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].team_slug, "platform");
    }

    #[test]
    fn strips_a_utf8_bom_so_the_header_still_matches() {
        let (_dir, path) = write("excel.csv", format!("\u{feff}{CSV}").as_bytes());
        let file = read(&path).unwrap();
        assert_eq!(file.csv, CSV);
        assert!(mapping::parse_csv(&file.csv, Some("acme")).is_ok());
    }

    #[test]
    fn a_file_with_bad_columns_loads_and_the_import_parser_reports_it() {
        let (_dir, path) = write("wrong.txt", b"name,channel\nplatform,reviews\n");
        let file = read(&path).unwrap();
        assert!(mapping::parse_csv(&file.csv, Some("acme")).is_err());
    }

    #[test]
    fn writes_an_export_that_reads_back_and_imports_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pr-nexus-mappings.csv");
        let csv = "github_org,github_team_slug,github_team_name,slack_channel_name,slack_channel_id,slack_workspace\n\
                   acme,platform,Platform,\"platform, reviews\",C0123456789,acme-labs\n";
        write_csv(&path, csv).unwrap();
        let file = read(&path).unwrap();
        assert_eq!(file.csv, csv);
        let rows = mapping::parse_csv(&file.csv, Some("acme")).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].slack_channel_name, "platform, reviews");
        assert_eq!(rows[0].slack_workspace, "acme-labs");

        std::fs::write(&path, "old").unwrap();
        write_csv(&path, CSV).unwrap();
        assert_eq!(read(&path).unwrap().csv, CSV);
    }

    #[test]
    fn refuses_to_write_over_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            write_csv(dir.path(), CSV)
                .unwrap_err()
                .message
                .ends_with("is not a file")
        );
    }

    #[test]
    fn adds_csv_only_when_the_name_has_no_extension() {
        assert_eq!(
            with_csv_extension("a/mappings".into()),
            PathBuf::from("a/mappings.csv")
        );
        assert_eq!(
            with_csv_extension("a/mappings.csv".into()),
            PathBuf::from("a/mappings.csv")
        );
        assert_eq!(
            with_csv_extension("a/mappings.txt".into()),
            PathBuf::from("a/mappings.txt")
        );
    }

    #[test]
    fn rejects_missing_directories_binary_and_oversized_files() {
        let dir = tempfile::tempdir().unwrap();
        let missing = read(&dir.path().join("nope.csv")).unwrap_err();
        assert!(
            missing.message.starts_with("Cannot read"),
            "{}",
            missing.message
        );
        assert!(
            read(dir.path())
                .unwrap_err()
                .message
                .ends_with("is not a file")
        );

        let (_bin, binary) = write("blob.csv", &[0xff, 0xfe, 0x00, 0x80]);
        assert!(
            read(&binary)
                .unwrap_err()
                .message
                .ends_with("is not UTF-8 text")
        );

        let big = vec![b'a'; usize::try_from(MAX_BYTES).unwrap() + 1];
        let (_big, large) = write("huge.csv", &big);
        assert!(
            read(&large)
                .unwrap_err()
                .message
                .contains("larger than 1 MiB")
        );
    }
}
