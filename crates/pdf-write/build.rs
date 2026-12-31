//! Fail-fast verification of external runtime/test CLI tools required by
//! `pdf-write` (`qpdf`, `fc-list`, `fc-match`).
//!
//! Unlike C libraries linked via `pkg-config` (Poppler, Cairo, Tesseract),
//! these tools are invoked as subprocesses, so the linker cannot catch their
//! absence. On native builds (`HOST == TARGET`) we verify them early unless
//! `OPENPDFREADER_SKIP_HOST_TOOLS_CHECK` is enabled; on cross-compilation
//! (`HOST != TARGET`) the check is skipped automatically.

use std::process::{Command, Stdio};

use build_support::{should_skip_host_checks, SKIP_HOST_TOOLS_ENV};

const REQUIRED_TOOLS: &[(&str, &str)] = &[
    ("qpdf", "PDF encryption, decryption, and protection inspection"),
    ("fc-list", "Fontconfig system font discovery for text editing and text boxes"),
    ("fc-match", "Fontconfig fallback font matching"),
];

fn main() {
    println!("cargo:rerun-if-env-changed=PATH");
    if should_skip_host_checks("host CLI tool checks (qpdf, fc-list, fc-match)") {
        return;
    }

    let missing: Vec<(&str, &str)> = REQUIRED_TOOLS
        .iter()
        .copied()
        .filter(|(tool, _)| !tool_is_available(tool))
        .collect();

    if !missing.is_empty() {
        eprintln!("error: missing required runtime/test host CLI tool(s) for `pdf-write`:");
        for (tool, purpose) in &missing {
            eprintln!("  - `{tool}`: {purpose}");
        }
        eprintln!();
        eprintln!("Install them on your host PATH:");
        eprintln!("  Fedora:        sudo dnf install qpdf fontconfig");
        eprintln!("  Debian/Ubuntu: sudo apt install qpdf fontconfig");
        eprintln!("  Arch:          sudo pacman -S qpdf fontconfig");
        eprintln!("  macOS:         brew install qpdf fontconfig");
        eprintln!();
        eprintln!(
            "If you are packaging in a two-stage environment without runtime tools on PATH, \
             set `{SKIP_HOST_TOOLS_ENV}=1`."
        );
        std::process::exit(1);
    }
}

fn tool_is_available(tool: &str) -> bool {
    Command::new(tool)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}
