//! Checking a signature asks nothing over the Internet. Alone in its file: the
//! home folder, where NSS finds whom to trust, belongs to the whole process.

use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use pdf_core::{CertificateStatus, PdfDocument, SignatureStatus};
use pdf_render::PopplerDocument;
use poppler::SignatureValidationFlags as Flags;

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus").join(name)
}

/// The signature of signed_online.pdf, checked by Poppler with these flags.
fn check(flags: Flags) -> poppler::CertificateStatus {
    let uri = glib::filename_to_uri(corpus("signed_online.pdf").canonicalize().unwrap(), None).unwrap();
    let document = poppler::Document::from_file(&uri, None).unwrap();
    // The first field of the first page, as Poppler numbers them.
    let field = document.form_field(1 << 16).unwrap();
    field.signature_validate_sync(flags, gio::Cancellable::NONE).unwrap().certificate_status()
}

/// How many have connected until now. They are counted in order, so once a
/// connection of our own is, all the ones before it are too, however busy the
/// computer is.
fn connections(counted: &AtomicUsize, own: &mut usize) -> usize {
    let before = counted.load(Ordering::SeqCst);
    let mut stream = TcpStream::connect("127.0.0.1:47811").unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    // It is hung up on after being counted.
    let _ = std::io::Read::read(&mut stream, &mut [0]);
    *own += 1;
    let now = counted.load(Ordering::SeqCst);
    assert!(now > before, "ours was not counted");
    now - *own
}

#[test]
fn a_certificate_that_says_where_to_ask_is_not_asked_about() {
    let home = corpus("trusting-home");
    std::env::set_var("HOME", &home);
    std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    // Where its certificate says that OCSP, the CRL and its issuer are.
    let server = TcpListener::bind("127.0.0.1:47811").unwrap();
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    std::thread::spawn(move || {
        for connection in server.incoming() {
            count.fetch_add(1, Ordering::SeqCst);
            drop(connection);
        }
    });

    let signature = PopplerDocument::open(&corpus("signed_online.pdf")).unwrap().signatures().remove(0);
    // Trusted: it went as far as asking would have been next.
    assert_eq!(signature.signature_status, SignatureStatus::Valid);
    assert_eq!(signature.certificate_status, CertificateStatus::Trusted);
    let mut own = 0;
    assert_eq!(connections(&asked, &mut own), 0);

    // And this test would have seen it. In a process of its own, since Poppler may
    // say "not checked" of a signer it has already seen (see CLAUDE.md).
    let control = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "with_ocsp_allowed", "--ignored", "--nocapture"])
        .output()
        .unwrap();
    let told = String::from_utf8_lossy(&control.stdout);
    assert!(control.status.success() && told.contains("1 passed"), "{told}");
    assert_ne!(connections(&asked, &mut own), 0, "with OCSP allowed, the server is asked: {told}");
}

#[test]
#[ignore = "run by the other one, which listens"]
fn with_ocsp_allowed() {
    println!("{:?}", check(Flags::VALIDATE_CERTIFICATE));
}
