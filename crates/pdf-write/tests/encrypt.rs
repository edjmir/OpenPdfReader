//! End-to-end encryption tests: qpdf writes an AES-256 copy and Poppler
//! (the read engine, via the new password API) must open it only with the
//! right password — and the pending edits must survive the encryption.
//! Skipped when the qpdf binary is absent (it is a documented system dep,
//! present on the dev machine and required by CI once configured).

use std::path::{Path, PathBuf};
use std::process::Command;

use pdf_core::{PageRotation, PdfDocument, PdfError, Rotation};
use pdf_render::PopplerDocument;
use pdf_write::{save_encrypted, save_with_edits, Edits, Encryption, Permissions};

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name)
}

fn temp_target(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("openpdfreader-encrypt-test-{name}.pdf"))
}

fn qpdf_available() -> bool {
    Command::new("qpdf")
        .arg("--version")
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
}

fn password(user: &str, owner: &str) -> Encryption {
    Encryption {
        user_password: user.to_owned(),
        owner_password: owner.to_owned(),
        permissions: Permissions::default(),
    }
}

/// The permission bits qpdf reports for `path`, read with the owner
/// password (which reveals the full encryption dictionary).
fn show_encryption(path: &Path, owner: &str) -> String {
    let output = Command::new("qpdf")
        .arg("--show-encryption")
        .arg(format!("--password={owner}"))
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn encrypted_copy_opens_only_with_the_password() {
    if !qpdf_available() {
        eprintln!("skipping: qpdf not installed");
        return;
    }
    let target = temp_target("basic");
    let _ = std::fs::remove_file(&target);

    save_encrypted(
        &corpus("text.pdf"),
        &target,
        &Edits::default(),
        &password("secret", "secret"),
    )
    .unwrap();
    assert!(target.exists());

    // Wrong / missing password is refused; the right one opens it fully.
    assert!(matches!(
        PopplerDocument::open(&target),
        Err(PdfError::PasswordRequired)
    ));
    let document = PopplerDocument::open_with_password(&target, "secret").unwrap();
    assert_eq!(document.page_count(), 2);
    assert_eq!(document.find_text(0, "world").unwrap().len(), 1);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn pending_edits_survive_encryption() {
    if !qpdf_available() {
        eprintln!("skipping: qpdf not installed");
        return;
    }
    let target = temp_target("edited");
    let _ = std::fs::remove_file(&target);

    // Rotate page 0 a quarter turn, then encrypt: the encrypted copy must
    // carry the rotation (200x100 → 100x200).
    let edits = Edits {
        rotations: vec![PageRotation {
            page: 0,
            rotation: Rotation::R90,
        }],
        ..Edits::default()
    };
    save_encrypted(&corpus("text.pdf"), &target, &edits, &password("pw", "pw")).unwrap();

    let document = PopplerDocument::open_with_password(&target, "pw").unwrap();
    assert_eq!(document.page_size(0).unwrap(), (100.0, 200.0));

    std::fs::remove_file(target).unwrap();
}

#[test]
fn restrictions_are_written_into_the_encryption_dictionary() {
    if !qpdf_available() {
        eprintln!("skipping: qpdf not installed");
        return;
    }
    let target = temp_target("restricted");
    let _ = std::fs::remove_file(&target);

    // Open password "open", distinct owner "owner"; deny print + copy.
    let encryption = Encryption {
        user_password: "open".to_owned(),
        owner_password: "owner".to_owned(),
        permissions: Permissions {
            print: false,
            copy: false,
            modify: true,
            annotate: true,
        },
    };
    save_encrypted(&corpus("text.pdf"), &target, &Edits::default(), &encryption).unwrap();

    // The restrictions land in the encryption dictionary…
    let shown = show_encryption(&target, "owner");
    assert!(shown.contains("print high resolution: not allowed"), "{shown}");
    assert!(shown.contains("extract for any purpose: not allowed"), "{shown}");
    // …while what we left alone stays allowed.
    assert!(shown.contains("modify annotations: allowed"), "{shown}");

    // It still opens with the user password and renders.
    let document = PopplerDocument::open_with_password(&target, "open").unwrap();
    assert_eq!(document.page_count(), 2);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn an_encrypted_source_can_be_edited_and_re_encrypted() {
    if !qpdf_available() {
        eprintln!("skipping: qpdf not installed");
        return;
    }
    // encrypted.pdf: text.pdf AES-256, user password "secret".
    let plain = temp_target("reenc-plain");
    let reencrypted = temp_target("reenc-out");
    let _ = std::fs::remove_file(&plain);
    let _ = std::fs::remove_file(&reencrypted);

    // 1. Save As on an *encrypted* source (source_password set): lopdf can
    //    only parse it because it is decrypted first. The output is plain.
    let edits = Edits {
        source_password: Some("secret".to_owned()),
        ..Edits::default()
    };
    save_with_edits(&corpus("encrypted.pdf"), &plain, &edits).unwrap();
    let opened = PopplerDocument::open(&plain).unwrap(); // no password needed
    assert_eq!(opened.page_count(), 2);
    assert_eq!(opened.find_text(0, "world").unwrap().len(), 1);

    // 2. Re-encrypt the encrypted source with a *new* password in one call.
    save_encrypted(
        &corpus("encrypted.pdf"),
        &reencrypted,
        &Edits {
            source_password: Some("secret".to_owned()),
            ..Edits::default()
        },
        &password("fresh", "fresh"),
    )
    .unwrap();
    assert!(matches!(
        PopplerDocument::open(&reencrypted),
        Err(PdfError::PasswordRequired)
    ));
    assert!(PopplerDocument::open_with_password(&reencrypted, "fresh").is_ok());
    // The old password no longer opens it.
    assert!(matches!(
        PopplerDocument::open_with_password(&reencrypted, "secret"),
        Err(PdfError::PasswordRequired)
    ));

    std::fs::remove_file(plain).unwrap();
    std::fs::remove_file(reencrypted).unwrap();
}

#[test]
fn a_missing_source_fails_and_leaves_no_target() {
    if !qpdf_available() {
        return;
    }
    let target = temp_target("missing");
    let _ = std::fs::remove_file(&target);

    // lopdf cannot load a nonexistent source; encryption never runs.
    let result = save_encrypted(
        Path::new("/nonexistent/openpdfreader-source.pdf"),
        &target,
        &Edits::default(),
        &password("pw", "pw"),
    );
    assert!(result.is_err());
    assert!(!target.exists());
}
