//! Validation and planning.
//!
//! Nothing here touches the destination. Planning decides what *would* happen and why, so
//! the preview, the summary and the actual mutations all derive from one description of
//! the operation. [`crate::executor`] carries it out.
//!
//! Two behaviours differ deliberately from the port this replaces:
//!
//! * A regular file at a destination path is a per-item skip, not an error that aborts the
//!   whole run. `SymbolicLinker_V2_8.ps1` skips and continues, and aborting on the first
//!   collision would be a visible regression.
//! * Overwrite intent is recorded in the plan entry itself
//!   ([`PlannedAction::ReplaceFileLink`]) rather than being re-derived at execution time.
//!   Otherwise a link appearing between planning and execution would be replaced even
//!   though the user left overwrite off.

use crate::error::AppError;
use crate::reparse::{classify, ItemKind};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkMode {
    File,
    Directory { recursive: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlannedAction {
    /// Mirror a source directory as a real directory at the destination.
    CreateDirectory,
    /// Create a file symbolic link at a vacant destination.
    CreateFileLink,
    /// Remove an existing symbolic link, then create a file symbolic link.
    ReplaceFileLink,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    /// A symbolic link is already there and overwrite is off.
    LinkExists,
    /// Real data is at the destination. Never overwritten, whatever the overwrite setting.
    OccupiedByRegularFile,
    /// A directory is where a file link would go.
    OccupiedByDirectory,
    /// A junction, mount point or cloud placeholder. Never removed.
    OccupiedByForeignReparsePoint { tag: u32 },
    /// The source item is itself a reparse point and is not traversed or linked.
    SourceIsReparsePoint,
    /// The destination could not be inspected.
    DestinationUnreadable(String),
}

impl SkipReason {
    pub fn describe(&self) -> String {
        match self {
            SkipReason::LinkExists => {
                "a symbolic link already exists and overwrite is disabled".to_string()
            }
            SkipReason::OccupiedByRegularFile => "a regular file is in the way".to_string(),
            SkipReason::OccupiedByDirectory => "a directory is in the way".to_string(),
            SkipReason::OccupiedByForeignReparsePoint { tag } => {
                ItemKind::ForeignReparsePoint { tag: *tag }.describe() + " is in the way"
            }
            SkipReason::SourceIsReparsePoint => {
                "the source item is a reparse point and is not followed".to_string()
            }
            SkipReason::DestinationUnreadable(err) => {
                format!("the destination could not be inspected: {err}")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanOutcome {
    Create(PlannedAction),
    Skip(SkipReason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanEntry {
    pub source: PathBuf,
    pub destination: PathBuf,
    pub outcome: PlanOutcome,
}

impl PlanEntry {
    pub fn action(&self) -> Option<PlannedAction> {
        match self.outcome {
            PlanOutcome::Create(action) => Some(action),
            PlanOutcome::Skip(_) => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LinkPlan {
    pub mode: LinkMode,
    pub entries: Vec<PlanEntry>,
    /// Source paths that could not be read while walking. Reported, never silently dropped.
    pub walk_errors: Vec<(PathBuf, String)>,
}

impl LinkPlan {
    pub fn actions(&self) -> impl Iterator<Item = &PlanEntry> {
        self.entries.iter().filter(|e| e.action().is_some())
    }

    pub fn action_count(&self) -> usize {
        self.actions().count()
    }

    pub fn skipped_count(&self) -> usize {
        self.entries.len() - self.action_count()
    }

    pub fn count_of(&self, action: PlannedAction) -> usize {
        self.entries
            .iter()
            .filter(|e| e.action() == Some(action))
            .count()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct PlanRequest<'a> {
    pub source: &'a Path,
    pub destination: &'a Path,
    pub mode: LinkMode,
    /// Replace existing symbolic links. Never affects real files or other reparse points.
    pub overwrite: bool,
    /// Include hidden and system files. `Get-ChildItem` without `-Force` excludes them, so
    /// v2.8 linked fewer files than a plain directory walk does.
    pub include_hidden: bool,
}

impl<'a> PlanRequest<'a> {
    pub fn new(source: &'a Path, destination: &'a Path, mode: LinkMode) -> Self {
        PlanRequest {
            source,
            destination,
            mode,
            overwrite: false,
            include_hidden: true,
        }
    }
}

pub fn validate_source(source: &Path, mode: LinkMode) -> Result<(), AppError> {
    if source.as_os_str().is_empty() {
        return Err(AppError::Validation(
            "No source path was given.".to_string(),
        ));
    }
    let kind = classify(source).map_err(|e| AppError::io(source, e))?;
    if kind.is_vacant() {
        return Err(AppError::Validation(
            "Source path does not exist.".to_string(),
        ));
    }

    match mode {
        LinkMode::File if !source.is_file() => Err(AppError::Validation(format!(
            "Source is not a file; it is {}.",
            kind.describe()
        ))),
        LinkMode::Directory { .. } if !source.is_dir() => Err(AppError::Validation(format!(
            "Source is not a directory; it is {}.",
            kind.describe()
        ))),
        _ => Ok(()),
    }
}

/// v2.8 requires the destination directory to already exist; it never creates the root.
pub fn validate_destination(destination: &Path) -> Result<(), AppError> {
    if destination.as_os_str().is_empty() {
        return Err(AppError::MissingDestination(
            "No destination path was given.".to_string(),
        ));
    }
    if !destination.is_dir() {
        return Err(AppError::MissingDestination(
            "Destination directory does not exist.".to_string(),
        ));
    }
    Ok(())
}

/// Rejects overlapping source and destination trees.
///
/// Without this, a recursive run into a destination inside the source walks the mirror
/// directories it is creating, because `WalkDir` reads the tree lazily. Comparison happens
/// on canonical paths so an overlap reached through a symbolic link or a different casing
/// is caught too.
pub fn validate_paths(source: &Path, destination: &Path) -> Result<(), AppError> {
    let real_source = source.canonicalize().map_err(|e| AppError::io(source, e))?;
    let real_destination = destination
        .canonicalize()
        .map_err(|e| AppError::io(destination, e))?;

    if real_source == real_destination {
        return Err(AppError::Overlap(
            "Source and destination are the same location.".to_string(),
        ));
    }
    if real_destination.starts_with(&real_source) {
        return Err(AppError::Overlap(format!(
            "The destination is inside the source tree ({}).\n\n\
             Linking would walk the links it creates.",
            real_destination.display()
        )));
    }
    if real_source.starts_with(&real_destination) {
        return Err(AppError::Overlap(format!(
            "The source is inside the destination tree ({}).",
            real_source.display()
        )));
    }
    Ok(())
}

pub fn plan_links(request: PlanRequest<'_>) -> Result<LinkPlan, AppError> {
    let PlanRequest {
        source,
        destination,
        mode,
        overwrite,
        include_hidden,
    } = request;

    validate_source(source, mode)?;
    validate_destination(destination)?;
    validate_paths(source, destination)?;

    let mut plan = LinkPlan {
        mode,
        entries: Vec::new(),
        walk_errors: Vec::new(),
    };

    match mode {
        LinkMode::File => {
            let name = source
                .file_name()
                .ok_or_else(|| AppError::Validation("Source path has no file name.".to_string()))?;
            plan.entries
                .push(plan_file_link(source, &destination.join(name), overwrite));
        }
        LinkMode::Directory { recursive: false } => {
            let entries = std::fs::read_dir(source).map_err(|e| AppError::io(source, e))?;
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(err) => {
                        plan.walk_errors
                            .push((source.to_path_buf(), err.to_string()));
                        continue;
                    }
                };
                let path = entry.path();
                match classify(&path) {
                    Ok(ItemKind::RegularFile) => {
                        if !include_hidden && is_hidden(&path) {
                            continue;
                        }
                        let target = destination.join(entry.file_name());
                        plan.entries.push(plan_file_link(&path, &target, overwrite));
                    }
                    // Directories are not traversed in top-level mode, and a source
                    // reparse point is never followed.
                    Ok(_) => {}
                    Err(err) => plan.walk_errors.push((path, err.to_string())),
                }
            }
        }
        LinkMode::Directory { recursive: true } => {
            plan_recursive(source, destination, overwrite, include_hidden, &mut plan);
        }
    }

    Ok(plan)
}

fn plan_recursive(
    source: &Path,
    destination: &Path,
    overwrite: bool,
    include_hidden: bool,
    plan: &mut LinkPlan,
) {
    let walk = WalkDir::new(source).min_depth(1).follow_links(false);

    for entry in walk {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                let path = err
                    .path()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| source.to_path_buf());
                plan.walk_errors.push((path, err.to_string()));
                continue;
            }
        };

        let path = entry.path();
        let Ok(relative) = path.strip_prefix(source) else {
            plan.walk_errors.push((
                path.to_path_buf(),
                "path is not inside the source directory".to_string(),
            ));
            continue;
        };
        let target = destination.join(relative);

        if !include_hidden && is_hidden(path) {
            continue;
        }

        // `follow_links(false)` reports reparse points as symlink entries without
        // descending into them. Record them so the summary accounts for every item.
        if entry.file_type().is_symlink() {
            plan.entries.push(PlanEntry {
                source: path.to_path_buf(),
                destination: target,
                outcome: PlanOutcome::Skip(SkipReason::SourceIsReparsePoint),
            });
            continue;
        }

        if entry.file_type().is_dir() {
            match classify(&target) {
                Ok(ItemKind::Vacant) => plan.entries.push(PlanEntry {
                    source: path.to_path_buf(),
                    destination: target,
                    outcome: PlanOutcome::Create(PlannedAction::CreateDirectory),
                }),
                // An existing directory is reused, exactly as v2.8 does, and is not
                // reported as an action or a skip.
                Ok(ItemKind::Directory) => {}
                Ok(kind) => plan.entries.push(PlanEntry {
                    source: path.to_path_buf(),
                    destination: target,
                    outcome: PlanOutcome::Skip(skip_for(&kind)),
                }),
                Err(err) => plan.entries.push(PlanEntry {
                    source: path.to_path_buf(),
                    destination: target,
                    outcome: PlanOutcome::Skip(SkipReason::DestinationUnreadable(err.to_string())),
                }),
            }
        } else {
            plan.entries.push(plan_file_link(path, &target, overwrite));
        }
    }
}

fn plan_file_link(source: &Path, destination: &Path, overwrite: bool) -> PlanEntry {
    let outcome = match classify(destination) {
        Ok(ItemKind::Vacant) => PlanOutcome::Create(PlannedAction::CreateFileLink),
        Ok(ItemKind::Symlink) => {
            if overwrite {
                PlanOutcome::Create(PlannedAction::ReplaceFileLink)
            } else {
                PlanOutcome::Skip(SkipReason::LinkExists)
            }
        }
        Ok(kind) => PlanOutcome::Skip(skip_for(&kind)),
        Err(err) => PlanOutcome::Skip(SkipReason::DestinationUnreadable(err.to_string())),
    };

    PlanEntry {
        source: source.to_path_buf(),
        destination: destination.to_path_buf(),
        outcome,
    }
}

fn skip_for(kind: &ItemKind) -> SkipReason {
    match kind {
        ItemKind::RegularFile => SkipReason::OccupiedByRegularFile,
        ItemKind::Directory => SkipReason::OccupiedByDirectory,
        ItemKind::ForeignReparsePoint { tag } => {
            SkipReason::OccupiedByForeignReparsePoint { tag: *tag }
        }
        ItemKind::Symlink => SkipReason::LinkExists,
        ItemKind::Vacant => SkipReason::LinkExists,
    }
}

#[cfg(windows)]
fn is_hidden(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM};
    std::fs::symlink_metadata(path)
        .map(|m| m.file_attributes() & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0)
        .unwrap_or(false)
}

#[cfg(not(windows))]
fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .map(|n| n.to_string_lossy().starts_with('.'))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{
        build_tree, create_junction, symlink_file, symlinks_available, tempdir,
    };

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempdir();
        let source = build_tree(
            &dir.path().join("source"),
            &["a.txt", "b.bin", "sub/c.txt", "sub/deep/d.txt", "empty/"],
        );
        let destination = dir.path().join("dest");
        std::fs::create_dir(&destination).unwrap();
        (dir, source, destination)
    }

    fn plan_dir(source: &Path, destination: &Path, recursive: bool, overwrite: bool) -> LinkPlan {
        let mut request = PlanRequest::new(source, destination, LinkMode::Directory { recursive });
        request.overwrite = overwrite;
        plan_links(request).expect("planning should succeed")
    }

    #[test]
    fn file_mode_maps_source_name_to_destination() {
        let (_dir, source, destination) = fixture();
        let file = source.join("a.txt");
        let plan = plan_links(PlanRequest::new(&file, &destination, LinkMode::File)).unwrap();

        assert_eq!(plan.entries.len(), 1);
        assert_eq!(
            plan.entries[0].action(),
            Some(PlannedAction::CreateFileLink)
        );
        assert_eq!(plan.entries[0].destination, destination.join("a.txt"));
    }

    #[test]
    fn top_level_mode_lists_only_immediate_files() {
        let (_dir, source, destination) = fixture();
        let plan = plan_dir(&source, &destination, false, false);

        let names: Vec<_> = plan
            .entries
            .iter()
            .map(|e| {
                e.destination
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .to_string()
            })
            .collect();
        assert_eq!(names, vec!["a.txt", "b.bin"]);
        assert_eq!(plan.count_of(PlannedAction::CreateDirectory), 0);
    }

    #[test]
    fn recursive_mode_maps_relative_paths_and_directories() {
        let (_dir, source, destination) = fixture();
        let plan = plan_dir(&source, &destination, true, false);

        let dirs = plan.count_of(PlannedAction::CreateDirectory);
        let links = plan.count_of(PlannedAction::CreateFileLink);
        assert_eq!(dirs, 3, "sub, sub/deep and empty are mirrored");
        assert_eq!(links, 4, "a.txt, b.bin, sub/c.txt, sub/deep/d.txt");

        assert!(plan
            .actions()
            .any(|e| e.destination == destination.join("sub").join("deep").join("d.txt")));
        assert!(plan.walk_errors.is_empty());
    }

    #[test]
    fn recursive_mode_reuses_an_existing_destination_directory() {
        let (_dir, source, destination) = fixture();
        std::fs::create_dir(destination.join("sub")).unwrap();

        let plan = plan_dir(&source, &destination, true, false);
        assert_eq!(
            plan.count_of(PlannedAction::CreateDirectory),
            2,
            "sub already exists"
        );
        assert_eq!(plan.count_of(PlannedAction::CreateFileLink), 4);
    }

    #[test]
    fn destination_inside_source_is_rejected() {
        let dir = tempdir();
        let source = build_tree(&dir.path().join("source"), &["a.txt"]);
        let destination = source.join("nested");
        std::fs::create_dir(&destination).unwrap();

        let err = validate_paths(&source, &destination).unwrap_err();
        assert!(matches!(err, AppError::Overlap(_)), "got {err:?}");
    }

    #[test]
    fn source_inside_destination_is_rejected() {
        let dir = tempdir();
        let destination = dir.path().join("dest");
        let source = build_tree(&destination.join("source"), &["a.txt"]);

        let err = validate_paths(&source, &destination).unwrap_err();
        assert!(matches!(err, AppError::Overlap(_)), "got {err:?}");
    }

    #[test]
    fn identical_source_and_destination_are_rejected() {
        let (_dir, source, _destination) = fixture();
        let err = validate_paths(&source, &source).unwrap_err();
        assert!(matches!(err, AppError::Overlap(_)), "got {err:?}");
    }

    #[test]
    fn overlap_is_detected_through_a_symbolic_link() {
        if !symlinks_available() {
            return;
        }
        let dir = tempdir();
        let source = build_tree(&dir.path().join("source"), &["a.txt"]);
        let nested = source.join("nested");
        std::fs::create_dir(&nested).unwrap();

        // A link that lands back inside the source tree. Textual comparison misses this.
        let disguised = dir.path().join("disguised");
        std::os::windows::fs::symlink_dir(&nested, &disguised).unwrap();

        let err = validate_paths(&source, &disguised).unwrap_err();
        assert!(matches!(err, AppError::Overlap(_)), "got {err:?}");
    }

    #[test]
    fn overlap_is_detected_regardless_of_casing() {
        let (_dir, source, _destination) = fixture();
        let shouty = PathBuf::from(source.to_string_lossy().to_uppercase());
        let err = validate_paths(&source, &shouty).unwrap_err();
        assert!(matches!(err, AppError::Overlap(_)), "got {err:?}");
    }

    #[test]
    fn existing_regular_destination_is_skipped_not_fatal() {
        let (_dir, source, destination) = fixture();
        std::fs::write(destination.join("a.txt"), "do not touch").unwrap();

        // v2.8 skips the collision and keeps going; aborting here would be a regression.
        let plan = plan_dir(&source, &destination, false, true);
        assert_eq!(plan.entries.len(), 2);
        assert_eq!(
            plan.count_of(PlannedAction::CreateFileLink),
            1,
            "b.bin still planned"
        );

        let blocked = plan
            .entries
            .iter()
            .find(|e| e.destination.ends_with("a.txt"))
            .unwrap();
        assert_eq!(
            blocked.outcome,
            PlanOutcome::Skip(SkipReason::OccupiedByRegularFile),
            "overwrite must never apply to real files"
        );
    }

    #[test]
    fn existing_directory_at_a_file_path_is_skipped() {
        let (_dir, source, destination) = fixture();
        std::fs::create_dir(destination.join("a.txt")).unwrap();

        let plan = plan_dir(&source, &destination, false, true);
        let blocked = plan
            .entries
            .iter()
            .find(|e| e.destination.ends_with("a.txt"))
            .unwrap();
        assert_eq!(
            blocked.outcome,
            PlanOutcome::Skip(SkipReason::OccupiedByDirectory)
        );
    }

    #[test]
    fn existing_symlink_is_create_or_skip_based_on_overwrite() {
        if !symlinks_available() {
            return;
        }
        let (_dir, source, destination) = fixture();
        symlink_file(&source.join("a.txt"), &destination.join("a.txt")).unwrap();

        let plan = plan_dir(&source, &destination, false, false);
        let entry = plan
            .entries
            .iter()
            .find(|e| e.destination.ends_with("a.txt"))
            .unwrap();
        assert_eq!(entry.outcome, PlanOutcome::Skip(SkipReason::LinkExists));

        let plan = plan_dir(&source, &destination, false, true);
        let entry = plan
            .entries
            .iter()
            .find(|e| e.destination.ends_with("a.txt"))
            .unwrap();
        assert_eq!(entry.action(), Some(PlannedAction::ReplaceFileLink));
    }

    #[test]
    fn junction_at_destination_is_never_planned_for_replacement() {
        let (_dir, source, destination) = fixture();
        let junction_target = source.join("sub");
        if !create_junction(&destination.join("a.txt"), &junction_target) {
            return;
        }

        // Overwrite on: v3r_1 would have deleted this, because it only checked the
        // reparse-point attribute and junctions set it too.
        let plan = plan_dir(&source, &destination, false, true);
        let entry = plan
            .entries
            .iter()
            .find(|e| e.destination.ends_with("a.txt"))
            .unwrap();
        assert!(
            matches!(
                entry.outcome,
                PlanOutcome::Skip(SkipReason::OccupiedByForeignReparsePoint { .. })
            ),
            "got {:?}",
            entry.outcome
        );
    }

    #[test]
    fn source_reparse_points_are_reported_and_not_traversed() {
        let dir = tempdir();
        let source = build_tree(&dir.path().join("source"), &["a.txt"]);
        let elsewhere = build_tree(&dir.path().join("elsewhere"), &["secret.txt"]);
        let destination = dir.path().join("dest");
        std::fs::create_dir(&destination).unwrap();
        if !create_junction(&source.join("loop"), &elsewhere) {
            return;
        }

        let plan = plan_dir(&source, &destination, true, false);
        assert!(
            !plan
                .actions()
                .any(|e| e.destination.ends_with("secret.txt")),
            "a junction in the source must not be traversed"
        );
        assert!(plan
            .entries
            .iter()
            .any(|e| e.outcome == PlanOutcome::Skip(SkipReason::SourceIsReparsePoint)));
    }

    #[test]
    fn missing_destination_is_rejected() {
        let (_dir, source, _destination) = fixture();
        let missing = source.parent().unwrap().join("nonexistent");
        let err = validate_destination(&missing).unwrap_err();
        assert!(
            matches!(err, AppError::MissingDestination(_)),
            "got {err:?}"
        );
    }

    #[test]
    fn source_must_match_the_selected_mode() {
        let (_dir, source, _destination) = fixture();
        let file = source.join("a.txt");

        assert!(validate_source(&file, LinkMode::File).is_ok());
        assert!(validate_source(&source, LinkMode::Directory { recursive: false }).is_ok());
        assert!(validate_source(&file, LinkMode::Directory { recursive: false }).is_err());
        assert!(validate_source(&source, LinkMode::File).is_err());
    }

    #[test]
    fn hidden_files_are_included_or_excluded_on_request() {
        let (_dir, source, destination) = fixture();
        let hidden = source.join("hidden.txt");
        std::fs::write(&hidden, "x").unwrap();
        let marked = std::process::Command::new("attrib")
            .arg("+H")
            .arg(&hidden)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !marked {
            return;
        }

        let mut request = PlanRequest::new(
            &source,
            &destination,
            LinkMode::Directory { recursive: false },
        );
        request.include_hidden = true;
        let with = plan_links(request).unwrap();
        request.include_hidden = false;
        let without = plan_links(request).unwrap();

        assert!(with
            .entries
            .iter()
            .any(|e| e.destination.ends_with("hidden.txt")));
        assert!(
            !without
                .entries
                .iter()
                .any(|e| e.destination.ends_with("hidden.txt")),
            "include_hidden=false reproduces Get-ChildItem without -Force"
        );
    }

    #[test]
    fn counts_partition_every_entry() {
        let (_dir, source, destination) = fixture();
        std::fs::write(destination.join("a.txt"), "blocked").unwrap();
        let plan = plan_dir(&source, &destination, true, false);

        assert_eq!(
            plan.action_count() + plan.skipped_count(),
            plan.entries.len(),
            "every entry must be either an action or a skip"
        );
    }

    #[test]
    fn paths_with_spaces_and_unicode_are_planned() {
        let dir = tempdir();
        let source = build_tree(
            &dir.path().join("sou rce ünïcode"),
            &["a file with spaces.txt", "日本語/ファイル.txt"],
        );
        let destination = dir.path().join("dest ination");
        std::fs::create_dir(&destination).unwrap();

        let plan = plan_dir(&source, &destination, true, false);
        assert_eq!(plan.count_of(PlannedAction::CreateFileLink), 2);
        assert!(plan.actions().any(|e| e
            .destination
            .ends_with(Path::new("日本語").join("ファイル.txt"))));
    }
}
