//! The protection of a document: reading a protected one, keeping its
//! protection when it is saved, and protecting a copy. Delegated to `qpdf`.
//!
//! Poppler and lopdf do not encrypt; qpdf does (this is the "delegate write
//! operations to another tool" half of the two-engine architecture). We
//! invoke the `qpdf` binary rather than linking libqpdf: no `unsafe`, no
//! FFI, and the same tool the corpus generator already uses. Passwords are
//! fed to qpdf through its `@-` argument file on **stdin**, so they never
//! appear in the process list or on disk.
//!
//! No copy without protection reaches the disk: what qpdf decrypts comes back
//! through a pipe, and what it is given to encrypt is a [`Scratch`].

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use lopdf::{Document, LoadOptions};

use crate::content_stream::MAX_STREAM_BYTES;
use crate::scratch::{Replacement, Scratch};
use crate::{edited, written, Edits, WriteError};

/// qpdf `--bits` value for AES-256 (the strongest qpdf offers).
const KEY_BITS: &str = "256";

/// Password protection settings for an encrypted copy.
#[derive(Clone, Default)]
pub struct Encryption {
    /// Opens the document (empty = openable without a password).
    pub user_password: String,
    /// Grants owner rights (changing permissions, removing encryption).
    /// Must differ from the user password for restrictions to be enforced
    /// (a viewer holding the owner password ignores permissions).
    pub owner_password: String,
    /// What a recipient opening with the *user* password may do.
    pub permissions: Permissions,
}

/// Per-document permission flags — each `true` means *allowed* (the PDF
/// default). Enforced only on an encrypted document whose owner password
/// the recipient does not have.
#[derive(Debug, Clone, Copy)]
pub struct Permissions {
    /// Printing the document.
    pub print: bool,
    /// Copying/extracting text and graphics.
    pub copy: bool,
    /// Modifying the document's contents.
    pub modify: bool,
    /// Adding comments/annotations, and with it filling forms.
    pub annotate: bool,
    /// Filling forms, for when `annotate` is not allowed.
    pub fill_forms: bool,
}

impl Default for Permissions {
    /// Everything allowed — a plain encrypted copy restricts nothing.
    fn default() -> Self {
        Self {
            print: true,
            copy: true,
            modify: true,
            annotate: true,
            fill_forms: true,
        }
    }
}

impl Permissions {
    /// Whether any capability is restricted (an owner password is then
    /// needed to make the restriction meaningful).
    pub fn any_restricted(&self) -> bool {
        !(self.print && self.copy && self.modify && self.annotate)
    }
}

/// Writes an AES-256 encrypted copy of `source` (with `edits` applied) to
/// `target`. `source` is untouched; on any failure `target` is not created.
/// Requires the `qpdf` binary on `PATH`.
pub fn save_encrypted(
    source: &Path,
    target: &Path,
    edits: &Edits,
    encryption: &Encryption,
) -> Result<(), WriteError> {
    for password in [&encryption.user_password, &encryption.owner_password] {
        in_one_line(password)?;
    }
    let plain = scratch(&written(&mut edited(source, edits)?)?)?;
    let replacement = Replacement::new(target).map_err(not_saved)?;
    run_qpdf(&build_encrypt_args(plain.path(), replacement.path(), encryption))?;
    finish(replacement)
}

/// How the copy of a protected document is protected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Keep {
    /// Exactly as the document: same passwords, permissions and encryption.
    #[default]
    Everything,
    /// Same passwords and permissions; the encryption may be a better one.
    Passwords,
    /// Not at all.
    Nothing,
}

/// The protection of a document, as far as it matters to its copies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Protection {
    /// With an encryption that can be broken nowadays (RC4, or the first
    /// version of the one with AES-256).
    pub weak: bool,
    /// Of the first kind, which has only four permissions: rotating pages goes
    /// with changing, and filling forms with commenting.
    pub four_permissions: bool,
    /// The password given is the one of the permissions.
    pub owner: bool,
}

/// The protection of `source`, `None` if it has none. A document that opens
/// without a password can have one too, that forbids to print or to copy.
pub fn protection(source: &Path, password: Option<&str>) -> Result<Option<Protection>, WriteError> {
    if !std::fs::File::open(source).and_then(|file| mentions(file, b"/Encrypt")).map_err(not_read)? {
        return Ok(None);
    }
    let told = told_encryption(source, password.unwrap_or_default())?;
    if told.contains("File is not encrypted") {
        return Ok(None);
    }
    let aes = told.lines().any(|line| line.starts_with("stream encryption method: AES"));
    let revision = |number: &str| told.lines().any(|line| line.strip_prefix("R = ") == Some(number));
    Ok(Some(Protection {
        weak: !aes || revision("5"),
        four_permissions: revision("2"),
        owner: told.contains("Supplied password is owner password"),
    }))
}

/// Whether `source` has digital signatures, without checking them.
pub fn is_signed(source: &Path) -> bool {
    std::fs::File::open(source).and_then(|file| mentions(file, b"/ByteRange")).unwrap_or(false)
}

/// Whether `word`, which starts with `/`, is anywhere in `file`. The names that
/// tell of encryption and of signatures are never compressed.
fn mentions(mut file: impl Read, word: &[u8]) -> std::io::Result<bool> {
    let mut block = vec![0; 1 << 20];
    let mut kept = 0;
    loop {
        let read = file.read(&mut block[kept..])?;
        if read == 0 {
            return Ok(false);
        }
        let there = &block[..kept + read];
        let mut from = 0;
        while let Some(at) = there[from..].iter().position(|&byte| byte == b'/') {
            if there[from + at..].starts_with(word) {
                return Ok(true);
            }
            from += at + 1;
        }
        // It may be cut by the end of the block.
        let end = there.len();
        kept = end.min(word.len() - 1);
        block.copy_within(end - kept..end, 0);
    }
}

/// Writes a copy of `source` with `edits` made, as protected as it is, and says
/// how that is. Without knowing the other password: what tells whether a
/// password is right is copied from `source`.
pub fn save_keeping_protection(
    source: &Path,
    target: &Path,
    edits: &Edits,
    keep: Keep,
) -> Result<(), WriteError> {
    let password = edits.source_password.as_deref();
    if keep == Keep::Nothing || protection(source, password)?.is_none() {
        return crate::save_with_edits(source, target, edits);
    }
    let password = password.unwrap_or_default();
    let plain = scratch(&written(&mut edited(source, edits)?)?)?;
    let replacement = Replacement::new(target).map_err(not_saved)?;
    run_qpdf(&[
        format!("--copy-encryption={}", source.to_string_lossy()),
        format!("--encryption-file-password={password}"),
        "--".to_owned(),
        plain.path().to_string_lossy().into_owned(),
        replacement.path().to_string_lossy().into_owned(),
    ])?;

    let (before, after) = (told_encryption(source, password)?, told_encryption(replacement.path(), password)?);
    if before != after {
        let rest = |told: &str| -> Vec<String> {
            told.lines().filter(|line| !line.contains("encryption method:")).map(str::to_owned).collect()
        };
        let only_method = rest(&before) == rest(&after);
        if !only_method || keep == Keep::Everything {
            return Err(WriteError::ProtectionNotKept { only_method });
        }
    }
    finish(replacement)
}

/// What qpdf tells of the encryption of `path`.
fn told_encryption(path: &Path, password: &str) -> Result<String, WriteError> {
    in_one_line(password)?;
    let told = run_qpdf(&[
        "--show-encryption".to_owned(),
        format!("--password={password}"),
        "--".to_owned(),
        path.to_string_lossy().into_owned(),
    ])?;
    Ok(String::from_utf8_lossy(&told).into_owned())
}

fn scratch(bytes: &[u8]) -> Result<Scratch, WriteError> {
    let scratch = Scratch::new().map_err(not_saved)?;
    scratch.write(bytes).map_err(not_saved)?;
    Ok(scratch)
}

fn not_saved(error: std::io::Error) -> WriteError {
    WriteError::Save(error.to_string())
}

fn not_read(error: std::io::Error) -> WriteError {
    WriteError::Load(error.to_string())
}

/// A newline would split a password across two arguments of qpdf.
fn in_one_line(password: &str) -> Result<(), WriteError> {
    if password.contains(['\n', '\r']) {
        return Err(WriteError::Encrypt("passwords must not contain newlines".to_owned()));
    }
    Ok(())
}

/// Puts what qpdf wrote in its place.
fn finish(replacement: Replacement) -> Result<(), WriteError> {
    // qpdf reported success, but guard against an empty output.
    if std::fs::metadata(replacement.path()).map_or(0, |metadata| metadata.len()) == 0 {
        return Err(WriteError::Encrypt("qpdf produced no output file".to_owned()));
    }
    replacement.finish().map_err(not_saved)
}

/// Makes annotations and filled fields part of the pages of `copy`, those meant
/// to be printed; the others go away.
///
/// For a copy on its way to the printer. The printing filters of the system
/// would do it themselves, and some versions leave part of it out (seen with
/// libcupsfilters 2.2.1).
pub fn flatten_for_printing(copy: Scratch) -> Result<Scratch, WriteError> {
    if !draws_annotations(copy.path())? {
        return Ok(copy);
    }
    let flat = Scratch::new().map_err(not_saved)?;
    run_qpdf(&[
        "--generate-appearances".to_owned(),
        "--flatten-annotations=print".to_owned(),
        copy.path().to_string_lossy().into_owned(),
        flat.path().to_string_lossy().into_owned(),
    ])
    .map_err(|error| match error {
        WriteError::Encrypt(why) => WriteError::Malformed(why),
        other => other,
    })?;
    Ok(flat)
}

/// Whether some page has an annotation, or a field, that a printer would draw:
/// links and pop-ups are not. Without any there is nothing to flatten.
fn draws_annotations(path: &Path) -> Result<bool, WriteError> {
    let document = Document::load(path).map_err(|error| WriteError::Load(error.to_string()))?;
    let drawn = |object: &lopdf::Object| {
        let subtype = crate::forms::deref(&document, object)
            .and_then(|annotation| annotation.as_dict().ok())
            .and_then(|annotation| annotation.get(b"Subtype").ok())
            .and_then(|subtype| subtype.as_name().ok());
        !matches!(subtype, Some(b"Link" | b"Popup"))
    };
    Ok(document.get_pages().into_values().any(|page| {
        document
            .get_dictionary(page)
            .ok()
            .and_then(|page| page.get(b"Annots").ok())
            .and_then(|annotations| crate::forms::deref_array(&document, annotations))
            .is_some_and(|annotations| annotations.iter().any(drawn))
    }))
}

/// Reads `source` for lopdf, which cannot parse most encrypted files: qpdf
/// decrypts it first, in memory. `password` is the one it was opened with.
pub(crate) fn load(source: &Path, password: Option<&str>) -> Result<Document, WriteError> {
    let bytes = std::fs::read(source).map_err(not_read)?;
    load_bytes(source, &bytes, password)
}

pub(crate) fn load_bytes(source: &Path, bytes: &[u8], password: Option<&str>) -> Result<Document, WriteError> {
    let options = || LoadOptions::with_max_decompressed_size(MAX_STREAM_BYTES);
    let parse = |bytes: &[u8]| {
        if has_impossible_index(bytes) {
            return Err(WriteError::Load("the index of the file is damaged".into()));
        }
        Document::load_mem_with_options(bytes, options()).map_err(|error| WriteError::Load(error.to_string()))
    };
    if !mentions(bytes, b"/Encrypt").map_err(not_read)? {
        return parse(bytes);
    }
    let known = password.unwrap_or_default();
    in_one_line(known)?;
    let decrypted = run_qpdf(&[
        "--decrypt".to_owned(),
        format!("--password={known}"),
        "--".to_owned(),
        source.to_string_lossy().into_owned(),
        "-".to_owned(),
    ]);
    match decrypted {
        Ok(decrypted) => parse(&decrypted),
        // Without a password, lopdf can.
        Err(WriteError::NoQpdf) if password.is_none() => parse(bytes),
        Err(error) => Err(error),
    }
}

/// Whether an index of the file (a cross-reference stream) says that its numbers
/// have more than the eight bytes they can have. lopdf would ask for that much
/// memory, and the program would end there.
fn has_impossible_index(bytes: &[u8]) -> bool {
    let find = |from: &[u8], word: &[u8]| from.windows(word.len()).position(|window| window == word);
    let mut from = 0;
    while let Some(at) = find(&bytes[from..], b"/XRef").map(|at| from + at) {
        // The dictionary it is in.
        let start = from + bytes[from..at].windows(3).rposition(|window| window == b"obj").unwrap_or(0);
        let end = find(&bytes[at..], b"stream").map_or(bytes.len(), |end| at + end);
        let dictionary = &bytes[start..end];
        from = end;
        let Some(widths) = dictionary
            .windows(2)
            .enumerate()
            .filter(|(_, window)| window == b"/W")
            .map(|(at, _)| dictionary[at + 2..].trim_ascii_start())
            .find_map(|rest| rest.strip_prefix(b"["))
        else {
            continue;
        };
        let end = widths.iter().position(|&byte| byte == b']').unwrap_or(widths.len());
        let mut numbers = widths[..end].split(u8::is_ascii_whitespace).filter(|number| !number.is_empty());
        if numbers.any(|number| !matches!(number, [b'0'..=b'8'])) {
            return true;
        }
    }
    false
}

/// The qpdf arguments (one per line, for `@-`) to encrypt `input` into
/// `output` with AES-256.
fn build_encrypt_args(input: &Path, output: &Path, encryption: &Encryption) -> Vec<String> {
    let mut args = vec![
        "--encrypt".to_owned(),
        format!("--user-password={}", encryption.user_password),
        format!("--owner-password={}", encryption.owner_password),
        format!("--bits={KEY_BITS}"),
    ];
    // qpdf refuses an empty or equal-to-user owner password unless told the
    // weaker protection is intended — our single-password model is exactly
    // that (a known simplification; distinct owner passwords come with the
    // permissions task).
    if encryption.owner_password.is_empty()
        || encryption.owner_password == encryption.user_password
    {
        args.push("--allow-insecure".to_owned());
    }
    // Restrictions: qpdf leaves everything allowed unless told otherwise,
    // so only the denied capabilities need a flag. These bite only when the
    // owner password differs from the user's (the app enforces that).
    let permissions = &encryption.permissions;
    if !permissions.print {
        args.push("--print=none".to_owned());
    }
    if !permissions.copy {
        args.push("--extract=n".to_owned());
    }
    if !permissions.modify {
        // Not `--modify=none`, which forbids annotations and forms as well.
        args.push("--modify-other=n".to_owned());
        args.push("--assemble=n".to_owned());
    }
    if !permissions.annotate {
        args.push("--annotate=n".to_owned());
        if !permissions.fill_forms {
            args.push("--form=n".to_owned());
        }
    }
    args.push("--".to_owned());
    args.push(input.to_string_lossy().into_owned());
    args.push(output.to_string_lossy().into_owned());
    args
}

/// Runs `qpdf @-`, feeding the arguments (one per line) through stdin so
/// passwords never appear in the process list. Returns what it prints; fails if
/// qpdf does.
fn run_qpdf(arg_lines: &[String]) -> Result<Vec<u8>, WriteError> {
    let mut child = Command::new("qpdf")
        .arg("@-") // read the arguments (below) from stdin
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => WriteError::NoQpdf,
            _ => WriteError::Encrypt(format!("could not run qpdf: {error}")),
        })?;

    // Feed the arguments through stdin, then close it so qpdf sees EOF.
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| WriteError::Encrypt("qpdf stdin unavailable".to_owned()))?;
    let payload: String = arg_lines.iter().map(|arg| format!("{arg}\n")).collect();
    let write = stdin.write_all(payload.as_bytes());
    drop(stdin);
    write.map_err(|error| WriteError::Encrypt(error.to_string()))?;

    let output = child
        .wait_with_output()
        .map_err(|error| WriteError::Encrypt(error.to_string()))?;
    // 3: done, with warnings about flaws of the document.
    if !output.status.success() && output.status.code() != Some(3) {
        return Err(WriteError::Encrypt(qpdf_error(&String::from_utf8_lossy(
            &output.stderr,
        ))));
    }
    Ok(output.stdout)
}

/// Trims qpdf's stderr to a single user-facing line.
fn qpdf_error(stderr: &str) -> String {
    stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("qpdf failed")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(user: &str, owner: &str) -> Encryption {
        Encryption {
            user_password: user.to_owned(),
            owner_password: owner.to_owned(),
            permissions: Permissions::default(),
        }
    }

    #[test]
    fn build_args_lays_out_one_argument_per_line() {
        let args =
            build_encrypt_args(Path::new("/in.pdf"), Path::new("/out.pdf"), &plain("open", "master"));
        assert_eq!(
            args,
            [
                "--encrypt",
                "--user-password=open",
                "--owner-password=master",
                "--bits=256",
                "--",
                "/in.pdf",
                "/out.pdf",
            ]
        );
    }

    #[test]
    fn equal_or_empty_owner_password_opts_into_allow_insecure() {
        assert!(build_encrypt_args(Path::new("i"), Path::new("o"), &plain("pw", "pw"))
            .iter()
            .any(|arg| arg == "--allow-insecure"));

        assert!(build_encrypt_args(Path::new("i"), Path::new("o"), &plain("pw", ""))
            .iter()
            .any(|arg| arg == "--allow-insecure"));
    }

    #[test]
    fn restricted_permissions_add_only_their_deny_flags() {
        // All allowed → no permission flags at all.
        assert!(build_encrypt_args(Path::new("i"), Path::new("o"), &plain("u", "owner"))
            .iter()
            .all(|arg| !arg.starts_with("--print") && !arg.starts_with("--extract")));

        // Deny printing and copying only: exactly those two flags appear.
        let restricted = Encryption {
            permissions: Permissions {
                print: false,
                copy: false,
                ..Permissions::default()
            },
            ..plain("u", "owner")
        };
        let args = build_encrypt_args(Path::new("i"), Path::new("o"), &restricted);
        assert!(args.iter().any(|arg| arg == "--print=none"));
        assert!(args.iter().any(|arg| arg == "--extract=n"));
        for flag in ["--modify", "--assemble", "--annotate", "--form"] {
            assert!(!args.iter().any(|arg| arg.starts_with(flag)), "{flag}");
        }
    }

    #[test]
    fn a_name_is_found_even_across_two_blocks() {
        for before in [0, 5, (1 << 20) - 4, 1 << 20, 3 << 20] {
            let mut bytes = vec![b'x'; before];
            bytes.extend_from_slice(b"//Encrypt 5 0 R");
            assert!(mentions(bytes.as_slice(), b"/Encrypt").unwrap(), "{before}");
            assert!(!mentions(&bytes[..before + 8], b"/Encrypt").unwrap(), "{before}");
        }
    }

    #[test]
    fn an_index_that_asks_for_all_the_memory_is_refused() {
        let index = |widths: &str| format!("9 0 obj <</Type /XRef /Size 3 /W {widths} /Root 1 0 R>> stream");
        for fine in ["[1 2 1]", "[ 1 8 0 ]"] {
            assert!(!has_impossible_index(index(fine).as_bytes()), "{fine}");
        }
        for bad in ["[1 4294967295 1]", "[1 2 9]", "[1 -1 1]", "[1 2"] {
            let file = format!("{} {}", index("[1 2 1]"), index(bad));
            assert!(has_impossible_index(file.as_bytes()), "{bad}");
        }
        // The widths of a font are written with the same name.
        assert!(!has_impossible_index(b"5 0 obj <</Type/Font/W [1 [500 600]]>> endobj"));
    }

    #[test]
    fn newline_in_a_password_is_rejected_without_running_qpdf() {
        let target = std::env::temp_dir().join("openpdfreader-encrypt-newline.pdf");
        let _ = std::fs::remove_file(&target);
        let encryption = plain("a\nb", "");
        let result = save_encrypted(
            Path::new("/nonexistent/source.pdf"),
            &target,
            &Edits::default(),
            &encryption,
        );
        assert!(matches!(result, Err(WriteError::Encrypt(_))));
        assert!(!target.exists());
    }
}
