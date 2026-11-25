//! Helpers shared by the unit tests.
//!
//! Creating a symbolic link needs `SeCreateSymbolicLinkPrivilege`, which an unelevated
//! process only has when Windows Developer Mode is on. Tests that genuinely require a
//! symlink call [`symlinks_available`] and return early when it is unavailable, so the
//! suite stays green on a plain developer machine while still being meaningful in CI
//! (where Developer Mode is enabled) and when run elevated.
//!
//! Junctions, by contrast, need no privilege at all, so the junction-safety tests always
//! run -- which matters, because mistaking a junction for a symbolic link is the most
//! destructive bug class in this codebase.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub use tempfile::TempDir;

pub fn tempdir() -> TempDir {
    tempfile::Builder::new()
        .prefix("symlinker-test-")
        .tempdir()
        .expect("failed to create tempdir")
}

/// Whether this process can create symbolic links.
pub fn symlinks_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let dir = tempdir();
        let target = dir.path().join("probe-target.txt");
        if std::fs::write(&target, "probe").is_err() {
            return false;
        }
        let probe = dir.path().join("probe-link.txt");
        symlink_file(&target, &probe).is_ok()
    })
}

#[cfg(windows)]
pub fn symlink_file(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(target, link)
}

#[cfg(not(windows))]
pub fn symlink_file(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// Creates a junction at `link` pointing at `target`.
///
/// Returns `false` if the platform cannot create one, so callers can skip rather than fail.
#[cfg(windows)]
pub fn create_junction(link: &Path, target: &Path) -> bool {
    let status = std::process::Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();

    matches!(status, Ok(status) if status.success()) && link.exists()
}

#[cfg(not(windows))]
pub fn create_junction(_link: &Path, _target: &Path) -> bool {
    false
}

/// Builds a directory tree from `relative/path` descriptors.
///
/// A descriptor ending in `/` becomes a directory; anything else becomes a file whose
/// contents are its own relative path, which makes link targets easy to assert on.
pub fn build_tree(root: &Path, entries: &[&str]) -> PathBuf {
    std::fs::create_dir_all(root).expect("failed to create tree root");
    for entry in entries {
        let path = root.join(entry.trim_end_matches('/'));
        if entry.ends_with('/') {
            std::fs::create_dir_all(&path).expect("failed to create directory");
        } else {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("failed to create parent directory");
            }
            std::fs::write(&path, entry.as_bytes()).expect("failed to create file");
        }
    }
    root.to_path_buf()
}

/// Every path under `root`, relative and slash-separated, sorted. Does not follow links.
pub fn list_tree(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    collect(root, root, &mut found);
    found.sort();
    found
}

fn collect(root: &Path, dir: &Path, found: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let relative = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let metadata = std::fs::symlink_metadata(&path);
        let is_plain_dir = metadata
            .as_ref()
            .map(|m| m.is_dir() && !m.is_symlink())
            .unwrap_or(false);
        if is_plain_dir {
            found.push(format!("{relative}/"));
            collect(root, &path, found);
        } else {
            found.push(relative);
        }
    }
}
