//! Fail-fast verification of Tesseract language data packs (`eng` required,
//! `spa` recommended) on native builds (`HOST == TARGET`).
//!
//! `leptess` validates libtesseract/libleptonica at link time via `pkg-config`,
//! but missing `*.traineddata` files only surface later during OCR tests or at
//! runtime. On cross-compilation (`HOST != TARGET`) or when
//! `OPENPDFREADER_SKIP_HOST_TOOLS_CHECK` is enabled, this check is skipped.

use std::env;
use std::path::{Path, PathBuf};

use build_support::{should_skip_host_checks, SKIP_HOST_TOOLS_ENV};

fn main() {
    println!("cargo:rerun-if-env-changed=TESSDATA_PREFIX");
    if should_skip_host_checks("host Tesseract language pack checks (eng, spa)") {
        return;
    }

    let candidates = tessdata_candidates();
    let eng_found = has_language_pack(&candidates, "eng");
    let spa_found = has_language_pack(&candidates, "spa");

    if !eng_found {
        eprintln!(
            "error: missing required Tesseract language pack `eng` (`eng.traineddata`) \
             for `pdf-ocr`."
        );
        eprintln!("Searched:");
        for dir in &candidates {
            eprintln!("  - {}", dir.display());
        }
        eprintln!();
        eprintln!("Install Tesseract English (and optionally Spanish) data packs:");
        eprintln!("  Fedora:        sudo dnf install tesseract-langpack-eng tesseract-langpack-spa");
        eprintln!("  Debian/Ubuntu: sudo apt install tesseract-ocr-eng tesseract-ocr-spa");
        eprintln!("  Arch:          sudo pacman -S tesseract-data-eng tesseract-data-spa");
        eprintln!("  macOS:         brew install tesseract tesseract-lang");
        eprintln!();
        eprintln!(
            "Or point `TESSDATA_PREFIX` at your tessdata directory, or set \
             `{SKIP_HOST_TOOLS_ENV}=1` in a two-stage packaging environment."
        );
        std::process::exit(1);
    }

    if !spa_found {
        println!(
            "cargo:warning=Tesseract Spanish language pack `spa` (`spa.traineddata`) was not found; \
             default OCR language `spa+eng` will fall back to `eng`. Install `tesseract-langpack-spa` \
             (Fedora), `tesseract-ocr-spa` (Debian/Ubuntu), `tesseract-data-spa` (Arch), or \
             `tesseract-lang` (macOS Homebrew)."
        );
    }
}

fn tessdata_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(prefix) = env::var_os("TESSDATA_PREFIX") {
        if !prefix.is_empty() {
            candidates.push(PathBuf::from(prefix));
        }
    }
    candidates.extend(
        [
            "/usr/share/tesseract/tessdata",          // Fedora
            "/usr/share/tessdata",                    // Arch
            "/usr/local/share/tessdata",              // source installs / Homebrew Intel
            "/opt/homebrew/share/tessdata",           // Homebrew Apple Silicon
            "/usr/share/tesseract-ocr/5/tessdata",    // Debian/Ubuntu
            "/usr/share/tesseract-ocr/4.00/tessdata", // older Debian/Ubuntu
        ]
        .iter()
        .map(PathBuf::from),
    );
    candidates
}

fn has_language_pack(candidates: &[PathBuf], code: &str) -> bool {
    let file_name = format!("{code}.traineddata");
    candidates
        .iter()
        .any(|dir| Path::new(dir).join(&file_name).is_file())
}
