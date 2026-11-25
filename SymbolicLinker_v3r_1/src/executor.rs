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

    // The plan may be stale. Re-check before mutating anything.
    let current = match classify(destination) {
        Ok(kind) => kind,
        Err(err) => {
            summary.record_failure(destination, format!("Could not inspect destination: {err}"));
            return;
        }
    };

    match action {
        PlannedAction::CreateDirectory => match current {
            ItemKind::Vacant => match std::fs::create_dir_all(destination) {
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
                if let Err(err) = remove_link(destination) {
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
    std::os::windows::fs::symlink_file(source, destination)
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
}
