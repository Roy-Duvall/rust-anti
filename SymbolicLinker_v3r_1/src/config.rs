//! Persistence for the six saved path templates.
//!
//! The on-disk format is `%APPDATA%\SymbolicLinkCreator\templates.json`: a JSON array of
//! six strings. Legacy files written by `SymbolicLinker_V2_8.ps1` (which used nine) are
//! still read by keeping the first six entries, so upgrading does not lose saved paths.
//!
//! Every function that touches the filesystem takes an explicit path. The `%APPDATA%`
//! lookup happens in exactly one place ([`templates_path`]), which is what lets the tests
//! run against temporary directories in parallel instead of mutating the process
//! environment and requiring `--test-threads=1`.

use crate::error::AppError;
use std::path::{Path, PathBuf};

pub const TEMPLATE_COUNT: usize = 6;

const CONFIG_DIR_NAME: &str = "SymbolicLinkCreator";
const CONFIG_FILE_NAME: &str = "templates.json";

pub type Templates = [String; TEMPLATE_COUNT];

/// Templates plus an optional explanation of why the stored file was ignored.
///
/// The spec requires malformed template data to fall back to nine empty entries *and* be
/// reported, rather than silently discarding whatever the user had saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedTemplates {
    pub templates: Templates,
    pub warning: Option<String>,
}

impl LoadedTemplates {
    fn empty() -> Self {
        LoadedTemplates {
            templates: empty_templates(),
            warning: None,
        }
    }

    fn fallback(warning: impl Into<String>) -> Self {
        LoadedTemplates {
            templates: empty_templates(),
            warning: Some(warning.into()),
        }
    }
}

pub fn empty_templates() -> Templates {
    std::array::from_fn(|_| String::new())
}

/// `<appdata>\SymbolicLinkCreator\templates.json`.
pub fn templates_path_in(appdata: &Path) -> PathBuf {
    appdata.join(CONFIG_DIR_NAME).join(CONFIG_FILE_NAME)
}

/// The real template file for the current user.
pub fn templates_path() -> Result<PathBuf, AppError> {
    let appdata = std::env::var_os("APPDATA").ok_or(AppError::NoConfigDir)?;
    Ok(templates_path_in(Path::new(&appdata)))
}

/// Reads templates from `path`, falling back to six empty entries with a warning.
///
/// A missing file is normal (first run) and produces no warning. Anything else that is
/// unreadable or not a JSON string array of at least six entries produces a warning so the
/// caller can surface it before the user overwrites their saved paths. Extra entries —
/// including the nine that v2.8 wrote — are ignored, which keeps existing files usable.
pub fn load_templates_from(path: &Path) -> LoadedTemplates {
    let content = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return LoadedTemplates::empty(),
        Err(err) => {
            return LoadedTemplates::fallback(format!("Could not read {}: {}", path.display(), err))
        }
    };

    if content.trim().is_empty() {
        return LoadedTemplates::empty();
    }

    let parsed: Vec<String> = match serde_json::from_str(&content) {
        Ok(parsed) => parsed,
        Err(err) => {
            return LoadedTemplates::fallback(format!(
                "{} is not a valid list of saved paths ({}). Starting with empty templates.",
                path.display(),
                err
            ))
        }
    };

    if parsed.len() < TEMPLATE_COUNT {
        return LoadedTemplates::fallback(format!(
            "{} holds {} saved paths but at least {} are expected. Starting with empty templates.",
            path.display(),
            parsed.len(),
            TEMPLATE_COUNT
        ));
    }

    let templates: Templates = std::array::from_fn(|i| parsed[i].clone());
    LoadedTemplates {
        templates,
        warning: None,
    }
}

/// Writes templates to `path` atomically.
///
/// The payload goes to a sibling temporary file which is flushed and then renamed over the
/// target, so an interrupted or failed write leaves the previous file intact instead of
/// truncating the user's saved paths.
pub fn save_templates_to(path: &Path, templates: &Templates) -> Result<(), AppError> {
    let parent = path.parent().ok_or_else(|| {
        AppError::Validation(format!("{} has no parent directory", path.display()))
    })?;
    std::fs::create_dir_all(parent).map_err(|e| AppError::io(parent, e))?;

    let json =
        serde_json::to_string_pretty(templates.as_slice()).map_err(|e| AppError::json(path, e))?;

    let temp_path = path.with_extension("json.tmp");
    write_and_sync(&temp_path, json.as_bytes()).map_err(|e| AppError::io(&temp_path, e))?;

    // Windows `rename` fails if the destination exists, unlike POSIX. std::fs::rename uses
    // MoveFileEx with MOVEFILE_REPLACE_EXISTING, so an overwrite is fine here.
    if let Err(err) = std::fs::rename(&temp_path, path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(AppError::io(path, err));
    }
    Ok(())
}

fn write_and_sync(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Convenience wrappers over the current user's `%APPDATA%`.
pub fn load_templates() -> Result<LoadedTemplates, AppError> {
    Ok(load_templates_from(&templates_path()?))
}

pub fn save_templates(templates: &Templates) -> Result<(), AppError> {
    save_templates_to(&templates_path()?, templates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn templates_of(values: &[&str]) -> Templates {
        std::array::from_fn(|i| values.get(i).copied().unwrap_or_default().to_string())
    }

    #[test]
    fn templates_path_uses_symbolic_link_creator_directory() {
        let path = templates_path_in(Path::new(r"C:\Users\someone\AppData\Roaming"));
        assert_eq!(
            path,
            Path::new(r"C:\Users\someone\AppData\Roaming\SymbolicLinkCreator\templates.json")
        );
    }

    #[test]
    fn load_templates_defaults_for_missing_file() {
        let dir = tempdir().unwrap();
        let loaded = load_templates_from(&templates_path_in(dir.path()));
        assert_eq!(loaded.templates, empty_templates());
        assert!(
            loaded.warning.is_none(),
            "a first run is not a problem worth reporting"
        );
    }

    #[test]
    fn load_templates_accepts_exactly_six_entries() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("templates.json");
        std::fs::write(&path, r#"["a","b","c","d","e","f"]"#).unwrap();

        let loaded = load_templates_from(&path);
        assert_eq!(
            loaded.templates,
            templates_of(&["a", "b", "c", "d", "e", "f"])
        );
        assert!(loaded.warning.is_none());
    }

    /// v2.8 wrote nine entries; upgrading must not wipe the paths the user already saved.
    #[test]
    fn load_templates_truncates_a_legacy_nine_entry_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("templates.json");
        std::fs::write(&path, r#"["a","b","c","d","e","f","g","h","i"]"#).unwrap();

        let loaded = load_templates_from(&path);
        assert_eq!(
            loaded.templates,
            templates_of(&["a", "b", "c", "d", "e", "f"])
        );
        assert!(
            loaded.warning.is_none(),
            "a legacy file is migrated silently, not reported as broken"
        );
    }

    #[test]
    fn load_templates_rejects_wrong_size() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("templates.json");
        std::fs::write(&path, r#"["a","b","c"]"#).unwrap();

        let loaded = load_templates_from(&path);
        assert_eq!(loaded.templates, empty_templates());
        let warning = loaded.warning.expect("wrong entry count must be reported");
        assert!(
            warning.contains("3 saved paths"),
            "unexpected warning: {warning}"
        );
    }

    #[test]
    fn load_templates_malformed_json_returns_empty_and_warns() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("templates.json");
        std::fs::write(&path, r#"{"invalid": "json"}"#).unwrap();

        let loaded = load_templates_from(&path);
        assert_eq!(loaded.templates, empty_templates());
        assert!(loaded.warning.is_some(), "malformed JSON must be reported");
    }

    #[test]
    fn save_templates_writes_six_utf8_entries() {
        let dir = tempdir().unwrap();
        let path = templates_path_in(dir.path());
        let templates = templates_of(&["one", "two", "three", "four", "five", "six"]);

        save_templates_to(&path, &templates).unwrap();

        let parsed: Vec<String> =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed.len(), TEMPLATE_COUNT);
        assert_eq!(parsed, templates.to_vec());
    }

    #[test]
    fn save_templates_leaves_no_temporary_file_behind() {
        let dir = tempdir().unwrap();
        let path = templates_path_in(dir.path());
        save_templates_to(&path, &empty_templates()).unwrap();

        let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name())
            .filter(|name| name.to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temporary files left behind: {leftovers:?}"
        );
    }

    #[test]
    fn legacy_powershell_file_is_migrated_to_six_entries() {
        // v2.8 wrote `$array | ConvertTo-Json`, i.e. a bare JSON array of nine strings
        // with Windows paths. Loading keeps the first six; the next save writes six.
        let dir = tempdir().unwrap();
        let path = templates_path_in(dir.path());
        let powershell_output = "[\n  \"D:\\\\media\\\\photos\",\n  \"\",\n  \"\\\\\\\\nas\\\\share\",\n  \"\",\n  \"\",\n  \"\",\n  \"\",\n  \"\",\n  \"\"\n]";
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, powershell_output).unwrap();

        let loaded = load_templates_from(&path);
        assert!(loaded.warning.is_none());
        assert_eq!(loaded.templates[0], r"D:\media\photos");
        assert_eq!(loaded.templates[2], r"\\nas\share");
        assert_eq!(loaded.templates.len(), TEMPLATE_COUNT);

        save_templates_to(&path, &loaded.templates).unwrap();
        assert_eq!(load_templates_from(&path).templates, loaded.templates);

        let saved: Vec<String> =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            saved.len(),
            TEMPLATE_COUNT,
            "the migrated file must be written with six entries"
        );
    }
}
