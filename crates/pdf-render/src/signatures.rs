//! Digital-signature reading and validation.
//!
//! Poppler validates signatures (CMS/PKCS#7) through its active crypto
//! backend (NSS or GnuTLS). poppler-rs 0.26 exposes the validation call on
//! `FormField`, but `PopplerFormFieldMapping.field` — the only way to reach
//! a page's fields — is not bound safely, so the field pointer is read
//! through the raw ffi struct (the one bit of `unsafe` here; validation
//! itself goes through the safe API). Validation is offline: no OCSP/AIA
//! network calls.

#![deny(unsafe_op_in_unsafe_fn)]

use std::sync::{Mutex, PoisonError};

use glib::translate::{from_glib_none, ToGlibPtr};
use pdf_core::{
    CertificateStatus, CertificateSummary, SignatureCoverage, SignatureField, SignatureStatus,
};
use poppler::{ffi, FormButtonType, FormField, FormFieldType, SignatureValidationFlags};

/// Every form field on `page`, read through the raw ffi mapping struct.
///
/// poppler-rs 0.26 does not bind `PopplerFormFieldMapping.field`, so the
/// field pointer is taken from the ffi struct directly — the only `unsafe`
/// here.
fn page_fields(page: &poppler::Page) -> Vec<FormField> {
    let mut fields = Vec::new();
    for mapping in page.form_field_mapping() {
        // SAFETY: `mapping` is a live PopplerFormFieldMapping owned by the
        // returned Vec; `.field` borrows a PopplerFormField owned by the
        // mapping, which `from_glib_none` wraps by taking its own reference
        // (no ownership transfer).
        let field: FormField = unsafe {
            let raw = ToGlibPtr::<*const ffi::PopplerFormFieldMapping>::to_glib_none(&mapping).0;
            if raw.is_null() || (*raw).field.is_null() {
                continue;
            }
            from_glib_none((*raw).field)
        };
        fields.push(field);
    }
    fields
}

/// Every validated signature in the document, in page order. Empty when
/// the document has none.
pub fn document_signatures(document: &poppler::Document, page_count: usize) -> Vec<SignatureField> {
    let mut signatures = Vec::new();
    for index in 0..page_count {
        let Some(page) = i32::try_from(index).ok().and_then(|i| document.page(i)) else {
            continue;
        };
        for field in page_fields(&page) {
            if field.field_type() == FormFieldType::Signature {
                signatures.push(validate(&field));
            }
        }
    }
    signatures
}

/// Sets the value of the field named `name` in the rendering document, so
/// the next render shows it. Returns whether a field matched.
pub fn set_form_field(
    document: &poppler::Document,
    page_count: usize,
    name: &str,
    value: &pdf_core::FormValue,
) -> bool {
    for index in 0..page_count {
        let Some(page) = i32::try_from(index).ok().and_then(|i| document.page(i)) else {
            continue;
        };
        for field in page_fields(&page) {
            // `name()` is the fully-qualified name (matches lopdf's FQN);
            // `mapping_name()` is the /TM export name (usually absent).
            if field.name().is_none_or(|field_name| field_name != name) {
                continue;
            }
            apply_form_value(&field, value);
            return true;
        }
    }
    false
}

/// Applies `value` to `field` via Poppler's per-type setters.
fn apply_form_value(field: &FormField, value: &pdf_core::FormValue) {
    match value {
        pdf_core::FormValue::Text(text) => field.text_set_text(text),
        pdf_core::FormValue::Checkbox(checked) => field.button_set_state(*checked),
        pdf_core::FormValue::Choice(selection) => {
            // Prefer selecting the matching item; fall back to setting text
            // (editable combos).
            let matched = (0..field.choice_get_n_items()).find(|&item| {
                field
                    .choice_get_item(item)
                    .is_some_and(|option| option == selection.as_str())
            });
            match matched {
                Some(item) => field.choice_select_item(item),
                None => field.choice_set_text(selection),
            }
        }
        // Radio selection is previewed by the overlay (drawn dot), so there
        // is nothing to push into the Poppler render here.
        pdf_core::FormValue::Radio(_) => {}
    }
}

/// Whether the document has any *fillable* field: a text or choice field,
/// or a checkbox/radio button (push buttons and signatures do not count).
pub fn document_has_form_fields(document: &poppler::Document, page_count: usize) -> bool {
    for index in 0..page_count {
        let Some(page) = i32::try_from(index).ok().and_then(|i| document.page(i)) else {
            continue;
        };
        for field in page_fields(&page) {
            let fillable = match field.field_type() {
                FormFieldType::Text | FormFieldType::Choice => true,
                FormFieldType::Button => field.button_get_button_type() != FormButtonType::Push,
                _ => false,
            };
            if fillable {
                return true;
            }
        }
    }
    false
}

/// Validates one signature field offline and summarizes the result. Poppler
/// does not say how much of the file it covers: `pdf_write::signature_coverage`
/// does.
fn validate(field: &FormField) -> SignatureField {
    let flags = SignatureValidationFlags::VALIDATE_CERTIFICATE
        | SignatureValidationFlags::WITHOUT_OCSP_REVOCATION_CHECK;
    let field_name = field.name().map(|name| name.to_string());

    // One at a time in the whole process: Poppler sets up NSS without a lock,
    // and two at once crash inside it (seen with Poppler 26.08).
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let checked = field.signature_validate_sync(flags, gio::Cancellable::NONE);
    drop(turn);

    match checked {
        Ok(info) => SignatureField {
            field_name,
            signer_name: info.signer_name().map(|name| name.to_string()),
            signed_at: info.local_signing_time().and_then(format_datetime),
            signature_status: map_signature_status(info.signature_status()),
            coverage: SignatureCoverage::Unknown,
            certificate_status: map_certificate_status(info.certificate_status()),
            certificate: info.certificate_info().map(summarize_certificate),
        },
        // A field we could not validate is still reported, as unverified.
        Err(_) => SignatureField {
            field_name,
            signer_name: None,
            signed_at: None,
            signature_status: SignatureStatus::NotVerified,
            coverage: SignatureCoverage::Unknown,
            certificate_status: CertificateStatus::NotVerified,
            certificate: None,
        },
    }
}

fn summarize_certificate(info: poppler::CertificateInfo) -> CertificateSummary {
    CertificateSummary {
        subject_common_name: info.subject_common_name().map(|s| s.to_string()),
        subject_organization: info.subject_organization().map(|s| s.to_string()),
        issuer_common_name: info.issuer_common_name().map(|s| s.to_string()),
        issuer_organization: info.issuer_organization().map(|s| s.to_string()),
        expires: info.expiration_time().and_then(format_datetime),
    }
}

/// A date in the time of this computer. Poppler gives the one of the signature
/// so, but those of the certificate in UTC; and 1970 when there is none.
fn format_datetime(datetime: glib::DateTime) -> Option<String> {
    if datetime.to_unix() == 0 {
        return None;
    }
    datetime
        .to_local()
        .ok()?
        .format("%Y-%m-%d %H:%M")
        .ok()
        .map(|formatted| formatted.to_string())
}

fn map_signature_status(status: poppler::SignatureStatus) -> SignatureStatus {
    match status {
        poppler::SignatureStatus::Valid => SignatureStatus::Valid,
        poppler::SignatureStatus::Invalid => SignatureStatus::Invalid,
        poppler::SignatureStatus::DigestMismatch => SignatureStatus::DigestMismatch,
        poppler::SignatureStatus::DecodingError => SignatureStatus::DecodingError,
        poppler::SignatureStatus::GenericError => SignatureStatus::GenericError,
        poppler::SignatureStatus::NotFound => SignatureStatus::NotFound,
        poppler::SignatureStatus::NotVerified => SignatureStatus::NotVerified,
        _ => SignatureStatus::Unknown,
    }
}

fn map_certificate_status(status: poppler::CertificateStatus) -> CertificateStatus {
    match status {
        poppler::CertificateStatus::Trusted => CertificateStatus::Trusted,
        poppler::CertificateStatus::UntrustedIssuer => CertificateStatus::UntrustedIssuer,
        poppler::CertificateStatus::UnknownIssuer => CertificateStatus::UnknownIssuer,
        poppler::CertificateStatus::Revoked => CertificateStatus::Revoked,
        poppler::CertificateStatus::Expired => CertificateStatus::Expired,
        poppler::CertificateStatus::GenericError => CertificateStatus::GenericError,
        poppler::CertificateStatus::NotVerified => CertificateStatus::NotVerified,
        _ => CertificateStatus::Unknown,
    }
}
