//! Signature reading. A document with no signature fields yields an empty
//! list (the common case). Validating a real signed PDF is exercised by a
//! corpus fixture when present (see tests/corpus/signed.pdf); the plain
//! corpus files pin the no-signature path.

use std::path::{Path, PathBuf};

use pdf_core::{CertificateStatus, PdfDocument, SignatureStatus};
use pdf_render::PopplerDocument;

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name)
}

#[test]
fn setting_a_form_field_value_matches_by_name() {
    use pdf_core::FormValue;
    let document = PopplerDocument::open(&corpus("form.pdf")).unwrap();
    // The corpus form has text field "fullname" and checkbox "subscribe".
    assert!(document.set_form_field("fullname", &FormValue::Text("Nuevo".to_owned())));
    assert!(document.set_form_field("subscribe", &FormValue::Checkbox(true)));
    // An unknown field is reported as not found.
    assert!(!document.set_form_field("nope", &FormValue::Text("x".to_owned())));
}

#[test]
fn documents_without_signatures_report_none() {
    for name in ["minimal.pdf", "text.pdf", "three-pages.pdf", "scan.pdf"] {
        let document = PopplerDocument::open(&corpus(name)).unwrap();
        assert!(
            document.signatures().is_empty(),
            "{name} unexpectedly reported signatures"
        );
    }
}

#[test]
fn a_self_signed_fixture_validates_as_valid_but_untrusted() {
    // Optional: only runs once the fixture is generated (needs signing
    // tooling — see tests/corpus/generate_signed.sh). Also needs Poppler
    // built with a crypto backend (NSS/GnuTLS).
    let path = corpus("signed.pdf");
    if !path.exists() {
        eprintln!("skipping: tests/corpus/signed.pdf not generated");
        return;
    }
    let document = PopplerDocument::open(&path).unwrap();
    let signatures = document.signatures();
    assert_eq!(signatures.len(), 1, "expected one signature");
    let signature = &signatures[0];

    // Bytes intact → the signature itself is valid…
    assert_eq!(signature.signature_status, SignatureStatus::Valid);
    // …but a self-signed cert is not chained to a trusted root.
    assert!(
        matches!(
            signature.certificate_status,
            CertificateStatus::UnknownIssuer | CertificateStatus::UntrustedIssuer
        ),
        "self-signed cert should be untrusted, got {:?}",
        signature.certificate_status
    );
    // The signer/certificate details came through.
    assert!(signature.signer_name.is_some() || signature.certificate.is_some());
}
