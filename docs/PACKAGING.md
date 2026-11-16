# Packaging and distribution

How OpenPdfReader is meant to be built and shipped. v0.1.0 targets **Linux
only**; this document also records the plan for the other two distribution
routes so they are not lost.

## What the binary needs at runtime

The executable is **not self-contained**. It dynamically links, and shells out
to, software that must be present on the target system:

**Dynamically linked (C libraries):**

- `libpoppler-glib`, `libcairo`, `libglib-2.0`, `libgobject` — rendering.
- `libtesseract`, `libleptonica` — OCR.
- `libfontconfig` — font discovery / Slint.
- The usual X/Wayland client libraries (xcb, xkbcommon, wayland).

**Invoked as subprocesses (must be on `PATH`):**

- `qpdf` — encryption and decryption of protected copies.
- `fc-match` (from fontconfig) — matching an installed font when editing text.
  Optional: absent, text editing falls back to the base-14 fonts.

This is why "just ship the binary" is fragile: a user missing `libpoppler` or
holding a different Poppler soname sees a dynamic-linker failure. The two
routes below each solve that differently.

## Route 1 — build from source (available now)

The path the README documents. The user installs the `-devel`/`-dev`
dependencies for their distro and runs `cargo build --release`. Correct and
fully open, but it puts the dependency burden on the user and needs a Rust
toolchain.

The desktop integration files are in the repo:

- `packaging/openpdfreader.desktop` — the application entry.
- `assets/icons/openpdfreader.svg` — the scalable icon (source of truth).

A per-distro package (`.rpm`, `.deb`, PKGBUILD) is a straightforward next step
from these plus the dependency lists in the README; none is committed yet.

## Route 2 — Flatpak (planned, recommended for end users)

A Flatpak bundle carries Poppler, Tesseract, Leptonica and qpdf **inside** the
sandbox, so the user installs nothing and version skew disappears — the reason
it is the recommended end-user route for a GTK/Poppler GPL app.

Sketch of the manifest work (not yet committed):

- Base: `org.freedesktop.Platform`/`Sdk` (a recent stable runtime), plus the
  Rust SDK extension for a `cargo build --release` build step.
- Bundled modules: `poppler` (with the glib frontend), `tesseract` +
  `leptonica`, `qpdf`. fontconfig and cairo come from the runtime.
- Finish args: Wayland + fallback X11 sockets; the **Print portal** and file
  chooser are portal-based, so no broad filesystem hole is needed beyond what
  the portals grant.
- Ship the `.desktop` and the icon (already in the repo), plus an AppStream
  MetaInfo XML (to be written) for the software centers.
- `TESSDATA_PREFIX` must point at the bundled tessdata; `qpdf` must land on the
  sandbox `PATH`.

App ID would be a reverse-DNS name under the project's domain, e.g.
`com.edjmir.OpenPdfReader`.

## Route 3 — macOS / Windows (future, unverified)

- **macOS**: dependencies exist via Homebrew (`poppler`, `tesseract`, `qpdf`).
  It should build; printing is disabled (no XDG portal — a CUPS/AppKit path
  would be a separate task). A `.app` bundle would need the dylibs relocated
  with `install_name_tool` or bundled.
- **Windows**: Poppler and Tesseract require MSYS2 or vcpkg and are untested;
  `fc-match` and the print portal have no equivalent. This is the known-hard
  platform and is not attempted for v0.1.0.

Cross-platform CI is the gate: no platform should be *claimed* as supported
until a CI job builds and tests it there.

## Release checklist

1. `cargo clippy --workspace --all-targets -- -D warnings` — zero warnings.
2. `cargo test --workspace -- --test-threads=1` — all green.
3. `cargo build --release` succeeds; smoke-run the binary.
4. Version bumped in the workspace `Cargo.toml`; `CHANGELOG.md` dated.
5. Tag `vX.Y.Z` and push.
6. (When CI is live) attach the built artifacts to the release.
