//! Turns what went wrong, and what a control has in hand, into what the user
//! reads. The words are in `ui/texts.slint`, with their translations.

use slint::{ComponentHandle, SharedString};

use crate::error::AppError;
use crate::text_looks::Lack;
use crate::{AppWindow, SignatureState, Texts, Why};

/// The texts in the language in use.
pub fn texts(window: &AppWindow) -> Texts<'_> {
    window.global::<Texts>()
}

fn why_io(error: &std::io::Error) -> Why {
    match error.kind() {
        std::io::ErrorKind::NotFound => Why::Gone,
        std::io::ErrorKind::PermissionDenied => Why::Forbidden,
        std::io::ErrorKind::StorageFull => Why::DiskFull,
        _ => Why::Unknown,
    }
}

/// Why something failed, as a sentence. The technical detail, which is in
/// English and may say nothing to the user, goes to the log.
pub fn reason(texts: &Texts, error: &AppError) -> SharedString {
    use pdf_core::PdfError;
    use pdf_write::WriteError;

    eprintln!("{error}");
    let why = match error {
        AppError::Pdf(PdfError::OutOfMemory { megabytes }) => {
            return texts.invoke_out_of_memory(i32::try_from(*megabytes).unwrap_or(i32::MAX));
        }
        AppError::Stamp { name, problem } => return texts.invoke_stamp_problem(*problem, name.into()),
        AppError::Io { source, .. } => why_io(source),
        AppError::NotAPdf { .. } => Why::NotAPdf,
        AppError::Pdf(PdfError::Open(_) | PdfError::PasswordRequired) => Why::Unreadable,
        AppError::Pdf(PdfError::PageOutOfBounds(_)) => Why::Page,
        AppError::Pdf(PdfError::Render { .. }) => Why::Drawing,
        AppError::Export { .. } => Why::Picture,
        AppError::Write(error) => match error {
            WriteError::Load(_) => Why::Unreadable,
            WriteError::PageOutOfBounds(_) => Why::Page,
            WriteError::Malformed(_) => Why::Structure,
            WriteError::Save(_) => Why::NotWritten,
            WriteError::Verify(_) => Why::NotVerified,
            WriteError::Encrypt(_) => Why::NotEncrypted,
        },
        AppError::Picture { .. } => Why::NotAPicture,
        AppError::NoSettingsFolder => Why::NoSettingsFolder,
        AppError::PrintDialog(_) => Why::PrintDialog,
        AppError::Printing(_) => Why::Printing,
        AppError::PrintUnsupported => Why::PrintUnsupported,
        AppError::Stopped => Why::Stopped,
    };
    texts.invoke_why(why)
}

/// As [`reason`], for the recognition of text.
pub fn ocr_reason(texts: &Texts, error: &pdf_ocr::OcrError) -> SharedString {
    eprintln!("{error}");
    texts.invoke_why(match error {
        pdf_ocr::OcrError::Init { .. } => Why::OcrLanguage,
        pdf_ocr::OcrError::Recognize(_) => Why::Ocr,
    })
}

/// What a font lacks.
pub fn lack(texts: &Texts, lack: &Lack) -> SharedString {
    match lack {
        Lack::Style { font, style } => texts.invoke_missing_style(font.into(), style.bold, style.italic),
        Lack::Characters { font, characters } => {
            texts.invoke_missing_characters(font.into(), characters.into())
        }
    }
}

/// What the check of a signature came to, and how serious it is (0 fine,
/// 1 a warning, 2 an error).
pub fn signature_state(signature: &pdf_core::SignatureField) -> (SignatureState, i32) {
    use pdf_core::{CertificateStatus as Cert, SignatureStatus as Sig};
    match signature.signature_status {
        Sig::Valid => match signature.certificate_status {
            Cert::Trusted => (SignatureState::Valid, 0),
            Cert::UnknownIssuer | Cert::UntrustedIssuer => (SignatureState::Untrusted, 1),
            Cert::Expired => (SignatureState::Expired, 1),
            Cert::Revoked => (SignatureState::Revoked, 2),
            _ => (SignatureState::Unchecked, 1),
        },
        Sig::DigestMismatch => (SignatureState::Modified, 2),
        Sig::Invalid => (SignatureState::Invalid, 2),
        Sig::DecodingError | Sig::GenericError => (SignatureState::Unverifiable, 2),
        Sig::NotVerified => (SignatureState::NoBackend, 1),
        Sig::NotFound => (SignatureState::Missing, 1),
        Sig::Unknown => (SignatureState::Unknown, 1),
    }
}
