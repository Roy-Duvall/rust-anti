use std::fmt;
use std::path::PathBuf;

/// Everything that can go wrong before any filesystem mutation is attempted.
///
/// Per-item failures during execution are *not* represented here; they are collected in
/// [`crate::executor::LinkSummary::failures`] so a partial run can still be reported
/// accurately instead of being collapsed into a single error or, worse, a success.
#[derive(Debug)]
pub enum AppError {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Json {
        path: PathBuf,
        source: serde_json::Error,
    },
    /// The source path is missing or is the wrong kind of item for the selected mode.
    Validation(String),
    /// Source and destination trees overlap; linking would mutate the source.
    Overlap(String),
    /// The destination directory does not exist, matching v2.8's precondition.
    MissingDestination(String),
    /// `%APPDATA%` could not be resolved.
    NoConfigDir,
}

impl AppError {
    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        AppError::Io {
            path: path.into(),
            source,
        }
    }

    pub fn json(path: impl Into<PathBuf>, source: serde_json::Error) -> Self {
        AppError::Json {
            path: path.into(),
            source,
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AppError::Io { path, source } => write!(f, "{}: {}", path.display(), source),
            AppError::Json { path, source } => write!(f, "{}: {}", path.display(), source),
            AppError::Validation(msg)
            | AppError::Overlap(msg)
            | AppError::MissingDestination(msg) => f.write_str(msg),
            AppError::NoConfigDir => f.write_str("Could not determine the %APPDATA% directory."),
        }
    }
}

impl std::error::Error for AppError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            AppError::Io { source, .. } => Some(source),
            AppError::Json { source, .. } => Some(source),
            _ => None,
        }
    }
}
