//! Plan execution.
//!
//! The rule this module exists to enforce: **an operation that did not happen is never
//! reported as one that did.** v3r_1 wrote `symlink_file(..).is_ok()` and counted every
//! failure -- access denied, path too long, invalid name -- as a "skip", then showed
//! "operation completed!" with an information icon. Here, a failure is a failure, it keeps
//! the underlying error text, and [`LinkSummary::had_failures`] drives the icon.
//!
//! Every destination is re-classified immediately before it is touched, because the plan
//! was made earlier and the filesystem can change in between.

use crate::linker::{LinkPlan, PlanEntry, PlanOutcome, PlannedAction, SkipReason};
use crate::reparse::{classify, ItemKind};
use std::borrow::Cow;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Clone)]
pub struct LinkSummary {
    pub created_directories: usize,
    pub created_file_links: usize,
    pub replaced_file_links: usize,
    pub skipped: usize,
    pub failures: Vec<Failure>,
    /// Skips grouped by reason, for a summary that explains itself.
    pub skip_reasons: Vec<(SkipReason, usize)>,
}

#[derive(Debug, Clone)]
pub struct Failure {
    pub path: PathBuf,
    pub message: String,
}

impl LinkSummary {
    pub fn total_links(&self) -> usize {
        self.created_file_links + self.replaced_file_links
    }

    pub fn had_failures(&self) -> bool {
        !self.failures.is_empty()
    }

    /// Every entry in the plan is accounted for exactly once.
    pub fn accounted(&self) -> usize {
        self.created_directories + self.total_links() + self.skipped + self.failures.len()
    }

    fn record_skip(&mut self, reason: &SkipReason) {
        self.skipped += 1;
        match self.skip_reasons.iter_mut().find(|(r, _)| r == reason) {
            Some((_, count)) => *count += 1,
            None => self.skip_reasons.push((reason.clone(), 1)),
        }
    }

    fn record_failure(&mut self, path: &Path, message: impl Into<String>) {
        self.failures.push(Failure {
            path: path.to_path_buf(),
            message: message.into(),
        });
    }

    /// A human-readable report. Never claims success when anything failed.
    pub fn describe(&self, heading: &str) -> String {
        let mut text = format!("{heading}\n\n");

        if self.created_directories > 0 {
            text.push_str(&format!(
                "Directories created: {}\n",
                self.created_directories
            ));
        }
        text.push_str(&format!(
            "File symlinks created: {}\n",
            self.created_file_links
        ));
        if self.replaced_file_links > 0 {
            text.push_str(&format!(
                "File symlinks replaced: {}\n",
                self.replaced_file_links
            ));
        }
        text.push_str(&format!("Skipped: {}\n", self.skipped));
        text.push_str(&format!("Failed: {}\n", self.failures.len()));

        if !self.skip_reasons.is_empty() {
            text.push_str("\nSkipped because:\n");
            let mut reasons = self.skip_reasons.clone();
            reasons.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
            for (reason, count) in reasons {
                text.push_str(&format!("  {} x {}\n", count, reason.describe()));
            }
        }

        if self.had_failures() {
            text.push_str("\nFailures:\n");
            for failure in self.failures.iter().take(MAX_REPORTED_FAILURES) {
                text.push_str(&format!(
                    "  {}\n    {}\n",
                    failure.path.display(),
                    failure.message
                ));
            }
            if self.failures.len() > MAX_REPORTED_FAILURES {
                text.push_str(&format!(
                    "  ... and {} more\n",
                    self.failures.len() - MAX_REPORTED_FAILURES
                ));
            }
        }

        text
    }
}

const MAX_REPORTED_FAILURES: usize = 12;

pub fn execute_plan(plan: &LinkPlan) -> LinkSummary {
    let mut summary = LinkSummary::default();

    for (path, message) in &plan.walk_errors {
        summary.record_failure(path, format!("Could not read source: {message}"));
    }

    for entry in &plan.entries {
        match &entry.outcome {
            PlanOutcome::Skip(reason) => summary.record_skip(reason),
            PlanOutcome::Create(action) => execute_entry(entry, *action, &mut summary),
        }
    }

    summary
}

fn execute_entry(entry: &PlanEntry, action: PlannedAction, summary: &mut LinkSummary) {
    let destination = &entry.destination;
    let fs_destination = match extended_path(destination) {
        Ok(path) => path,
        Err(err) => {
            summary.record_failure(
                destination,
                format!("Could not resolve the destination path: {err}"),
            );
            return;
        }
    };

    // The plan may be stale. Re-check before mutating anything.
    let current = match classify(fs_destination.as_ref()) {
        Ok(kind) => kind,
        Err(err) => {
            summary.record_failure(destination, format!("Could not inspect destination: {err}"));
            return;
        }
    };

    match action {
        PlannedAction::CreateDirectory => match current {
            ItemKind::Vacant => match std::fs::create_dir_all(fs_destination.as_ref()) {
                Ok(()) => summary.created_directories += 1,
                Err(err) => summary
                    .record_failure(destination, format!("Could not create directory: {err}")),
            },
            // Appeared since planning. Reusing it is what v2.8 does.
            ItemKind::Directory => {}
            other => summary.record_skip(&SkipReason::DestinationUnreadable(format!(
                "{} appeared at the destination since planning",
                other.describe()
            ))),
        },

        PlannedAction::CreateFileLink => match current {
            ItemKind::Vacant => create_link(&entry.source, destination, summary, false),
            // Something appeared since planning. The user did not ask for a replacement,
            // so skip rather than widening the overwrite the plan authorised.
            other => summary.record_skip(&appeared_since_planning(&other)),
        },

        PlannedAction::ReplaceFileLink => match current {
            ItemKind::Vacant => create_link(&entry.source, destination, summary, false),
            ItemKind::Symlink => {
                if let Err(err) = remove_link(fs_destination.as_ref()) {
                    // Do not attempt the link anyway: v3r_1's `let _ = remove_file(..)`
                    // hid this and then mislabelled the follow-up failure as a skip.
                    summary.record_failure(
                        destination,
                        format!("Could not remove the existing symbolic link: {err}"),
                    );
                    return;
                }
                create_link(&entry.source, destination, summary, true)
            }
            // Replacement was authorised for a symbolic link, not for whatever this is.
            other => summary.record_skip(&appeared_since_planning(&other)),
        },
    }
}

fn appeared_since_planning(kind: &ItemKind) -> SkipReason {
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

/// Removes a path already confirmed to be a symbolic link.
///
/// A link to a directory is a directory entry on Windows and must go through
/// `remove_dir`; `remove_file` fails on it. v3r_1 only ever called `remove_file`, so
/// directory links could never be replaced and the failure was swallowed.
fn remove_link(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(_) if path.symlink_metadata().map(|m| m.is_dir()).unwrap_or(false) => {
            std::fs::remove_dir(path)
        }
        Err(err) => Err(err),
    }
}

/// The extended-length form of `path`, when Windows needs it.
///
/// Win32 rejects paths of `MAX_PATH` (260) characters or more unless they are
/// extended-length paths (`\\?\...`), and `CreateSymbolicLinkW` checks the *target* as
/// well as the link. That is why a short destination can still fail with
/// `ERROR_INVALID_PARAMETER` (os error 87): the source it points at is too long.
///
/// Declaring `longPathAware` in the manifest would only help on machines that also enable
/// `LongPathsEnabled`, so the path is converted instead -- that works everywhere.
#[cfg(windows)]
fn extended_path(path: &Path) -> std::io::Result<Cow<'_, Path>> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    const MAX_PATH: usize = 260;

    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.len() < MAX_PATH || is_device_path(&wide) {
        return Ok(Cow::Borrowed(path));
    }

    // Extended-length paths must be absolute and are not normalised by Win32, so resolve
    // `.`/`..` (and the current directory for a relative path) first.
    let absolute = std::path::absolute(path)?;
    let absolute_wide: Vec<u16> = absolute.as_os_str().encode_wide().collect();

    let mut prefixed: Vec<u16> = Vec::with_capacity(absolute_wide.len() + 8);
    prefixed.extend_from_slice(&[
        u16::from(b'\\'),
        u16::from(b'\\'),
        u16::from(b'?'),
        u16::from(b'\\'),
    ]);
    if absolute_wide.starts_with(&[u16::from(b'\\'), u16::from(b'\\')]) {
        // `\\server\share` becomes `\\?\UNC\server\share`.
        prefixed.extend_from_slice(&[
            u16::from(b'U'),
            u16::from(b'N'),
            u16::from(b'C'),
            u16::from(b'\\'),
        ]);
        prefixed.extend_from_slice(&absolute_wide[2..]);
    } else {
        prefixed.extend_from_slice(&absolute_wide);
    }

    Ok(Cow::Owned(PathBuf::from(OsString::from_wide(&prefixed))))
}

/// Whether `wide` already is a `\\?\` or `\\.\` device path.
#[cfg(windows)]
fn is_device_path(wide: &[u16]) -> bool {
    wide.len() >= 4
        && wide[0] == u16::from(b'\\')
        && wide[1] == u16::from(b'\\')
        && (wide[2] == u16::from(b'?') || wide[2] == u16::from(b'.'))
        && wide[3] == u16::from(b'\\')
}

#[cfg(not(windows))]
fn extended_path(path: &Path) -> std::io::Result<Cow<'_, Path>> {
    Ok(Cow::Borrowed(path))
}

fn create_link(source: &Path, destination: &Path, summary: &mut LinkSummary, replacing: bool) {
    match symlink_file(source, destination) {
        Ok(()) => {
            if replacing {
                summary.replaced_file_links += 1;
            } else {
                summary.created_file_links += 1;
            }
        }
        Err(err) => summary.record_failure(
            destination,
            format!(
                "Could not create symbolic link to {}: {}",
                source.display(),
                err
            ),
        ),
    }
}

#[cfg(windows)]
fn symlink_file(source: &Path, destination: &Path) -> std::io::Result<()> {
    let source = extended_path(source)?;
    let destination = extended_path(destination)?;
    std::os::windows::fs::symlink_file(source.as_ref(), destination.as_ref())
}

#[cfg(not(windows))]
fn symlink_file(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(source, destination)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linker::{plan_links, LinkMode, PlanRequest};
    use crate::test_support::{
        build_tree, create_junction, list_tree, symlink_file as make_symlink, symlinks_available,
        tempdir,
    };

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempdir();
        let source = build_tree(&dir.path().join("source"), &["a.txt", "b.bin", "sub/c.txt"]);
        let destination = dir.path().join("dest");
        std::fs::create_dir(&destination).unwrap();
        (dir, source, destination)
    }

    fn run(source: &Path, destination: &Path, recursive: bool, overwrite: bool) -> LinkSummary {
        let mut request = PlanRequest::new(source, destination, LinkMode::Directory { recursive });
        request.overwrite = overwrite;
        let plan = plan_links(request).unwrap();
        let summary = execute_plan(&plan);
        assert_eq!(
            summary.accounted(),
            plan.entries.len() + plan.walk_errors.len(),
            "every planned entry must appear in the summary exactly once"
        );
        summary
    }

    #[test]
    fn execute_plan_creates_file_symlink() {
        if !symlinks_available() {
            return;
        }
        let (_dir, source, destination) = fixture();
        let summary = run(&source, &destination, false, false);

        assert!(!summary.had_failures(), "{:?}", summary.failures);
        assert_eq!(summary.created_file_links, 2);
        assert_eq!(summary.skipped, 0);
        assert_eq!(
            std::fs::read_link(destination.join("a.txt")).unwrap(),
            source.join("a.txt")
        );
    }

    #[test]
    fn execute_plan_creates_directory_mirror() {
        if !symlinks_available() {
            return;
        }
        let (_dir, source, destination) = fixture();
        let summary = run(&source, &destination, true, false);

        assert!(!summary.had_failures(), "{:?}", summary.failures);
        assert_eq!(summary.created_directories, 1);
        assert_eq!(summary.created_file_links, 3);
        assert!(destination.join("sub").is_dir());
        assert!(
            !std::fs::symlink_metadata(destination.join("sub"))
                .unwrap()
                .is_symlink(),
            "mirrored directories are real directories, matching v2.8"
        );
    }

    #[test]
    fn execute_plan_leaves_the_source_untouched() {
        if !symlinks_available() {
            return;
        }
        let (_dir, source, destination) = fixture();
        let before = list_tree(&source);
        run(&source, &destination, true, false);
        assert_eq!(list_tree(&source), before);
    }

    #[test]
    fn execute_plan_skips_existing_regular_file() {
        let (_dir, source, destination) = fixture();
        std::fs::write(destination.join("a.txt"), "existing").unwrap();

        let summary = run(&source, &destination, false, true);
        assert!(summary.skipped >= 1);
        assert_eq!(
            std::fs::read_to_string(destination.join("a.txt")).unwrap(),
            "existing",
            "a regular file must never be replaced"
        );
    }

    #[test]
    fn execute_plan_replaces_only_existing_symlink_when_overwrite() {
        if !symlinks_available() {
            return;
        }
        let (_dir, source, destination) = fixture();
        make_symlink(&source.join("b.bin"), &destination.join("a.txt")).unwrap();

        let summary = run(&source, &destination, false, false);
        assert_eq!(summary.replaced_file_links, 0);
        assert_eq!(
            std::fs::read_link(destination.join("a.txt")).unwrap(),
            source.join("b.bin"),
            "overwrite off leaves the link alone"
        );

        let summary = run(&source, &destination, false, true);
        assert_eq!(summary.replaced_file_links, 1);
        assert_eq!(
            std::fs::read_link(destination.join("a.txt")).unwrap(),
            source.join("a.txt"),
            "overwrite on repoints the link"
        );
    }

    #[test]
    fn execute_plan_rechecks_destination() {
        if !symlinks_available() {
            return;
        }
        let (_dir, source, destination) = fixture();
        let plan = plan_links(PlanRequest::new(
            &source,
            &destination,
            LinkMode::Directory { recursive: false },
        ))
        .unwrap();
        assert_eq!(plan.action_count(), 2);

        // Someone drops a real file in between planning and execution.
        std::fs::write(destination.join("a.txt"), "sneaky").unwrap();

        let summary = execute_plan(&plan);
        assert_eq!(summary.created_file_links, 1, "b.bin still links");
        assert_eq!(summary.skipped, 1, "a.txt is re-checked and skipped");
        assert_eq!(
            std::fs::read_to_string(destination.join("a.txt")).unwrap(),
            "sneaky"
        );
    }

    #[test]
    fn execute_plan_never_removes_regular_or_junction_destination() {
        let (_dir, source, destination) = fixture();
        std::fs::write(destination.join("a.txt"), "regular").unwrap();
        let junction_made = create_junction(&destination.join("b.bin"), &source.join("sub"));

        let summary = run(&source, &destination, false, true);

        assert_eq!(
            std::fs::read_to_string(destination.join("a.txt")).unwrap(),
            "regular"
        );
        if junction_made {
            assert!(
                destination.join("b.bin").exists(),
                "the junction must survive"
            );
            assert!(
                source.join("sub").join("c.txt").exists(),
                "the junction target must be intact"
            );
            assert!(summary
                .skip_reasons
                .iter()
                .any(|(r, _)| matches!(r, SkipReason::OccupiedByForeignReparsePoint { .. })));
        }
    }

    #[test]
    fn execute_plan_records_a_failure_rather_than_a_skip() {
        // A name no Windows filesystem will accept, so link creation must fail. The point
        // is that it lands in `failures`, not in `skipped`.
        let (_dir, source, destination) = fixture();
        let plan = LinkPlan {
            mode: LinkMode::File,
            entries: vec![PlanEntry {
                source: source.join("a.txt"),
                destination: destination.join("bad\u{0}name.txt"),
                outcome: PlanOutcome::Create(PlannedAction::CreateFileLink),
            }],
            walk_errors: Vec::new(),
        };

        let summary = execute_plan(&plan);
        assert_eq!(
            summary.skipped, 0,
            "a failure must never be counted as a skip"
        );
        assert_eq!(summary.failures.len(), 1);
        assert_eq!(summary.created_file_links, 0);
    }

    #[test]
    fn walk_errors_become_failures() {
        let plan = LinkPlan {
            mode: LinkMode::Directory { recursive: true },
            entries: Vec::new(),
            walk_errors: vec![(PathBuf::from(r"C:\locked"), "access is denied".to_string())],
        };
        let summary = execute_plan(&plan);
        assert_eq!(summary.failures.len(), 1);
        assert!(summary.failures[0].message.contains("access is denied"));
    }

    #[test]
    fn describe_reports_failures_and_never_claims_plain_success() {
        let mut summary = LinkSummary {
            created_file_links: 3,
            ..Default::default()
        };
        summary.record_skip(&SkipReason::LinkExists);
        summary.record_failure(
            Path::new(r"D:\dest\x.txt"),
            "Access is denied. (os error 5)",
        );

        let text = summary.describe("Operation finished.");
        assert!(text.contains("File symlinks created: 3"));
        assert!(text.contains("Skipped: 1"));
        assert!(text.contains("Failed: 1"));
        assert!(text.contains("Access is denied"));
        assert!(summary.had_failures());
    }

    #[test]
    fn describe_groups_skip_reasons() {
        let mut summary = LinkSummary::default();
        summary.record_skip(&SkipReason::LinkExists);
        summary.record_skip(&SkipReason::LinkExists);
        summary.record_skip(&SkipReason::OccupiedByRegularFile);

        let text = summary.describe("Done.");
        assert!(
            text.contains("2 x a symbolic link already exists"),
            "{text}"
        );
        assert!(text.contains("1 x a regular file is in the way"), "{text}");
        assert_eq!(summary.skipped, 3);
    }

    #[test]
    fn directory_symlink_at_destination_can_be_removed() {
        if !symlinks_available() {
            return;
        }
        let dir = tempdir();
        let target = dir.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let link = dir.path().join("link");
        std::os::windows::fs::symlink_dir(&target, &link).unwrap();

        // remove_file alone fails on a directory link; remove_link must fall back.
        remove_link(&link).expect("a directory symlink must be removable");
        assert!(!link.exists());
        assert!(target.is_dir(), "the link target must survive");
    }

    #[cfg(windows)]
    fn create_long_directory(path: &Path) {
        std::fs::create_dir_all(extended_path(path).unwrap().as_ref())
            .expect("could not create a long directory");
    }

    #[cfg(windows)]
    #[test]
    fn extended_path_leaves_short_and_device_paths_alone() {
        let short = Path::new(r"C:\short\file.txt");
        assert!(matches!(extended_path(short).unwrap(), Cow::Borrowed(_)));

        let device = PathBuf::from(format!(r"\\?\C:\{}", "v".repeat(250)));
        assert_eq!(extended_path(&device).unwrap().as_ref(), device.as_path());
    }

    #[cfg(windows)]
    #[test]
    fn extended_path_prefixes_long_local_paths() {
        let long = PathBuf::from(format!(r"C:\{}\file.txt", "a".repeat(250)));
        let converted = extended_path(&long).unwrap();
        let text = converted.as_ref().as_os_str().to_string_lossy();
        assert!(text.starts_with(r"\\?\C:\"), "{text}");
        assert!(text.ends_with(r"\file.txt"), "{text}");
    }

    #[cfg(windows)]
    #[test]
    fn extended_path_prefixes_long_unc_paths_with_unc() {
        let long = PathBuf::from(format!(r"\\server\share\{}\file.txt", "b".repeat(250)));
        let converted = extended_path(&long).unwrap();
        let text = converted.as_ref().as_os_str().to_string_lossy();
        assert!(text.starts_with(r"\\?\UNC\server\share\"), "{text}");
    }

    /// `std::os::windows::fs::symlink_file` converts the *link* with `maybe_verbatim` but
    /// passes the *target* straight through, so a target over `MAX_PATH` is rejected with
    /// `ERROR_INVALID_PARAMETER` (87) once the process holds the symlink privilege.
    ///
    /// An unelevated run fails with 1314 before Win32 inspects the path, so this test only
    /// has teeth in elevated CI; the path conversion is covered by the tests above.
    #[cfg(windows)]
    #[test]
    fn long_targets_are_not_rejected_as_invalid_parameters() {
        let dir = tempdir();
        let long_dir = dir.path().join("source").join("s".repeat(250));
        let source = long_dir.join("payload.srt");
        create_long_directory(&long_dir);
        std::fs::write(extended_path(&source).unwrap().as_ref(), "payload").unwrap();
        let destination = dir.path().join("short-name.srt");

        match symlink_file(&source, &destination) {
            Ok(()) => {}
            Err(err) => assert_ne!(
                err.raw_os_error(),
                Some(87),
                "Win32 must receive an extended-length target, got: {err}"
            ),
        }

        let _ = std::fs::remove_dir_all(extended_path(&long_dir).unwrap().as_ref());
    }

    /// The real-world failure: a 258-character destination and a 264-character source.
    /// `CreateSymbolicLinkW` validates the target too, so it returned
    /// `ERROR_INVALID_PARAMETER` (os error 87) even though the link path was legal.
    #[cfg(windows)]
    #[test]
    fn execute_plan_creates_a_link_when_the_source_exceeds_max_path() {
        use std::os::windows::ffi::OsStrExt;

        if !symlinks_available() {
            return;
        }
        let dir = tempdir();
        let long_dir = dir.path().join("source").join("s".repeat(240));
        let source = long_dir.join("payload.txt");
        assert!(
            source.as_os_str().encode_wide().count() >= 260,
            "the fixture must actually exceed MAX_PATH"
        );
        create_long_directory(&long_dir);
        std::fs::write(extended_path(&source).unwrap().as_ref(), "payload").unwrap();

        let destination = dir.path().join("dest");
        std::fs::create_dir(&destination).unwrap();
        let plan = LinkPlan {
            mode: LinkMode::File,
            entries: vec![PlanEntry {
                source: source.clone(),
                destination: destination.join("payload.txt"),
                outcome: PlanOutcome::Create(PlannedAction::CreateFileLink),
            }],
            walk_errors: Vec::new(),
        };

        let summary = execute_plan(&plan);
        assert!(!summary.had_failures(), "{:?}", summary.failures);
        assert_eq!(summary.created_file_links, 1);
        assert_eq!(
            std::fs::read_to_string(destination.join("payload.txt")).unwrap(),
            "payload"
        );

        let _ = std::fs::remove_dir_all(extended_path(&long_dir).unwrap().as_ref());
    }

    /// A destination that is itself over `MAX_PATH` must survive `classify`, directory
    /// creation, and link creation -- not just the final API call.
    #[cfg(windows)]
    #[test]
    fn execute_plan_creates_a_link_inside_a_destination_exceeding_max_path() {
        use std::os::windows::ffi::OsStrExt;

        if !symlinks_available() {
            return;
        }
        let dir = tempdir();
        let source = dir.path().join("payload.txt");
        std::fs::write(&source, "payload").unwrap();

        let long_destination_dir = dir.path().join("dest").join("d".repeat(240));
        let destination = long_destination_dir.join("payload.txt");
        assert!(
            destination.as_os_str().encode_wide().count() >= 260,
            "the fixture must actually exceed MAX_PATH"
        );
        create_long_directory(&long_destination_dir);

        let plan = LinkPlan {
            mode: LinkMode::File,
            entries: vec![PlanEntry {
                source: source.clone(),
                destination: destination.clone(),
                outcome: PlanOutcome::Create(PlannedAction::CreateFileLink),
            }],
            walk_errors: Vec::new(),
        };

        let summary = execute_plan(&plan);
        assert!(!summary.had_failures(), "{:?}", summary.failures);
        assert_eq!(summary.created_file_links, 1);
        assert_eq!(
            std::fs::read_to_string(extended_path(&destination).unwrap().as_ref()).unwrap(),
            "payload"
        );

        let _ = std::fs::remove_dir_all(extended_path(&long_destination_dir).unwrap().as_ref());
    }
}
