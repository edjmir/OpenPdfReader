//! Opening password-protected documents: the read path must flag an
//! encrypted file distinctly and open it once given the right password.
//! Fixture: tests/corpus/encrypted.pdf (text.pdf encrypted AES-256,
//! user password "secret" — see tests/corpus/generate.py).

use std::path::{Path, PathBuf};

use pdf_core::{PdfDocument, PdfError};
use pdf_render::PopplerDocument;

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name)
}

#[test]
fn opening_encrypted_without_a_password_reports_password_required() {
    let result = PopplerDocument::open(&corpus("encrypted.pdf"));
    assert!(
        matches!(result, Err(PdfError::PasswordRequired)),
        "expected PasswordRequired, got {:?}",
        result.map(|_| "a document")
    );
}

#[test]
fn a_wrong_password_still_reports_password_required() {
    let result = PopplerDocument::open_with_password(&corpus("encrypted.pdf"), "wrong");
    assert!(matches!(result, Err(PdfError::PasswordRequired)));
}

#[test]
fn the_right_password_opens_the_document_fully() {
    let document =
        PopplerDocument::open_with_password(&corpus("encrypted.pdf"), "secret").unwrap();
    // encrypted.pdf is text.pdf: two pages, searchable "world" on each.
    assert_eq!(document.page_count(), 2);
    assert_eq!(document.find_text(0, "world").unwrap().len(), 1);
    assert_eq!(document.find_text(1, "world").unwrap().len(), 1);
}

#[test]
fn an_unencrypted_document_ignores_a_password() {
    // A plain document opens with or without a password.
    assert!(PopplerDocument::open(&corpus("text.pdf")).is_ok());
    assert!(PopplerDocument::open_with_password(&corpus("text.pdf"), "unused").is_ok());
}
