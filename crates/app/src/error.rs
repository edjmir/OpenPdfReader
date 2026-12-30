//! Unified application error types. Their messages are for the log, in English;
//! what the user reads is chosen in `texts.rs`.

use std::path::PathBuf;

use thiserror::Error;

use crate::StampProblem;
use crate::restrictions::Need;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("Could not read {}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("{} is not a PDF file", path.display())]
    NotAPdf { path: PathBuf },

    /// Engine-level failures (open/render).
    #[error(transparent)]
    Pdf(#[from] pdf_core::PdfError),

    #[error("Could not export image to {}: {reason}", path.display())]
    Export { path: PathBuf, reason: String },

    #[error(transparent)]
    Write(#[from] pdf_write::WriteError),

    /// A picture that is not one, or not one of the formats read here.
    #[error("Could not read the picture {}: {reason}", path.display())]
    Picture { path: PathBuf, reason: String },

    /// The problem is with the stamp called `name`, or with that new name.
    #[error("Signature stamp {name:?}: {problem:?}")]
    Stamp { name: String, problem: StampProblem },

    #[error("There is no configuration folder")]
    NoSettingsFolder,

    #[error("The system print dialog is not available: {0}")]
    PrintDialog(String),

    #[error("Could not print: {0}")]
    Printing(String),

    #[cfg_attr(unix, allow(dead_code))]
    #[error("Printing needs the XDG desktop portal, which this platform does not have")]
    PrintUnsupported,

    #[error("{} is the open document", path.display())]
    SameFile { path: PathBuf },

    #[error("The document does not allow it ({0:?})")]
    NotAllowed(Need),

    /// One of those to merge has limits.
    #[error("{} does not allow everything", path.display())]
    NotAllowedIn { path: PathBuf },

    #[error("Printing to a file would make one without the limits of the document")]
    NotToAFile,

    /// The thread doing the work ended without a result.
    #[error("The work stopped before it was done")]
    Stopped,
}

/// Why a document did not open, as far as the user can do something about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenFailure {
    Missing,
    Forbidden,
    /// Damaged, not a PDF, or not even a file.
    Unreadable,
}

impl AppError {
    pub fn open_failure(&self) -> OpenFailure {
        match self {
            Self::Io { source, .. } => match source.kind() {
                std::io::ErrorKind::NotFound => OpenFailure::Missing,
                std::io::ErrorKind::PermissionDenied => OpenFailure::Forbidden,
                _ => OpenFailure::Unreadable,
            },
            _ => OpenFailure::Unreadable,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::app::Document;

    fn failure(path: &Path) -> OpenFailure {
        match Document::open(path) {
            Ok(_) => panic!("{} should not open", path.display()),
            Err(error) => error.open_failure(),
        }
    }

    #[test]
    fn tells_apart_why_a_document_does_not_open() {
        let folder = std::env::temp_dir().join("openpdfreader-test-open-failure");
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(failure(&folder.join("missing.pdf")), OpenFailure::Missing);
        assert_eq!(failure(&folder), OpenFailure::Unreadable);

        // Looks like a PDF, but only at the start.
        let broken = folder.join("broken.pdf");
        std::fs::write(&broken, b"%PDF-1.4\nnothing else").unwrap();
        assert_eq!(failure(&broken), OpenFailure::Unreadable);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o000)).unwrap();
            // Root reads it all the same.
            if std::fs::read(&broken).is_err() {
                assert_eq!(failure(&broken), OpenFailure::Forbidden);
            }
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
