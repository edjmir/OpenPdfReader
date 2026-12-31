# OpenPdfReader

A native, lightweight PDF reader built in Rust, growing toward feature parity
with Adobe Acrobat Pro — reading, OCR, page manipulation, encryption, digital
signature validation, form filling, in-place text and image editing, and
printing.

**Free software, forever.** OpenPdfReader is licensed under the
[GNU GPL v3](LICENSE): the source is open, and any fork must stay open too.

> **Status.** The last release is v0.1.0; what is described here is the current
> state of the code, which has a new interface (see the
> [changelog](CHANGELOG.md)). It is developed and tested on **Linux**. Windows and
> macOS have not been tested: see [Platform support](#platform-support).

![Reading a document and searching in it, in the light theme](docs/screenshots/reading.png)

![Organizing the pages of a document, in the dark theme](docs/screenshots/organize.png)

---

## Features

- **Read**: continuous scroll, thumbnails, table of contents, two-page spread,
  fit-to-width/page, presentation mode, bookmarks, recent files.
- **Search & select**: full-text search with highlighting, optionally by case,
  whole words or ignoring accents; text selection and copy.
- **Links**: follow internal and web links; hover a link to preview where it
  leads (a citation, a glossary entry, a slide) without losing your place, and
  go Back with Alt+Left.
- **Signature stamps**: keep pictures of your signature and place them on any
  page (a picture, not a digital signature).
- **Annotate**: highlight, underline and strike through text in your choice of
  colors; type text boxes straight onto a page, in any
  installed TrueType font; select, recolor, move, resize,
  re-edit and delete annotations — all saved into the file.
- **Organize pages**: reorder, delete, extract, rotate, and merge PDFs — with a
  PDF-Arranger-style multi-select grid.
- **OCR**: recognize scanned pages with Tesseract and overlay an invisible,
  searchable text layer; per-page or whole-document batch, with language
  selection.
- **Security**: open password-protected files; save AES-256 protected copies
  with per-permission restrictions (qpdf); check existing digital signatures,
  offline: whether the signature matches, whether it covers the whole file, and
  whether its certificate is trusted or expired. Whether a certificate was
  revoked is not checked, and the program says so.
- **Edit**: fill AcroForm fields (text, checkbox, choice, radio); replace a
  text run in place, keeping its position and font (embedding the matching
  system font when needed); swap an image for another, or save a picture out
  of a page.
- **Print**: through the system print dialog, with the on-screen edits applied.
- **Undo / redo** (Ctrl+Z / Ctrl+Y) across every edit kind.
- **Single-key tools**: V select, H highlight, U underline, K strike through,
  T text box, I image, S signature stamp, O organize pages, F then P / F then W
  fit page / width. They can be turned off in Preferences.
- **Interface** in English and Spanish, light and dark. It follows the system,
  or choose in Preferences.
- **Without a mouse**: everything but selecting text in the document (only a
  search match can be marked) works from the keyboard; Ctrl+? lists the keys.
  Controls tell screen readers their name, role and state, tried with Orca. The
  text of the document cannot be read by them yet.

What comes next is in the [roadmap](ROADMAP.md); the architecture notes are in
[CLAUDE.md](CLAUDE.md).

---

## Platform support

OpenPdfReader depends on mature C libraries (Poppler for rendering, Tesseract
for OCR) and two command-line tools at runtime (qpdf, fontconfig's
`fc-match`). How well each platform is served today:

| Platform | State | Notes |
|----------|-------|-------|
| **Linux** | Tested | Developed and used here, on Fedora. |
| **Windows** | Not tested | Never built, as far as we know. Poppler and Tesseract need MSYS2 or vcpkg there. |
| **macOS** | Not tested | Never built, as far as we know. The libraries exist in Homebrew. |

Two features are written to do less off Linux, rather than fail:

- **Printing** uses the freedesktop **XDG desktop portal**
  (`org.freedesktop.portal.Print`), which is Linux/BSD-only. On other
  platforms the app reports printing as unsupported and prints nothing (it
  will never blind-print to a default printer).
- **Font substitution** when editing text uses `fc-match`. Without it, the
  editor falls back to the standard base-14 fonts instead of embedding your
  installed typeface — everything still works, the look may differ slightly.

Trying Windows and macOS is on the [roadmap](ROADMAP.md).

---

## Installing (Linux)

There is no distro package yet. Build from source — it is the most open path,
and the one this section documents. A **Flatpak** bundle (which would carry
Poppler/Tesseract/qpdf with the app, so nothing needs installing) is the
planned route for end users; see [PACKAGING.md](docs/PACKAGING.md).

### 1. Install the build & runtime dependencies

**Fedora:**

```bash
sudo dnf install gcc gcc-c++ make pkg-config clang \
    poppler-glib-devel cairo-devel cairo-gobject-devel glib2-devel \
    fontconfig-devel libxkbcommon-devel wayland-devel libxcb-devel \
    tesseract tesseract-devel leptonica-devel tesseract-langpack-eng \
    tesseract-langpack-spa qpdf
```

**Debian / Ubuntu:**

```bash
sudo apt install build-essential pkg-config clang libclang-dev \
    libpoppler-glib-dev libcairo2-dev libglib2.0-dev \
    libfontconfig1-dev libxkbcommon-dev libwayland-dev \
    libxcb1-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
    libtesseract-dev libleptonica-dev \
    tesseract-ocr tesseract-ocr-eng tesseract-ocr-spa qpdf
```

**Arch:**

```bash
sudo pacman -S base-devel clang pkgconf \
    poppler-glib cairo glib2 fontconfig libxkbcommon wayland libxcb \
    tesseract tesseract-data-eng tesseract-data-spa leptonica qpdf
```

> `clang` (the full package, not just the libs) is needed so `bindgen` can
> build the Tesseract `-sys` crates.
>
> **Link-time vs. runtime/test dependencies:**
> - **Link-time C libraries (`pkg-config`)**: `poppler-glib`, `cairo`, `glib-2.0`,
>   `tesseract`, `leptonica` (validated automatically at compile/link time).
> - **Runtime & test CLI tools (`PATH`)**: `qpdf`, `fc-list`, and `fc-match`
>   (from `fontconfig`), plus `mutool` as an optional test oracle.
> - **Tesseract language packs (`tessdata`)**: `eng` (required) and `spa`
>   (recommended for the `spa+eng` default).
>
> On native builds (`HOST == TARGET`), `crates/pdf-write/build.rs` and
> `crates/pdf-ocr/build.rs` fail fast if `qpdf`, `fc-list`, `fc-match`, or
> `eng.traineddata` are missing (and warn if `spa.traineddata` is missing).
> Checks are skipped automatically during cross-compilation (`HOST != TARGET`),
> or when `OPENPDFREADER_SKIP_HOST_TOOLS_CHECK` is set to `1`/`true`/`yes`/`y`
> (case-insensitive) for two-stage packagers.

### 2. Install Rust

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

OpenPdfReader needs Rust **1.85** or newer (Rust 2021 edition).

### 3. Build and run

```bash
git clone https://edjmir.com/OpenProjects/OpenPdfReader.git
cd OpenPdfReader
cargo build --release
./target/release/openpdfreader            # or: cargo run --release
```

### 4. (Optional) Install into your desktop

```bash
install -Dm755 target/release/openpdfreader ~/.local/bin/openpdfreader
install -Dm644 packaging/openpdfreader.desktop \
    ~/.local/share/applications/openpdfreader.desktop
install -Dm644 assets/icons/openpdfreader.svg \
    ~/.local/share/icons/hicolor/scalable/apps/openpdfreader.svg
update-desktop-database ~/.local/share/applications 2>/dev/null || true
```

---

## Building notes

- **`.cargo/config.toml`** carries a Fedora-specific `bindgen` workaround
  (`-I/usr/lib/clang/<v>/include`) so libclang finds its builtin headers when
  only `clang-libs` is present. With the full `clang` package installed it is
  harmless; if your clang version differs and the build complains, adjust or
  remove that line.
- The first build is slow (Slint + the C-binding crates). Subsequent builds
  are cached.
- Run the quality gates the project holds itself to:

  ```bash
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace -- --test-threads=1
  ```

  Tests run single-threaded because Poppler is thread-affine.

---

## Contributing

OpenPdfReader is GPL v3 — read it, run it, change it, share it. Issues and
pull requests are welcome: [CONTRIBUTING.md](CONTRIBUTING.md) says how to work
and how to write the commits. The architecture and conventions are
documented in [CLAUDE.md](CLAUDE.md), and the plans in the [roadmap](ROADMAP.md).

---

## How it is made

OpenPdfReader is developed with the help of
[Claude Code](https://claude.com/product/claude-code), Anthropic's AI programming tool.

*OpenPdfReader se desarrolla con ayuda de
[Claude Code](https://claude.com/product/claude-code), la herramienta de programación con
IA de Anthropic.*

---

## License

Copyright © OpenPdfReader contributors.

This program is free software: you can redistribute it and/or modify it under
the terms of the GNU General Public License as published by the Free Software
Foundation, **version 3**. It is distributed in the hope that it will be
useful, but WITHOUT ANY WARRANTY; without even the implied warranty of
MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the [LICENSE](LICENSE)
file for the full text.

The interface icons are from [Lucide](https://lucide.dev), under the ISC license
([text](assets/icons/lucide/LICENSE)).
