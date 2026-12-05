//! What the GUI shows after a run.
//!
//! v3r_1 hard-coded every title, body and icon inside the event handler, where nothing
//! could be tested: the `[[bin]]` target carries `requireAdministrator` and therefore has
//! `test = false`, so a decision left in `main.rs` can never be checked. This module is
//! that decision, moved into the library next to [`LinkSummary::describe`], with the
//! Win32 specifics (`MB_ICON*`) left on the GUI side so the library stays free of
//! message-box constants.

use crate::error::AppError;
use crate::executor::LinkSummary;
use crate::linker::{LinkMode, SkipReason};
use std::path::Path;

/// Which message-box icon a report deserves. Mapped to `MB_ICON*` by the GUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

/// One message box: caption, text, and how loudly to render it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub title: String,
    pub body: String,
    pub severity: Severity,
}

/// v2.8 wording. Kept byte-for-byte where the outcome is the same, so a user moving from
/// the PowerShell script sees the messages they know.
mod wording {
    pub const CREATED: &str = "Symbolic link created successfully!";
    pub const REPLACED: &str = "Symbolic link replaced successfully!";
    pub const LINK_EXISTS: &str = "Symbolic link already exists and overwrite is disabled.";
    pub const REGULAR_FILE: &str =
        "A regular file already exists at destination.\nCannot overwrite regular files.";
    pub const RECURSIVE_HEADING: &str = "Recursive symbolic links operation completed!";
    pub const TOP_LEVEL_HEADING: &str = "Top-level file symbolic links operation completed!";
}

impl LinkSummary {
    /// The presentation of the whole run, in `mode`.
    ///
    /// Directory runs lead with the counts, so they use [`LinkSummary::describe`]. A
    /// single-file run has exactly one outcome and v2.8 gave each of them a distinct
    /// one-line message, which users recognise.
    pub fn report(&self, mode: LinkMode) -> Report {
        let mut report = match mode {
            LinkMode::File => self.file_report(),
            LinkMode::Directory { recursive } => {
                let heading = if recursive {
                    wording::RECURSIVE_HEADING
                } else {
                    wording::TOP_LEVEL_HEADING
                };
                let (title, severity) = self.headline();
                Report {
                    title: title.to_string(),
                    body: self.describe(heading),
                    severity,
                }
            }
        };

        if let Some(hint) = self
            .network_share_hint()
            .or_else(|| self.unsupported_filesystem_hint())
        {
            report.body = format!("{hint}\n\n{}", report.body);
        }
        report
    }

    /// Whether a failure was a reparse-point creation refused on a remote share.
    ///
    /// A share can refuse with `ERROR_PRIVILEGE_NOT_HELD` (1314) or with
    /// `ERROR_INVALID_FUNCTION` (1), depending on how the SMB stack rejects the request.
    /// The Win32 text cannot tell either from a local problem, so the path decides which
    /// explanation the user needs.
    fn network_share_hint(&self) -> Option<&'static str> {
        let refused_on_a_share = self.failures.iter().any(|failure| {
            is_network_path(&failure.path)
                && (is_privilege_denied(&failure.message) || is_invalid_function(&failure.message))
        });
        refused_on_a_share.then_some(
            "Cannot create symbolic links on a network share.\n\n\
             Windows only allows this for an account with administrator rights on the \
             computer that hosts the share. Choose a destination on a local drive, or \
             create the links on the machine that hosts the share.",
        )
    }

    /// Whether a local destination's file system rejected the link outright.
    ///
    /// `ERROR_INVALID_FUNCTION` from `CreateSymbolicLink` on a local path means the volume
    /// does not implement reparse points — exFAT and FAT32 never do. Elevation cannot fix
    /// this; only an NTFS or ReFS destination can hold a symbolic link.
    fn unsupported_filesystem_hint(&self) -> Option<&'static str> {
        let unsupported = self.failures.iter().any(|failure| {
            !is_network_path(&failure.path) && is_invalid_function(&failure.message)
        });
        unsupported.then_some(
            "The destination drive does not support symbolic links.\n\n\
             Windows can only create them on NTFS or ReFS. Drives formatted as exFAT or \
             FAT32 cannot hold symbolic links, even when the app runs as administrator. \
             Choose a destination on an NTFS or ReFS drive.",
        )
    }

    /// The caption and severity for a run, derived from what actually happened.
    ///
    /// A partial run is never captioned "Success": the spec's anti-goal forbids claiming
    /// success for an operation that did not fully happen.
    fn headline(&self) -> (&'static str, Severity) {
        if self.failures.is_empty() {
            return ("Success", Severity::Info);
        }
        if self.created_directories > 0 || self.total_links() > 0 {
            return ("Completed With Errors", Severity::Warning);
        }
        ("Operation Failed", Severity::Error)
    }

    fn file_report(&self) -> Report {
        let (title, severity) = self.headline();

        if !self.failures.is_empty() {
            let detail = self
                .failures
                .iter()
                .map(|f| f.message.clone())
                .collect::<Vec<_>>()
                .join("\n\n");
            return Report {
                title: title.to_string(),
                body: format!("Error creating symbolic link(s):\n\n{detail}"),
                severity,
            };
        }

        if self.replaced_file_links > 0 {
            return Report {
                title: title.to_string(),
                body: wording::REPLACED.to_string(),
                severity,
            };
        }
        if self.created_file_links > 0 {
            return Report {
                title: title.to_string(),
                body: wording::CREATED.to_string(),
                severity,
            };
        }

        // Nothing was created: the single planned entry was skipped, and why decides both
        // the caption and the icon.
        match self.skip_reasons.first().map(|(reason, _)| reason) {
            Some(SkipReason::LinkExists) => Report {
                title: "Skipped".to_string(),
                body: wording::LINK_EXISTS.to_string(),
                severity: Severity::Info,
            },
            Some(SkipReason::OccupiedByRegularFile) | Some(SkipReason::OccupiedByDirectory) => {
                Report {
                    title: "Error".to_string(),
                    body: wording::REGULAR_FILE.to_string(),
                    severity: Severity::Warning,
                }
            }
            Some(reason) => Report {
                title: "Skipped".to_string(),
                body: foreign_message(reason),
                severity: Severity::Warning,
            },
            None => Report {
                title: "Skipped".to_string(),
                body: self.describe("Skipped"),
                severity: Severity::Warning,
            },
        }
    }
}

/// Whether `path` names a location on another computer.
///
/// A path is remote when it is a UNC path (`\\server\share`, `\\?\UNC\server\share`).
/// The device and extended-length local forms (`\\.\C:`, `\\?\C:`) are not.
fn is_network_path(path: &Path) -> bool {
    // Normalise separators so forward-slash UNC paths are recognised too.
    let text = path.as_os_str().to_string_lossy().replace('/', "\\");
    if text.starts_with(r"\\?\UNC\") {
        return true;
    }
    if text.starts_with(r"\\?\") || text.starts_with(r"\\.\") {
        return false;
    }
    text.starts_with(r"\\")
}

/// The Win32 privilege failure, whichever way it reaches us.
fn is_privilege_denied(message: &str) -> bool {
    message.contains("os error 1314") || message.contains("privilege is not held")
}

/// `ERROR_INVALID_FUNCTION`, which a file system returns when it has no reparse support.
fn is_invalid_function(message: &str) -> bool {
    message.contains("(os error 1)")
}

/// Why a skip with no v2.8 counterpart reads the way it does.
///
/// A junction or mount point at the destination is the B4 case: v3r_1 deleted it on
/// overwrite and reported a replacement. The message must say it was left alone, and must
/// not contain the word "replaced" — that word is reserved for an operation that
/// genuinely happened.
fn foreign_message(reason: &SkipReason) -> String {
    let described = reason.describe();
    let mut chars = described.chars();
    let capitalised: String = match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => described,
    };

    match reason {
        SkipReason::OccupiedByForeignReparsePoint { .. } => {
            format!("{capitalised}.\n\nOnly symbolic links are overwritten here.")
        }
        _ => format!("{capitalised}."),
    }
}

impl AppError {
    /// The presentation of a plan that could not even be built.
    pub fn report(&self) -> Report {
        Report {
            title: "Cannot create links".to_string(),
            body: self.to_string(),
            severity: Severity::Error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::{execute_plan, Failure, LinkSummary};
    use crate::linker::{
        plan_links, LinkMode, LinkPlan, PlanEntry, PlanOutcome, PlanRequest, PlannedAction,
        SkipReason,
    };
    use crate::test_support::{build_tree, create_junction, tempdir};
    use std::path::PathBuf;

    fn clean() -> LinkSummary {
        LinkSummary {
            created_file_links: 1,
            ..Default::default()
        }
    }

    fn failed() -> LinkSummary {
        LinkSummary {
            failures: vec![Failure {
                path: PathBuf::from(r"D:\dest\x.txt"),
                message: "Access is denied. (os error 5)".to_string(),
            }],
            ..Default::default()
        }
    }

    #[test]
    fn single_file_created_message_matches_v2_8() {
        let report = clean().report(LinkMode::File);
        assert_eq!(report.title, "Success");
        assert_eq!(report.body, "Symbolic link created successfully!");
        assert_eq!(report.severity, Severity::Info);
    }

    #[test]
    fn single_file_replaced_message_matches_v2_8() {
        let summary = LinkSummary {
            replaced_file_links: 1,
            ..Default::default()
        };
        let report = summary.report(LinkMode::File);
        assert_eq!(report.title, "Success");
        assert_eq!(report.body, "Symbolic link replaced successfully!");
        assert_eq!(report.severity, Severity::Info);
    }

    #[test]
    fn single_file_existing_link_reports_skipped() {
        let summary = LinkSummary {
            skipped: 1,
            skip_reasons: vec![(SkipReason::LinkExists, 1)],
            ..Default::default()
        };
        let report = summary.report(LinkMode::File);
        assert_eq!(report.title, "Skipped");
        assert_eq!(
            report.body,
            "Symbolic link already exists and overwrite is disabled."
        );
        assert_eq!(report.severity, Severity::Info);
    }

    #[test]
    fn single_file_regular_file_conflict_matches_v2_8() {
        let summary = LinkSummary {
            skipped: 1,
            skip_reasons: vec![(SkipReason::OccupiedByRegularFile, 1)],
            ..Default::default()
        };
        let report = summary.report(LinkMode::File);
        assert_eq!(report.title, "Error");
        assert_eq!(
            report.body,
            "A regular file already exists at destination.\nCannot overwrite regular files."
        );
        assert_eq!(report.severity, Severity::Warning);
    }

    /// A real failure from real execution: the message box must carry the underlying
    /// error instead of swallowing it, and must never be captioned as success.
    #[test]
    fn single_file_failure_reports_operation_failed() {
        let dir = tempdir();
        let source = build_tree(&dir.path().join("source"), &["a.txt"]);
        let destination = dir.path().join("dest");
        std::fs::create_dir(&destination).unwrap();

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
        assert!(
            !summary.failures.is_empty(),
            "the fixture must produce a real failure"
        );

        let report = summary.report(LinkMode::File);
        assert_eq!(report.title, "Operation Failed");
        assert_eq!(report.severity, Severity::Error);
        assert!(
            report.body.contains(&summary.failures[0].message),
            "body must carry the underlying error, got: {}",
            report.body
        );
    }

    #[test]
    fn recursive_heading_matches_v2_8() {
        let summary = LinkSummary {
            created_directories: 1,
            created_file_links: 3,
            ..Default::default()
        };
        let report = summary.report(LinkMode::Directory { recursive: true });
        assert!(
            report
                .body
                .starts_with("Recursive symbolic links operation completed!\n\n"),
            "got: {}",
            report.body
        );
    }

    #[test]
    fn top_level_heading_matches_v2_8() {
        let report = clean().report(LinkMode::Directory { recursive: false });
        assert!(
            report
                .body
                .starts_with("Top-level file symbolic links operation completed!\n\n"),
            "got: {}",
            report.body
        );
    }

    #[test]
    fn clean_run_reports_success_with_information_icon() {
        let summary = LinkSummary {
            created_file_links: 4,
            ..Default::default()
        };
        let report = summary.report(LinkMode::Directory { recursive: false });
        assert_eq!(report.title, "Success");
        assert_eq!(report.severity, Severity::Info);
    }

    #[test]
    fn partial_run_never_claims_plain_success() {
        let summary = LinkSummary {
            created_file_links: 3,
            failures: failed().failures,
            ..Default::default()
        };
        let report = summary.report(LinkMode::Directory { recursive: true });
        assert_ne!(report.title, "Success");
        assert_eq!(report.title, "Completed With Errors");
        assert_eq!(report.severity, Severity::Warning);
    }

    #[test]
    fn total_failure_reports_operation_failed() {
        let report = failed().report(LinkMode::Directory { recursive: false });
        assert_eq!(report.title, "Operation Failed");
        assert_eq!(report.severity, Severity::Error);
    }

    /// The real-world case: a remote destination (`\\Cyberai\d\models`) refuses
    /// `CreateSymbolicLink` with 1314 because link creation needs administrator rights on
    /// the machine that hosts the share, not on this one. The raw Win32 text reads like a
    /// local elevation problem, so the report must explain what it actually means.
    #[test]
    fn network_share_privilege_failure_explains_the_limitation() {
        let summary = LinkSummary {
            failures: vec![Failure {
                path: PathBuf::from(r"\\Cyberai\d\models\models_tree.txt"),
                message: "A required privilege is not held by the client. (os error 1314)"
                    .to_string(),
            }],
            ..Default::default()
        };
        let report = summary.report(LinkMode::Directory { recursive: false });
        assert_eq!(report.title, "Operation Failed");
        assert_eq!(report.severity, Severity::Error);
        assert!(
            report
                .body
                .starts_with("Cannot create symbolic links on a network share."),
            "got: {}",
            report.body
        );
        assert!(
            report.body.contains("local drive"),
            "the hint must name the way out, got: {}",
            report.body
        );
        assert!(
            report.body.contains("os error 1314"),
            "the underlying error must stay visible, got: {}",
            report.body
        );
    }

    /// A local 1314 is an elevation problem, not a network-share problem; blaming the
    /// share would send the user to the wrong fix.
    #[test]
    fn local_privilege_failure_is_not_blamed_on_a_network_share() {
        let summary = LinkSummary {
            failures: vec![Failure {
                path: PathBuf::from(r"C:\Users\someone\dest\x.txt"),
                message: "A required privilege is not held by the client. (os error 1314)"
                    .to_string(),
            }],
            ..Default::default()
        };
        let report = summary.report(LinkMode::File);
        assert!(
            !report.body.contains("network share"),
            "got: {}",
            report.body
        );
    }

    /// The second real-world case: `D:` is an exFAT external drive. exFAT and FAT32 do
    /// not implement reparse points, so `CreateSymbolicLink` fails with
    /// `ERROR_INVALID_FUNCTION` (1) even though the process is elevated and the drive is
    /// local. The raw text ("Incorrect function") is useless on its own.
    #[test]
    fn filesystem_without_reparse_support_gets_an_actionable_hint() {
        let summary = LinkSummary {
            failures: vec![Failure {
                path: PathBuf::from(r"D:\To fix\copy.jpg"),
                message: "Incorrect function. (os error 1)".to_string(),
            }],
            ..Default::default()
        };
        let report = summary.report(LinkMode::Directory { recursive: false });
        assert_eq!(report.title, "Operation Failed");
        assert_eq!(report.severity, Severity::Error);
        assert!(
            report
                .body
                .starts_with("The destination drive does not support symbolic links."),
            "got: {}",
            report.body
        );
        assert!(
            report.body.contains("NTFS or ReFS"),
            "the hint must name supported file systems, got: {}",
            report.body
        );
        assert!(
            report.body.contains("os error 1"),
            "the underlying error must stay visible, got: {}",
            report.body
        );
    }

    /// On a UNC path the same "Incorrect function" is a property of the share, not of a
    /// local exFAT/FAT32 volume, so the network explanation must win.
    #[test]
    fn network_invalid_function_is_blamed_on_the_share() {
        let summary = LinkSummary {
            failures: vec![Failure {
                path: PathBuf::from(r"\\server\share\file.txt"),
                message: "Incorrect function. (os error 1)".to_string(),
            }],
            ..Default::default()
        };
        let report = summary.report(LinkMode::File);
        assert!(
            report
                .body
                .starts_with("Cannot create symbolic links on a network share."),
            "got: {}",
            report.body
        );
        assert!(
            !report.body.contains("NTFS or ReFS"),
            "a share must not be blamed on the local file system, got: {}",
            report.body
        );
    }

    /// The B4 case as the user sees it: overwrite is ON and a junction sits at the
    /// destination. v3r_1 reported this as a successful replacement after deleting the
    /// junction; the report must say it was skipped, and the junction must survive.
    #[test]
    fn single_file_junction_is_not_reported_as_replaced() {
        let dir = tempdir();
        let source = build_tree(&dir.path().join("source"), &["a.txt", "sub/"]);
        let destination = dir.path().join("dest");
        std::fs::create_dir(&destination).unwrap();
        if !create_junction(&destination.join("a.txt"), &source.join("sub")) {
            return;
        }

        let file = source.join("a.txt");
        let mut request = PlanRequest::new(&file, &destination, LinkMode::File);
        request.overwrite = true;
        let plan = plan_links(request).expect("planning a single file link must succeed");
        let summary = execute_plan(&plan);

        let report = summary.report(LinkMode::File);
        assert_eq!(report.title, "Skipped");
        assert_eq!(report.severity, Severity::Warning);
        assert!(
            report.body.contains("junction") || report.body.contains("reparse point"),
            "got: {}",
            report.body
        );
        assert!(
            !report.body.contains("replaced"),
            "a junction must never be reported as replaced, got: {}",
            report.body
        );
        assert!(
            destination.join("a.txt").exists(),
            "the junction must survive"
        );
    }

    #[test]
    fn plan_error_reports_cannot_create_links() {
        let err = AppError::Overlap("Source and destination are the same location.".to_string());
        let report = err.report();
        assert_eq!(report.title, "Cannot create links");
        assert_eq!(report.severity, Severity::Error);
        assert!(report.body.contains("same location"));
    }
}
