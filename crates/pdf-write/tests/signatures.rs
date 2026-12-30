//! What each signature covers, over signed files of the corpus
//! (`generate_signed.py`), and what Poppler says of the same ones.

use std::sync::{Mutex, PoisonError};
use std::path::{Path, PathBuf};

use pdf_core::{CertificateStatus, PdfDocument, SignatureCoverage, SignatureStatus};
use pdf_render::PopplerDocument;
use pdf_write::signature_coverage;

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus").join(name)
}

/// Both answers for the signature called `field`.
fn check(name: &str, field: &str) -> (SignatureStatus, SignatureCoverage) {
    // With several signed documents open at once, NSS may refuse to check a
    // certificate (SEC_ERROR_REUSED_ISSUER_AND_SERIAL).
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let document = PopplerDocument::open(&corpus(name)).unwrap();
    let signatures = document.signatures();
    let signature = signatures
        .iter()
        .find(|signature| signature.field_name.as_deref() == Some(field))
        .unwrap_or_else(|| panic!("{name} has no {field}: {signatures:?}"));
    if signature.signature_status == SignatureStatus::Valid {
        // Nobody trusts a certificate made for a test.
        assert!(matches!(
            signature.certificate_status,
            CertificateStatus::UnknownIssuer | CertificateStatus::UntrustedIssuer
        ), "{signatures:?}");
    }
    let coverage = signature_coverage(&corpus(name), None).unwrap();
    assert_eq!(coverage.len(), signatures.len(), "both engines see the same signatures");
    (signature.signature_status, coverage[field])
}

#[test]
fn a_signature_that_covers_all_the_file() {
    assert_eq!(check("signed.pdf", "Signature1"), (SignatureStatus::Valid, SignatureCoverage::WholeFile));
}

#[test]
fn what_is_added_later_is_not_covered_although_the_signature_is_valid() {
    assert_eq!(check("signed_added.pdf", "Signature1"), (SignatureStatus::Valid, SignatureCoverage::Part));
    assert_eq!(check("signed_twice.pdf", "Signature1"), (SignatureStatus::Valid, SignatureCoverage::Part));
    assert_eq!(check("signed_twice.pdf", "Signature2"), (SignatureStatus::Valid, SignatureCoverage::WholeFile));
}

#[test]
fn what_is_left_out_beside_the_signature_counts_too() {
    assert_eq!(check("signed_gap.pdf", "Signature1"), (SignatureStatus::Valid, SignatureCoverage::Part));
}

#[test]
fn a_changed_letter_breaks_the_signature() {
    let (status, _) = check("signed_broken.pdf", "Signature1");
    assert_eq!(status, SignatureStatus::DigestMismatch);
}

#[test]
fn a_document_without_signatures_covers_nothing() {
    assert!(signature_coverage(&corpus("form.pdf"), None).unwrap().is_empty());
    assert!(signature_coverage(&corpus("text.pdf"), None).unwrap().is_empty());
}
