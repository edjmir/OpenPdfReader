//! Unified application error types. Messages are user-facing: they are shown
//! verbatim in the status bar.

use std::path::PathBuf;

use thiserror::Error;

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

    /// Engine-level failures (open/render), already user-readable.
    #[error(transparent)]
    Pdf(#[from] pdf_core::PdfError),

    #[error("Could not export image to {}: {reason}", path.display())]
    Export { path: PathBuf, reason: String },

    #[error("Could not update the signature stamps: {reason}")]
    SignatureStamp { reason: String },

    #[error("Could not print: {reason}")]
    Print { reason: String },
}
