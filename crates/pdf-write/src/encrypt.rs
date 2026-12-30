//! AES-256 encryption of a saved copy, delegated to the `qpdf` CLI.
//!
//! Poppler and lopdf do not encrypt; qpdf does (this is the "delegate write
//! operations to another tool" half of the two-engine architecture). We
//! invoke the `qpdf` binary rather than linking libqpdf: no `unsafe`, no
//! FFI, and the same tool the corpus generator already uses. Passwords are
//! fed to qpdf through its `@-` argument file on **stdin**, so they never
//! appear in the process list or on disk.
//!
//! The pipeline mirrors the rest of the crate: apply the pending edits to a
//! plain staging file (via [`crate::save_with_edits`], lopdf), encrypt that
//! into a sibling temp file, verify, then atomically rename onto the target.
//! The source is never modified.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::{save_with_edits, temp_path, Edits, WriteError};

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
#[derive(Clone, Copy)]
pub struct Permissions {
    /// Printing the document.
    pub print: bool,
    /// Copying/extracting text and graphics.
    pub copy: bool,
    /// Modifying the document's contents.
    pub modify: bool,
    /// Adding comments/annotations and filling forms.
    pub annotate: bool,
}

impl Default for Permissions {
    /// Everything allowed — a plain encrypted copy restricts nothing.
    fn default() -> Self {
        Self {
            print: true,
            copy: true,
            modify: true,
            annotate: true,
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
    // A newline would split a password across two qpdf arguments.
    if encryption.user_password.contains('\n') || encryption.owner_password.contains('\n') {
        return Err(WriteError::Encrypt(
            "passwords must not contain newlines".to_owned(),
        ));
    }

    // 1. Apply the edits to a plain staging file (lopdf verifies it).
    let staging = staging_path(target);
    save_with_edits(source, &staging, edits)?;

    // 2. Encrypt the staging file onto the target; always clean up staging.
    let result = encrypt_file(&staging, target, encryption);
    let _ = std::fs::remove_file(&staging);
    result
}

/// Makes annotations and filled fields part of the pages of the file at
/// `path`, those meant to be printed; the others go away.
///
/// For a copy on its way to the printer. The printing filters of the system
/// would do it themselves, and some versions leave part of it out (seen with
/// libcupsfilters 2.2.1).
pub fn flatten_for_printing(path: &Path) -> Result<(), WriteError> {
    if !draws_annotations(path)? {
        return Ok(());
    }
    let flat = temp_path(path);
    let arguments = [
        "--generate-appearances".to_owned(),
        "--flatten-annotations=print".to_owned(),
        path.to_string_lossy().into_owned(),
        flat.to_string_lossy().into_owned(),
    ];
    let done = run_qpdf(&arguments)
        .map_err(|error| match error {
            WriteError::Encrypt(why) => WriteError::Malformed(why),
            other => other,
        })
        .and_then(|()| std::fs::rename(&flat, path).map_err(|error| WriteError::Save(error.to_string())));
    if done.is_err() {
        let _ = std::fs::remove_file(&flat);
    }
    done
}

/// Whether some page has an annotation, or a field, that a printer would draw:
/// links and pop-ups are not. Without any there is nothing to flatten.
fn draws_annotations(path: &Path) -> Result<bool, WriteError> {
    let document = lopdf::Document::load(path).map_err(|error| WriteError::Load(error.to_string()))?;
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

/// A sibling of `target` for the plain (pre-encryption) intermediate. Kept
/// distinct from [`temp_path`], which names the encrypted temp.
fn staging_path(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_owned();
    name.push(".openpdfreader.staging");
    target.with_file_name(name)
}

/// Encrypts `input` into `target` via qpdf, writing to a sibling temp first
/// and renaming so a partial run never leaves a half-written target.
fn encrypt_file(input: &Path, target: &Path, encryption: &Encryption) -> Result<(), WriteError> {
    let tmp = temp_path(target);
    if let Err(error) = run_qpdf(&build_encrypt_args(input, &tmp, encryption)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }

    // qpdf reported success, but guard against an empty/absent output.
    match std::fs::metadata(&tmp) {
        Ok(meta) if meta.len() > 0 => {}
        _ => {
            let _ = std::fs::remove_file(&tmp);
            return Err(WriteError::Encrypt(
                "qpdf produced no output file".to_owned(),
            ));
        }
    }

    std::fs::rename(&tmp, target).map_err(|error| {
        let _ = std::fs::remove_file(&tmp);
        WriteError::Encrypt(error.to_string())
    })
}

/// A source file ready for lopdf: either the original, or a decrypted temp
/// copy (deleted on drop) when the source was encrypted.
pub(crate) struct SourceFile {
    path: PathBuf,
    temp: bool,
}

impl SourceFile {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SourceFile {
    fn drop(&mut self) {
        if self.temp {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Resolves `source` to a file lopdf can parse: the source itself when
/// `password` is `None`, or a qpdf-decrypted temp (sibling of `target`,
/// cleaned up on drop) when a password is given — lopdf cannot read an
/// encrypted PDF directly.
pub(crate) fn resolve_source(
    source: &Path,
    password: Option<&str>,
    target: &Path,
) -> Result<SourceFile, WriteError> {
    let Some(password) = password else {
        return Ok(SourceFile {
            path: source.to_path_buf(),
            temp: false,
        });
    };
    if password.contains('\n') {
        return Err(WriteError::Encrypt(
            "passwords must not contain newlines".to_owned(),
        ));
    }
    let tmp = decrypt_path(target);
    let args = vec![
        "--decrypt".to_owned(),
        format!("--password={password}"),
        "--".to_owned(),
        source.to_string_lossy().into_owned(),
        tmp.to_string_lossy().into_owned(),
    ];
    if let Err(error) = run_qpdf(&args) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(SourceFile {
        path: tmp,
        temp: true,
    })
}

/// A sibling of `target` for a decrypted source copy. Distinct from both
/// [`temp_path`] and [`staging_path`] so concurrent stages never collide.
fn decrypt_path(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_owned();
    name.push(".openpdfreader.decrypt");
    target.with_file_name(name)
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
        args.push("--modify=none".to_owned());
    }
    if !permissions.annotate {
        args.push("--annotate=n".to_owned());
    }
    args.push("--".to_owned());
    args.push(input.to_string_lossy().into_owned());
    args.push(output.to_string_lossy().into_owned());
    args
}

/// Runs `qpdf @-`, feeding the arguments (one per line) through stdin so
/// passwords never appear in the process list. Fails if qpdf does.
fn run_qpdf(arg_lines: &[String]) -> Result<(), WriteError> {
    let mut child = Command::new("qpdf")
        .arg("@-") // read the arguments (below) from stdin
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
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
    Ok(())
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
                modify: true,
                annotate: true,
            },
            ..plain("u", "owner")
        };
        let args = build_encrypt_args(Path::new("i"), Path::new("o"), &restricted);
        assert!(args.iter().any(|arg| arg == "--print=none"));
        assert!(args.iter().any(|arg| arg == "--extract=n"));
        assert!(!args.iter().any(|arg| arg == "--modify=none"));
        assert!(!args.iter().any(|arg| arg == "--annotate=n"));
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
