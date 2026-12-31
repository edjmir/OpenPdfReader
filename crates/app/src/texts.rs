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
        AppError::NotAllowed(need) => return texts.invoke_not_allowed(*need as i32),
        AppError::NotAllowedIn { path } => {
            let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
            return texts.invoke_not_allowed_in(name.as_ref().into());
        }
        AppError::NotToAFile => return texts.invoke_not_to_a_file(),
        AppError::Io { source, .. } => why_io(source),
        AppError::NotAPdf { .. } => Why::NotAPdf,
        AppError::Pdf(PdfError::Open(_) | PdfError::PasswordRequired) => Why::Unreadable,
        AppError::Pdf(PdfError::PageOutOfBounds(_)) => Why::Page,
        AppError::Pdf(PdfError::Render { .. }) => Why::Drawing,
        AppError::Export { .. } => Why::Picture,
        AppError::SameFile { .. } => Why::SameFile,
        AppError::Write(WriteError::NotIncluded(change)) => return not_included(texts, change),
        AppError::Write(error) => match error {
            WriteError::Load(_) => Why::Unreadable,
            WriteError::PageOutOfBounds(_) => Why::Page,
            WriteError::Malformed(_) => Why::Structure,
            WriteError::Save(_) => Why::NotWritten,
            WriteError::Verify(_) => Why::NotVerified,
            WriteError::Encrypt(_) => Why::NotEncrypted,
            WriteError::NoQpdf => Why::NoQpdf,
            WriteError::ProtectionNotKept { .. } => Why::NotEncrypted,
            WriteError::Locked(path) => {
                let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
                return texts.invoke_locked(name.as_ref().into());
            }
            WriteError::NotIncluded(_) => Why::Structure,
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

/// Which change cannot be in the file, and what to do about it.
fn not_included(texts: &Texts, change: &pdf_write::Change) -> SharedString {
    use pdf_write::Change;

    match change {
        Change::Text { original, replacement } => {
            texts.invoke_text_not_included(shortened(original).into(), shortened(replacement).into())
        }
        Change::Image(path) => {
            let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
            texts.invoke_image_not_included(name.as_ref().into())
        }
        Change::Field(name) => texts.invoke_field_not_included(name.into()),
        Change::TextBox(text) => texts.invoke_text_box_not_included(shortened(text).into()),
        Change::DeletedAnnotation => texts.invoke_deletion_not_included(),
    }
}

/// Enough of a text to know which one it is, in one line.
fn shortened(text: &str) -> String {
    const LONGEST: usize = 40;
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= LONGEST {
        return line;
    }
    line.chars().take(LONGEST).chain(['…']).collect()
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

/// What the check of a signature came to, and how serious it is (1 a warning,
/// 2 an error). There is no "all is well": whether a certificate was revoked
/// can only be asked over the Internet, where the program never connects.
pub fn signature_state(signature: &pdf_core::SignatureField) -> (SignatureState, i32) {
    use pdf_core::{CertificateStatus as Cert, SignatureStatus as Sig};
    match signature.signature_status {
        Sig::Valid => match signature.certificate_status {
            Cert::Trusted => (SignatureState::Trusted, 1),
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

/// Whether all that is missing to rely on a signature is to know if its
/// certificate was revoked, or something else that this program cannot tell.
pub fn is_unconfirmed(signature: &pdf_core::SignatureField) -> bool {
    signature.signature_status == pdf_core::SignatureStatus::Valid
        && signature.certificate_status != pdf_core::CertificateStatus::Revoked
}

/// The state of a signature in words: the warning first, and then whether the
/// document is still what was signed, when that was found out.
pub fn signature_status(texts: &Texts, signature: &pdf_core::SignatureField) -> (SharedString, i32) {
    let (state, kind) = signature_state(signature);
    let intact = signature.signature_status == pdf_core::SignatureStatus::Valid;
    if !intact || state == SignatureState::Revoked {
        return (texts.invoke_signature_state(state), kind);
    }
    let status = texts.invoke_signature_covering(state, match signature.coverage {
        pdf_core::SignatureCoverage::WholeFile => 0,
        pdf_core::SignatureCoverage::Part => 1,
        pdf_core::SignatureCoverage::Unknown | pdf_core::SignatureCoverage::Mismatch => 2,
    });
    (status, kind)
}
