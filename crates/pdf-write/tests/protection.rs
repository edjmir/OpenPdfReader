//! A protected document keeps its protection when it is saved, whichever of
//! its passwords it was opened with. The saved file is looked at with qpdf and,
//! if it is installed, with MuPDF: neither has anything to do with Poppler.

use std::path::{Path, PathBuf};
use std::process::Command;

use pdf_core::{PdfDocument, TextEdit};
use pdf_render::PopplerDocument;
use pdf_write::{is_signed, list_fields, protection, save_keeping_protection, save_with_edits, Edits, Keep, WriteError};

const OPEN: &str = "abrir ñ";
const OWNER: &str = "dueño";

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus").join(name)
}

/// A folder of its own for each test.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("openpdfreader-protection-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn qpdf(arguments: &[&str]) -> (bool, Vec<u8>) {
    let output = Command::new("qpdf").args(arguments).output().expect("qpdf is installed");
    (output.status.success(), output.stdout)
}

/// Protects `source` as told by `how`, the arguments that come after the
/// passwords in qpdf.
fn protect(source: &Path, target: &Path, user: &str, owner: &str, how: &[&str]) {
    let mut arguments = vec!["--allow-weak-crypto", "--encrypt", user, owner];
    arguments.extend(how);
    arguments.extend(["--", source.to_str().unwrap(), target.to_str().unwrap()]);
    assert!(qpdf(&arguments).0, "{how:?}");
}

/// What the file says of its protection, with the bytes that tell whether a
/// password is right.
fn dictionary(path: &Path, password: &str) -> String {
    let path = path.to_str().unwrap();
    let password = format!("--password={password}");
    let told = String::from_utf8_lossy(&qpdf(&["--show-encryption", &password, path]).1).into_owned();
    // (Encryption dictionaries are never encrypted nor compressed.)
    let bytes = std::fs::read(path).unwrap();
    let at = bytes.windows(17).position(|part| part == b"/Filter /Standard").unwrap();
    let start = bytes[..at].windows(4).rposition(|part| part == b" obj").unwrap();
    let end = at + bytes[at..].windows(6).position(|part| part == b"endobj").unwrap();
    told + &String::from_utf8_lossy(&bytes[start..end])
}

/// The text of the first page as MuPDF reads it: `None` if it cannot open it.
fn mupdf(path: &Path, password: &str) -> Option<String> {
    let output = Command::new("mutool").args(["draw", "-q", "-F", "txt", "-p", password]).arg(path).arg("1").output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    output.status.success().then_some(text).filter(|text| !text.trim().is_empty())
}

fn has_mupdf() -> bool {
    Command::new("mutool").arg("-v").output().is_ok()
}

fn hello_to_goodbye(password: Option<&str>) -> Edits {
    Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "Hello world".to_owned(),
            replacement: "Hello lord".to_owned(),
            ..TextEdit::default()
        }],
        source_password: password.map(str::to_owned),
        ..Edits::default()
    }
}

#[test]
fn every_protection_is_kept_with_either_password() {
    let folder = Folder::new("kept");
    let limits = ["--print=none", "--modify=none"];
    let kinds: [(&str, &[&str], bool); 6] = [
        ("rc4-40", &["40"], true),
        ("rc4-128", &["128", "--print=low", "--extract=n"], true),
        ("aes-128", &["128", "--use-aes=y"], false),
        ("aes-128-open-metadata", &["128", "--use-aes=y", "--cleartext-metadata"], false),
        ("aes-256-first", &["256", "--force-R5"], true),
        ("aes-256", &["256", "--extract=n", "--annotate=n"], false),
    ];
    for (name, how, weak) in kinds {
        let how: Vec<&str> = if how[0] == "40" { how.to_vec() } else { how.iter().chain(&limits).copied().collect() };
        // With a password to open, only with that of the permissions, and with
        // the same for both.
        for (passwords, user, owner) in [("both", OPEN, OWNER), ("limits", "", OWNER), ("one", OPEN, OPEN)] {
            for known in [user, owner] {
                let source = folder.file("source.pdf");
                protect(&corpus("text.pdf"), &source, user, owner, &how);
                let before = dictionary(&source, owner);
                let case = format!("{name}, {passwords}, opened with {known:?}");
                let password = Some(known).filter(|known| !known.is_empty());
                let told = protection(&source, password).unwrap().unwrap_or_else(|| panic!("{case}"));
                assert_eq!(told.weak, weak, "{case}");

                let target = folder.file("target.pdf");
                save_keeping_protection(&source, &target, &hello_to_goodbye(password), Keep::Everything).unwrap();
                assert_eq!(dictionary(&target, owner), before, "{case}");
                assert_eq!(folder.names(), ["source.pdf", "target.pdf"], "{case}");

                let opened = |password: &str| qpdf(&["--check", &format!("--password={password}"), target.to_str().unwrap()]).0;
                assert!(opened(user) && opened(owner), "{case}");
                assert_eq!(opened("otra") || opened(""), user.is_empty(), "{case}");
                if has_mupdf() {
                    for password in [user, owner] {
                        assert!(mupdf(&target, password).is_some_and(|text| text.contains("Hello lord")), "{case}");
                    }
                    assert_eq!(mupdf(&target, "otra").is_some(), user.is_empty(), "{case}");
                }
                // And saved again, from what was saved.
                let twice = Edits { source_password: password.map(str::to_owned), ..Edits::default() };
                save_keeping_protection(&target, &target, &twice, Keep::Everything).unwrap();
                assert_eq!(dictionary(&target, owner), before, "{case}");
                std::fs::remove_file(&target).unwrap();
            }
        }
    }
}

#[test]
fn an_encryption_that_cannot_be_written_is_not_changed_in_silence() {
    let folder = Folder::new("other-method");
    let (source, target) = (folder.file("source.pdf"), folder.file("target.pdf"));
    // RC4 in the way of the newer versions: qpdf reads it but writes AES.
    protect(&corpus("text.pdf"), &source, OPEN, OWNER, &["128", "--force-V4", "--print=none"]);
    let edits = hello_to_goodbye(Some(OPEN));
    std::fs::write(&target, "before").unwrap();
    let refused = save_keeping_protection(&source, &target, &edits, Keep::Everything);
    assert!(matches!(refused, Err(WriteError::ProtectionNotKept { only_method: true })), "{refused:?}");
    assert_eq!(std::fs::read(&target).unwrap(), b"before");
    assert_eq!(folder.names(), ["source.pdf", "target.pdf"]);

    save_keeping_protection(&source, &target, &edits, Keep::Passwords).unwrap();
    let told = dictionary(&target, OWNER);
    assert!(told.contains("AESv2") && told.contains("print low resolution: not allowed"), "{told}");
    assert!(PopplerDocument::open_with_password(&target, OPEN).is_ok() && PopplerDocument::open(&target).is_err());

    save_keeping_protection(&source, &target, &edits, Keep::Nothing).unwrap();
    assert_eq!(PopplerDocument::open(&target).unwrap().find_text(0, "Hello lord").unwrap().len(), 1);
    assert_eq!(protection(&target, None).unwrap(), None);
}

#[test]
fn a_failure_leaves_no_copy_behind() {
    let folder = Folder::new("failure");
    let source = folder.file("source.pdf");
    protect(&corpus("text.pdf"), &source, OPEN, OWNER, &["256"]);
    let mut lost = hello_to_goodbye(Some(OPEN));
    lost.text_edits[0].original = "Not there".to_owned();
    for edits in [&hello_to_goodbye(Some("otra")), &hello_to_goodbye(None), &lost] {
        assert!(save_keeping_protection(&source, &folder.file("target.pdf"), edits, Keep::Everything).is_err());
        assert_eq!(folder.names(), ["source.pdf"]);
    }
    // Reading writes nothing beside the document either.
    assert!(list_fields(&source, Some(OWNER)).unwrap().is_empty());
    assert_eq!(folder.names(), ["source.pdf"]);
}

#[test]
fn a_document_to_append_that_needs_a_password_is_named() {
    let folder = Folder::new("append");
    let (locked, limited) = (folder.file("locked.pdf"), folder.file("limited.pdf"));
    protect(&corpus("text.pdf"), &locked, OPEN, OWNER, &["256"]);
    protect(&corpus("text.pdf"), &limited, "", OWNER, &["256", "--extract=n"]);
    let target = folder.file("target.pdf");
    let with = |file: &Path| Edits { merge_with: vec![file.to_path_buf()], ..Edits::default() };
    let refused = save_with_edits(&corpus("minimal.pdf"), &target, &with(&locked));
    assert!(matches!(&refused, Err(WriteError::Locked(path)) if *path == locked), "{refused:?}");
    save_with_edits(&corpus("minimal.pdf"), &target, &with(&limited)).unwrap();
    assert!(PopplerDocument::open(&target).unwrap().find_text(1, "Hello").is_ok_and(|found| !found.is_empty()));
}

#[test]
fn what_is_signed_or_protected_is_told_without_opening_it() {
    assert!(is_signed(&corpus("signed.pdf")) && !is_signed(&corpus("text.pdf")));
    assert_eq!(protection(&corpus("text.pdf"), None).unwrap(), None);
    assert!(protection(&corpus("encrypted.pdf"), Some("secret")).unwrap().is_some_and(|told| !told.weak));
}
