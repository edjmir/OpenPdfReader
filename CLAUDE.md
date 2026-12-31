# OpenPdfReader — Project Context for Claude

## What is this project?
A native, lightweight, cross-platform PDF reader built in Rust, evolving toward
feature parity with Adobe Acrobat Pro (reading, OCR, page manipulation, encryption,
signatures, and — eventually — text editing).
This is a long-term project. Correctness and architecture matter more than speed of delivery.

---

## License
**GPL v3.** The source code is and must always remain open. No proprietary forks allowed.
This is a feature, not a limitation — it guarantees the project stays free for everyone, forever.

All dependencies must be GPLv3-compatible (GPL, LGPL, MIT, Apache-2.0, BSD are all fine).

---

## Stack (final, non-negotiable)

| Layer          | Technology          | Reason                                              |
|----------------|---------------------|-----------------------------------------------------|
| Language       | **Rust**            | Native, no runtime, cross-platform, memory safe     |
| UI             | **Slint**           | Declarative, native, designed for desktop apps      |
| PDF rendering  | **Poppler**         | GPL, mature, battle-tested (powers Evince & Okular) |
| PDF writing    | **lopdf** (+ **qpdf** for encryption/repair) | Poppler barely writes; see two-engine architecture below |
| OCR            | **Tesseract**       | Apache-2.0 (GPLv3-compatible), industry standard    |
| Build          | **Cargo workspace** | Standard Rust build system, multi-crate             |

No Electron. No web views. No JVM. No Python. No interpreted runtimes.

### Two-engine architecture (key decision)
Poppler is fundamentally a *rendering and extraction* library — it reads PDFs
excellently but has almost no writing capabilities. Since this project targets
editing features (reorder pages, encrypt, sign, edit text), we use two engines
behind clean abstractions:

- **Read/render path** → Poppler (rasterize pages, extract text, outlines, metadata).
- **Write/manipulate path** → `lopdf` (pure Rust: reorder, delete, extract pages,
  manipulate the object tree) and **qpdf** (Apache-2.0: AES encryption,
  linearization, repairing damaged files). **qpdf is invoked as a CLI
  subprocess, not linked** (decision 2026-07-20): no crate to version-verify,
  no `unsafe`/FFI, and it matches "delegate write operations to another tool".
  Passwords are fed through qpdf's `@-` stdin argument file so they never
  reach the process list. Runtime needs the `qpdf` binary on PATH.

This mirrors how mature OSS tools work (e.g., Okular renders with Poppler and
delegates write operations to other tools). PDF logic behind traits in `pdf-core`
so engines can be swapped without touching the UI.

### Why Poppler over PDFium
PDFium has no official binaries; community-built binaries exist but require trust
in third parties. Poppler installs with one command on Linux and its license is
consistent with ours. Rendering quality is on par for all reading use cases.

**Known risk:** Poppler is painful on Windows (MSYS2/vcpkg, GLib/Cairo transitive
deps via `poppler-rs`). Decision stands, but CI must build on Linux + Windows +
macOS from early on. If Windows builds prove unacceptable in practice, we
re-evaluate with CI evidence — not before.

### System dependencies (Fedora — primary dev platform)
```bash
sudo dnf install gcc gcc-c++ make pkg-config \
    poppler-devel poppler-cpp-devel poppler-glib-devel \
    glib2-devel cairo-devel cairo-gobject-devel \
    fontconfig-devel libxkbcommon-devel wayland-devel libxcb-devel \
    qpdf \
    tesseract tesseract-devel leptonica-devel tesseract-langpack-spa \
    clang
```
> **Link-time vs. runtime/test dependencies:** Poppler, Cairo, GLib,
> Tesseract, and Leptonica are linked via `pkg-config` and fail at
> compile/link time if absent. In contrast, `qpdf`, `fc-list`, and `fc-match`
> are invoked as CLI subprocesses (`mutool` is an optional test oracle), and
> Tesseract language packs (`eng` required, `spa` recommended) are loaded from
> `tessdata`. On native builds (`HOST == TARGET`), `crates/pdf-write/build.rs`
> and `crates/pdf-ocr/build.rs` fail fast when required host tools or
> `eng.traineddata` are missing (and emit a `cargo:warning` if `spa.traineddata`
> is absent). Cross-compilation (`HOST != TARGET`) skips these checks
> automatically; two-stage packagers can opt out with
> `OPENPDFREADER_SKIP_HOST_TOOLS_CHECK=1` (`1`/`true`/`yes`/`y`,
> case-insensitive).
> `clang` (the full package, not just clang-libs) is needed by bindgen when
> building leptess's -sys crates; without it libclang cannot find its own
> builtin headers. Until it is installed, `.cargo/config.toml` points
> bindgen at the resource dir explicitly (versioned path — remove that
> workaround once clang is in).
> Signature *validation* needs a Poppler crypto backend (NSS/GnuTLS —
> present in the Fedora poppler-glib build). The signed files of the corpus are
> checked in; `tests/corpus/generate_signed.py` remakes them with `openssl` and
> `qpdf` alone.

---

## Project structure (Cargo workspace)

```
OpenPdfReader/
├── CLAUDE.md                  ← This file (source of truth)
├── Cargo.toml                 ← Workspace root
├── Cargo.lock
├── LICENSE                    ← GPL-3.0 text
├── README.md / CHANGELOG.md / CONTRIBUTING.md
├── ROADMAP.md                 ← What is pending, and its order (only there)
├── .githooks/commit-msg       ← Format of the commit messages
├── .cargo/config.toml         ← bindgen clang workaround (see system deps)
├── .forgejo/workflows/        ← Forgejo Actions: ci.yml, commits.yml (messages)
├── assets/
│   └── icons/                 ← App icon; `lucide/` = interface icons (ISC, licence beside them)
├── docs/redesign/             ← Specification of Phase 17
├── docs/screenshots/          ← The ones of the README (a made-up document)
├── docs/PACKAGING.md          ← Per-distro build + Flatpak sketch
├── packaging/                 ← openpdfreader.desktop
├── crates/
│   ├── pdf-core/              ← Traits + shared types (no engine code here)
│   │   └── src/{lib.rs, text_runs.rs}
│   ├── pdf-render/            ← Poppler-backed reading/rendering
│   │   └── src/{lib.rs, document.rs, renderer.rs, memory.rs, text.rs, outline.rs, signatures.rs, annotations.rs, images.rs, links.rs}
│   ├── pdf-write/             ← lopdf/qpdf-backed manipulation
│   │   └── src/{lib.rs, annotations.rs, content_stream.rs, scratch.rs, free_text.rs, text_face.rs, text_layout.rs, rich_text.rs, pages.rs, rotation.rs, signatures.rs, stamps.rs, merge.rs, text_layer.rs, encrypt.rs, forms.rs, field_look.rs, text_edit.rs, text_lines.rs, text_align.rs, font_facts.rs, font_choice.rs, system_font.rs, substitute_font.rs, images.rs}
│   ├── pdf-ocr/               ← Tesseract-backed recognition (leptess)
│   │   └── src/lib.rs
│   └── app/                   ← The Slint application
│       ├── build.rs           ← Slint compilation
│       ├── lang/es/LC_MESSAGES/app.po ← The Spanish of the interface
│       ├── ui/
│       │   ├── app.slint      ← Root UI component
│       │   ├── main_bar.slint    ← Panel, open, undo, page, zoom, search
│       │   ├── tool_rail.slint   ← The five tools
│       │   ├── options_bar.slint ← Options of the tool or of the selection
│       │   ├── search_bar.slint
│       │   ├── menu.slint        ← Menu bar and lists, usable from the keyboard
│       │   ├── notices.slint     ← Floating notices, progress strip
│       │   ├── dialogs.slint     ← Properties, shortcuts, about, preferences
│       │   ├── sidebar.slint
│       │   ├── canvas.slint
│       │   ├── organizer.slint
│       │   ├── theme.slint    ← Every colour and size (`Theme`)
│       │   ├── icons.slint    ← The icon set (`Icons`, Lucide)
│       │   ├── controls.slint ← Buttons, fields, swatches, tabs, dialogs
│       │   ├── stamp_library.slint
│       │   ├── restrictions.slint ← What the open document does not allow (`Restrictions`)
│       │   ├── texts.slint       ← What Rust says (`Texts`)
│       │   ├── language_names.slint ← Names of the OCR languages
│       │   └── font_picker.slint
│       └── src/
│           ├── main.rs        ← Entry point, app init
│           ├── app.rs         ← App state, top-level logic
│           ├── bindings.rs    ← Slint ↔ Rust data bridge
│           ├── bindings/page_items.rs ← Annotations, images, boxes and stamps from the keyboard
│           ├── texts.rs       ← Errors as sentences, access to `Texts`
│           ├── recent.rs / bookmarks.rs / ocr_languages.rs / markup_settings.rs / search_settings.rs / interface_settings.rs / signature_stamps.rs  ← Config-dir persistence
│           ├── text_fonts.rs     ← Installed fonts for text boxes, loaded lazily
│           ├── text_looks.rs     ← Changing how words of a box look (pure)
│           ├── text_draft.rs     ← The box being typed: words, looks, caret, undo (pure)
│           ├── restrictions.rs ← What each action needs the document to allow
│           ├── resize_handles.rs ← Handles of a selected box or stamp (pure)
│           ├── stamp_geometry.rs ← Size and place of a stamp (pure)
│           ├── export.rs      ← Page export as PNG/JPEG
│           ├── links.rs       ← Link previews (geometry), openable-URI rules, launching
│           ├── render_worker.rs ← Background page rendering (own Poppler document, own thread)
│           ├── background.rs ← Writing files off the UI thread
│           ├── multiply.rs   ← Highlights multiplied into the page picture
│           ├── outputs.rs     ← What every copy, print and export is made from
│           ├── print.rs       ← System print dialog (XDG portal) + spooling
│           ├── accessibility_tests.rs ← Names, states, Tab and F6 order, single keys
│           └── error.rs       ← Unified error types (thiserror)
└── tests/
    ├── corpus/                ← Hand-built reference PDFs (`generate.py`, `generate_signed.py`, `generate_typeset.py`, `generate_restricted.py`) only — see "Corpus licensing"
    └── golden/                ← Reserved for golden render images (**empty** — see Testing)
```

---

## Architecture principles

- **Good engineering practices, SOLID & DRY**: Always prefer sound software and
  systems engineering practices and **SOLID** principles (Single Responsibility,
  Open/Closed, Liskov Substitution, Interface Segregation, Dependency Inversion).
  Avoid duplicated code across crates or build scripts—extract small,
  well-documented, unit-tested shared helpers (such as `crates/build-support`).
- **Separation of concerns**: PDF logic never touches UI code directly. Engines
  live behind traits defined in `pdf-core`; the app depends on traits, not engines.
- **No `unwrap()` or `expect()` in production code**. Use `Result` and `thiserror`.
- **No global mutable state**. App state flows top-down.
- **Never rasterize pages on the UI thread for the scrolling views.** The
  canvas, thumbnails and organizer grid render through
  `app::render_worker` (decision 2026-11-15, after real freezes). Poppler
  objects stay thread-affine: the worker opens **its own** document.
- **One responsibility per module**. If a file needs a long comment explaining
  what it does, it does too much.
- Slint `.slint` files define structure and style. Rust handles all logic.
- Async with **Tokio** only where genuinely needed (file I/O, OCR jobs). Don't over-engineer.
- **Never modify the user's file in place** during write operations: write to a
  temp file, verify, then atomically replace (or save-as). Data loss is unacceptable.

---

## No Internet connection (decision of the user, 2026-12-29)
**OpenPdfReader never connects to the Internet**, and no feature may change that.
- *Why*: a reader sees private documents. Asking whether a certificate was revoked would
  tell its issuer that somebody is checking that signature, and when. Without
  connections there is nothing to trust, configure or explain, and a sandbox can take
  the network away from it.
- *What it does not do*: ask about revoked certificates (OCSP, CRL), fetch issuers,
  look for updates, send statistics. The signatures window says so, and whom to ask.
- *What others do*: links open in the browser, printing is the system's. The talk with
  the desktop (D-Bus, Wayland, X11) stays in the computer.
- *How it is kept*: signatures are checked with `WITHOUT_OCSP_REVOCATION_CHECK` and
  without `USE_AIA_CERTIFICATE_FETCH`. `pdf-render/tests/offline.rs` checks one from a
  trusted issuer that names servers to ask, listens there, and also sees that the
  server is asked when OCSP is allowed. `app/tests/interface.rs` refuses libraries that
  connect. Poppler links libcurl, but only uses it for `http` addresses of documents,
  and we only give it files. To look again: `strace -f -e trace=socket,connect`, where
  only `AF_UNIX` may appear.

---

## Naming conventions

- Rust: `snake_case` for everything except types (`PascalCase`) and constants (`SCREAMING_SNAKE_CASE`)
- Slint: `PascalCase` for component names, `kebab-case` for properties
- Files: `snake_case.rs`, `kebab-case.slint`
- No abbreviations unless universally known (`pdf`, `ui`, `id`, `ocr`)

---

## Key dependencies

```toml
# crates/app and engine crates — each dependency justified in its Cargo.toml
slint = "1.17"               # UI toolkit
i-slint-backend-testing = "=1.17.1"  # tests only: the controls as a screen reader gets them; keep at the version of slint
slint-build = "1.17"         # build-dependency for .slint compilation
rfd = "0.17"                 # native file dialogs (MIT; XDG portal + Wayland on Linux)
dirs = "6"                   # app only: per-user config dir (recent files, bookmarks, OCR languages)
arboard = "3"                # app only: OS clipboard for Ctrl+C (Slint exposes no clipboard API)
thiserror = "2"              # Ergonomic error types
poppler-rs = { version = "0.26", features = ["v23_8"] }  # safe Poppler bindings; v23_8 unlocks signature validation (⇒ poppler-glib ≥ 23.8)
cairo-rs = "0.22"            # Poppler renders into cairo surfaces (must match poppler-rs)
glib = "0.22"                # path→URI + GLib errors (must match poppler-rs)
gio = "0.22"                 # gio::Cancellable::NONE for poppler signature validation (matches glib)
lopdf = "0.44"               # Pure-Rust PDF object model, for write path (verified 2026-07-19)
ttf-parser = "0.25.1"        # pdf-write only: reads system fonts (char→glyph, advances for /W, OS/2 embedding permission, TrueType-outline gate). Pinned to what subsetter parses with, so both agree on a font
subsetter = { version = "0.2.6", default-features = false, features = ["variable-fonts"] }  # pdf-write only: subsets embedded fonts to the glyphs drawn (Typst's crate). `variable-fonts` cuts the bold out of a variable font; its crates were already in the lock
image = "0.25"               # PNG/JPEG codecs (default-features off, png+jpeg only): encoding for page export in `app`, decoding for image replacement in `pdf-write`
unicode-normalization = "0.1.25"  # pdf-render only: strips accents from a search query; already in the lock (net cost zero)
sys-locale = "0.3.2"         # app only: the language of the system; already in the lock through Slint
rustix = { version = "1.1", features = ["fs"] }  # pdf-write, Linux only: copies in memory (memfd) without `unsafe`; already in the lock
leptess = "0.14"             # Tesseract + Leptonica OCR bindings (MIT; verified 0.14.0, 2026-07-19)
# qpdf                       # encryption via the qpdf *CLI* (subprocess, not a crate) — see two-engine note
ashpd = { version = "0.13.13", default-features = false, features = ["async-io", "print"] }  # app only, and only on cfg(unix): the system print dialog via org.freedesktop.portal.Print. default-features off drops its tokio default; "async-io" reuses the zbus stack Slint already links and the per-portal "print" feature compiles one interface — **net cost in the lock is ashpd itself and nothing else**
# Later phases:
# tokio = { version = "1", features = ["rt", "fs"] }  # only when genuinely needed
```

> When adding a new dependency, justify it in a comment in Cargo.toml.
> Verify the exact current version on crates.io at the time of adding it.
> No dependency should be added without a clear reason.

### Upstream watch: lopdf CMap tokenizer workaround (check on every lopdf upgrade)
lopdf 0.44's CMap tokenizer fails **silently** on glued tokens that compact
serializers (Elsevier et al.) emit inside ToUnicode streams — `>>def` and
`currentdict/CMap` — which made scientific papers completely unmatchable
for text editing. We work around it with
`pdf_write::normalize_tounicode_streams` (inserts the missing spaces in
memory before lopdf parses). **The corpus test
`the_compact_cmap_style_is_normalized_and_becomes_editable`
(`pdf-write/tests/text_edit.rs`) asserts that the RAW `compact_cmap.pdf`
still fails under lopdf — if that assertion ever trips after a lopdf
upgrade, upstream fixed the tokenizer and the normalization pass (plus this
note) can be retired.** Related same-day fix: `add_font_resource` (both the
page and XObject variants) follows a *referenced* `/Resources /Font`
dictionary — journal PDFs reference it on every page, which used to make
fallback-font saves fail after validation succeeded.

---

## Testing & CI (non-negotiable quality gates)

- `cargo build` and `cargo clippy -- -D warnings` must pass with zero warnings.
- Unit tests per crate; golden-image tests for rendering (compare against
  reference rasters, tolerance-based).
  **Gap (audited 2026-11-15):** `tests/golden/` is empty — rendering is
  pinned by pixel assertions inside the tests instead — and no `cargo-fuzz`
  target exists yet despite the rule below. Both are part of
  the stability work in `ROADMAP.md`; do not describe either as done.
- A corpus of real-world and malformed PDFs in `tests/corpus/` — the PDF format
  in the wild is full of broken files that "work in Acrobat".
  **Corpus licensing (decision 2026-11-16):** only files we generated
  (`tests/corpus/generate.py`) or that are clearly redistributable may be
  committed. A real paper (`scientific-paper.pdf`, 20 MB, publisher-owned) was
  committed early and removed before the project went public; real-world
  documents you cannot redistribute go in `tests/corpus/local-*.pdf`, which is
  git-ignored, and tests must **skip or fall back when they are absent** (the
  worker stress test does). Never add a document you do not have the rights to.
- `cargo-fuzz` on any code that *parses or writes* PDF bytes (from Phase 4 on).
- **Forgejo Actions** CI (the repo lives on a self-hosted Forgejo, not
  GitHub — `ssh://git@edjmir.com/OpenProjects/OpenPdfReader.git`):
  `.forgejo/workflows/ci.yml`, build + clippy + test on Linux. Forgejo
  Actions reads `.forgejo/`, `.gitea/` and `.github/` workflow dirs and
  uses GitHub-Actions-compatible syntax. Windows/macOS jobs still deferred.
  **A Forgejo Runner (label `ubuntu-latest`, mapped to an Ubuntu ≥ 24.04
  image with `sudo`) must be registered on the instance for CI to run** —
  step by step in `docs/CI.md`. The workflow references actions by full
  `https://github.com/...` URL, so no `DEFAULT_ACTIONS_URL` setting is needed.
  Ubuntu 22.04 images cannot build the project (poppler-glib 22.02 < 23.8).

---

## Phases and decisions

**What is pending, and its order, is only in [ROADMAP.md](ROADMAP.md)**: do not list it here.
This section keeps what was done and what was decided.

### Phase 1 — Foundation (complete)
- [x] Workspace scaffold: root Cargo.toml, `pdf-core`, `pdf-render`, `app` crates,
      Slint wired up, blank window opens and closes cleanly
- [x] Linux CI (build + clippy + test)
- [x] Open a PDF file from disk (native file dialog)
- [x] Render a single page to screen via Poppler
- [x] Previous / Next page navigation
- [x] Zoom in / out / fit-to-width / fit-to-page

### Phase 2 — Core reading experience
- [x] Continuous scroll across pages
- [x] Page thumbnails in left sidebar
- [x] Text search (highlight matches, jump between results)
- [x] Recent files list
- [x] Keyboard shortcuts (standard: arrow keys, +/-, Ctrl+F)
- [x] Linux CI workflow written (`.forgejo/workflows/ci.yml`). It has never run: no
      Forgejo Runner is registered (`docs/CI.md`)

### Phase 3 — Advanced reading
- [x] Text selection and copy
- [x] Table of Contents panel (from PDF outline)
- [x] Bookmarks / favorites
- [x] Highlight annotations (saved to file)

### Phase 4 — Document manipulation (write path begins: lopdf)
- [x] Full-screen presentation mode
- [x] Two-page spread mode
- [x] Page rotation (non-destructive view + save)
- [x] Page export as image (PNG/JPG)
- [x] **Page reordering** — drag pages in the sidebar, save result as new PDF
- [x] Page deletion and extraction
- [x] Merge multiple PDFs into one
- [x] **Organizer mode** (PDF Arranger-style): full-window thumbnail grid,
      multi-select, batch delete/extract/reorder/rotate
- [x] **Per-page rotation** — rotate the current page (reading) or the
      selection (organizer); baked per-page into the saved copy

### Phase 5 — OCR
- [x] Detect image-only pages (no text layer)
- [x] OCR via Tesseract: rasterize page → recognize → overlay *invisible text
      layer* on the original page (OCRmyPDF pattern — overlay, never reconstruct)
- [x] Language pack selection (start: spa + eng)
- [x] Batch OCR with progress UI (async job)

### Phase 6 — Security (complete except signature creation)
- [x] Open password-protected files (Poppler with password + prompt UI)
- [x] Password protection: AES-256 **encryption** of a copy via qpdf (CLI)
- [x] Permissions (print/copy/modify/annotate restrictions)
- [x] **Digital signatures — read & validate** existing signatures
      (CMS/PKCS#7, certificate chains) via Poppler
- Creating signatures was left out: incorrect signing is worse than no signing, so only
  after validation is proven solid.

### Phase 7 — Editing (advanced, long-term) — complete
- [x] Form filling (AcroForm support) — text / checkbox / choice fields
- [x] **Text replacement without reflow** — modify the content of an existing
      text run keeping its position/font (whole-run replacement, v1).
- [x] **Image replacement in pages** — click a picture, swap it for a PNG/JPEG
- [x] Form filling: radio groups (text/checkbox/choice/radio all done)

> **Why the roadmap turns to UX here.** Phases 1–7 grew the engine far faster
> than the interface: 34 controls now sit in one toolbar row that overflows
> the window, and the app still has no concept of a *tool* — the canvas
> always does text selection, so "highlight" means select-then-press rather
> than pick-a-tool-and-use-it. Every feature below adds more chrome, so the
> chrome is fixed first. User decisions on 2026-07-21: **menu + contextual
> toolbar** (not an overflow button), and printing through the **system
> print dialog** (not a hand-rolled one).

### Phase 8 — Interface foundation (complete)
Everything after this adds controls, and none of it fitted. This phase was a
prerequisite, not polish.
- [x] **Toolbar that fits the window.** Document-wide actions moved into a
      native Slint `MenuBar` (File / Edit / View / Tools); the primary bar
      keeps navigation, zoom and search; a **contextual second row** carries
      the active mode's tools. Done 2026-07-22 — see the snapshot below.
- [x] **Persistent tool modes.** `app::Tool` {SelectText, Highlight,
      PickImage}; the tool **stays selected** until changed, Esc returns to
      the default, the active button is accented and the cursor changes.
      Done 2026-07-22. (`Underline`/`TextBox`/`Stamp` arrive with the
      phases that implement them — Phases 10 and 12.)
- [x] **Live preview for image replacement.** Done 2026-07-22 — the staged
      swap is painted over the frame the original occupies, on every page
      that draws it. **Phase 8 complete.**

### Phase 9 — Printing (complete)
The one capability the reader was missing outright. Done 2026-07-22.
- [x] **Print pipeline**: the pending edits are baked into a spooled temp PDF
      (`save_with_edits`) handed to the printer as a file descriptor, so what
      prints is what is on screen.
- [x] **System print dialog** via `org.freedesktop.portal.Print`, wrapped by
      `ashpd`. The runtime question is settled with evidence (see the
      snapshot); the CUPS `lp` fallback proved unnecessary and was cut.
- [x] Print range: all / current page / explicit range / the organizer's
      current selection.

### Phase 10 — Markup toolkit (complete)
Builds directly on Phase 8's tool modes and the existing annotation writer.
One session per step, in this order. **User decisions 2026-11-15**: (a) only
free-text boxes can be *moved* — text markup is anchored to the text it
covers, so it gets recolour + delete; (b) **one Markup tool with a kind
switch** in its contextual row, not three tool buttons; (c) the highlight
colour persists **across sessions** in the config dir.
- [x] **1. Markup model + highlight colours** — done 2026-11-15, see the
      snapshot. A six-colour palette; the choice persists.
- [x] **2. Underline and strike-through** — done 2026-11-15, see the
      snapshot. `Tool::Highlight` became `Tool::Markup` with a kind switch.
- [x] **3. Free-text boxes** — done 2026-11-15/16 (two sittings), see the
      snapshot. `Tool::TextBox`, in-canvas typing, `/FreeText` with `/AP`.
- [x] **4. Select and delete annotations** — done 2026-11-16, see the
      snapshot. A *click* with the Select tool picks an annotation (no
      separate tool, a deviation from the first plan); Delete removes it.
- [x] **5. Move and edit** — done 2026-11-16, see the snapshot. Text boxes
      move (drag) and re-edit (double click / "Edit text"); selected markup
      recolours from its palette. **Phase 10 complete.**

### Phase 11 — Hyperlinks (complete)
Asked for by the user on 2026-11-16, ahead of signature stamps: links as
GNOME's Document Viewer shows them — hover a link and a **preview of where it
leads** appears, so a citation or an acronym can be read without clicking away
and losing your place. Done 2026-11-16 — see the snapshot below.
- [x] **Read links** (area + target) from Poppler: in-document jumps (direct
      and *named* destinations, every `/XYZ` `/Fit…` flavour), web links, and
      the rest classified; dangling named destinations told apart.
- [x] **Region rendering** — render a window of a page, not the page.
- [x] **Hover preview** — outline the link, and after 350 ms a floating box
      with the rendered destination (or the address, for a web link), drawn off
      the UI thread.
- [x] **Follow** a click: scroll to the destination; open web/mail links in
      the desktop's handler (http, https, mailto only).
- [x] **Back / Forward** (Alt+←/→) through the places links took you from.

### Search match options (complete)
Pulled forward from Phase 14 by the user; done 2026-12-28.
- [x] **Match options** — match case, whole words, ignore accents.

### Phase 12 — Signature stamps (complete)
The Adobe/Okular workflow: keep a scanned signature and paste it.
> **Not cryptographic signing.** This places a *picture* of a signature. It
> is unrelated to Phase 6's digital-signature validation, and must never be
> presented as if it were one.
- [x] **Signature library** — done 2026-12-28, see the snapshot. Store scanned signature images (PNG with
      transparency) in the config dir, alongside recent files, bookmarks and
      OCR languages, with the same atomic-write policy.
- [x] **Place a stamp** — done 2026-12-28, see the snapshot. Pick one from the library, then click or drag on
      the page to position and size it; works on any page.
- [x] Reuses the image embedding built in Phase 7 (`images.rs`), but
      **inserting** a new XObject and its placement rather than rewriting an
      existing one — including the `/SMask` path, which is what makes a
      scanned signature sit on the page without a white box around it.

### Phase 13 — Text box typography
Asked for by the user on 2026-11-16 ("can't we select a system font?") and
deliberately scheduled rather than squeezed in: it changes how a text box is
*written*, not just how it is picked. (What already exists is different —
Phase 7's text *replacement* embeds the matching system font automatically;
text boxes have always been base-14 Helvetica.)
- [x] **Font choice for text boxes** — done 2026-12-28, see the snapshot. A family picker (installed fonts via
      `fc-list`, the CLI-subprocess pattern of `fc-match`), stored per box
      and as a tool setting. The writer embeds the chosen font through the
      existing `substitute_font.rs` machinery (subsetted Type0/Identity-H +
      `/ToUnicode`) in the `/AP` stream's resources; wrapping takes advances
      from `system_font.rs` (ttf-parser) instead of the Helvetica AFM table;
      the preview and the typing box use the same family. **This also lifts
      the WinAnsi limit** (Greek, Cyrillic, CJK become writable) — the `?`
      replacement in `commit_text_box` and the "can only be deleted" rule
      for foreign boxes should shrink accordingly. Needs `FreeText` to carry
      a font, `/DA` to name it, and `free_text_content` to read it back.
- [x] **Styled runs inside one box** and **underline** — done 2026-12-28, see
      the snapshot. Font, bold, italic, underline and colour per word; one size
      per box.
- [x] **Bold / italic** — done 2026-12-28, see the snapshot. Through the
      family's own faces, not synthesized.
- [x] **Resize handles** on a selected text box, and on a stamp placed this
      session — done 2026-12-28, see the snapshot. **Phase 13 complete.**

### Phase 17 — Interface redesign (complete)
Asked for by the user on 2026-12-28: the interface must follow recognised
recommendations such as ISO 9241-110. It goes first because Phases 14–16 all
add controls, which would otherwise be built twice.
**The specification is `docs/redesign/REDISENO_UI.md`** (the user's document,
in Spanish; its text wins over the mockups beside it, which are git-ignored
because they show a private document). Its rules bind: one step at a time, each
ending with its acceptance criteria, screenshots and a stop; no function may be
lost; never claim that the app "complies" with WCAG or ISO.
- [x] **Step 0. Audit, no code** — `docs/redesign/AUDITORIA.md` (inventory,
      checked hypotheses, risks), approved 2026-12-28. **The decisions D1–D8 are
      in section 12 of the specification and win over the rest of it.** In short:
      main bar 44 px, menu + bar at most 84; floating notices instead of the
      status bar; a selected annotation shows its tool's options; the typing box
      stays open while the focus is in the options bar; OCR moves to the Tools
      menu plus a one-time notice; Preferences (Ctrl+,); three thumbnail sizes;
      "Reset pages" becomes "Restablecer orden y páginas…", with a confirmation.
      Work happens on the branch `rediseno-ui`.
- [x] **Step 1. Visual base** — done 2026-12-28 on `rediseno-ui`, see the
      snapshot. `theme.slint`, SVG icons, reusable controls, light and dark,
      automatic contrast test.
- [x] **Between 1 and 2: menu (D5)** — the toolkit's menu cannot be opened from
      the keyboard; ours can. Done 2026-12-28, see the snapshot.
- [x] **Step 2. Layout** — done 2026-12-28 on `rediseno-ui`, see the snapshot.
- [x] **Step 3. Search bar, Organize, error prevention** — done 2026-12-28 on
      `rediseno-ui`, see the snapshot.
- [x] **Step 4. Keyboard and accessibility** — done 2026-12-28 on `rediseno-ui`,
      see the snapshot; the user tried it with Orca on 2026-12-29.
- [x] **Step 5. Texts and sharpness** — done 2026-12-29 on `rediseno-ui`, see the
      snapshot. Approved by the user the same day, with Orca, accents and a saved PDF
      in another reader tried; then reviewed ("Final review") and merged into `main`.

### Phase 16 — Usability and accessibility (what is done)
- [x] **Single-key tools** — done 2026-12-28; see the snapshot.
- [x] **Tooltips** on the toolbar buttons, naming the action and its key.
- [x] **Shortcut list** — a panel with every shortcut, opened with "?" or F1.
- [x] **Keyboard and screen-reader pass** — every control without the mouse, visible
      focus, names, roles and states.
- [x] **Switch to turn single keys off**, for people who press
      keys by accident or use voice input (WCAG 2.1.4).

### Notes for what is in the roadmap
Decided or found out beforehand, to be read when each one starts. The scope is confirmed
then.
- *Text for screen readers*: start with one accessible element per line. Pages are
  pictures today.
- *Selecting with the keyboard*: a caret in the document. Today only a search match can be
  marked without a mouse.
- *Only the visible area*: a page is rasterized whole, up to 128 megapixels, and its
  neighbours up to 32: an A0 plan stays under 1.5 GB but is stretched beyond some 300 %.
  `render_region` / `render_into` already draw a part of a page.
- *Advanced search*: a sidebar tab with every hit, its page and the text around it; whole
  document, current page or a range; pages searched off the UI thread and cancelled by a
  new query (own Poppler document, the `render_worker` pattern), which search-as-you-type
  needs; `FindFlags::MULTILINE` for phrases across lines, where `SearchHit` must hold
  several rects. Regular expressions are optional: Poppler has none, so they need a
  `regex` dependency and mapping back to rects; decide once the rest is in use.
- *Configurable shortcuts*: every one, two-key sequences included, with a way to restore
  the defaults (one and all) and a warning for keys in use; kept in the config dir. Needs
  one table of actions and keys in Rust for the menu, the key handler, tooltips and the
  list; check first whether Slint can take a `keys` value built at run time.
- *Custom colours*: a "+" swatch opens a picker (hex field plus sliders or an area; check
  what Slint offers), also when recolouring and for text boxes; kept per kind in
  `markup-settings`, with a way to remove one. The writer takes any `Rgb`, but loading
  rejects colours outside the palette and the active one is stored as a palette *index*:
  both must change.
- *Fuzzing and reference images*: `cargo-fuzz` for `text_edit`, `forms` and `images`;
  `tests/golden/` is empty.
- *Reflow*: essentially half a word processor, and even Acrobat does it imperfectly. Do
  not attempt early.

### Add-ons
Written down on 2026-12-29 by order of the user. **Do not program, prepare or propose any
of them until the first public version is published.**
- Add-ons: only official ones of this project, installed from the software store or the
  package manager. The reader does not download them.
- Those that need the network are separate programs. The reader stays without access to
  the Internet.
- *Revocation add-on*: when a certificate cannot be checked, the signatures window shows
  it only as a suggestion. It says explicitly, before installing it and before each
  query, that it needs the Internet, which server it will ask, and that the issuer could
  know that this signature is being checked. It never asks by itself, it is given only
  the certificates and the signing date, and without an answer the signature stays "not
  checked".

---

## Current phase
**Phases 1–12 complete** (Phase 6 lacks only signature *creation*, Phase 7
only reflow editing — both undecided). Phase 8 (Interface
foundation) and **Phase 9 (Printing)** both finished 2026-07-22. **Phase 10
(Markup toolkit) was done in five steps**: step 1 (markup model + highlight colours)
and step 2 (underline / strike-through) done 2026-11-15, followed the same
day by a **usability pass** requested by the user (background rendering,
redo, shortcut overhaul — see its snapshot at the end of this section);
steps 3–5 (free-text boxes; select and delete annotations; move / re-edit
text boxes and recolour markup) done 2026-11-16 — **Phase 10 is complete.
Phase 11 (hyperlinks with destination previews) was then done the same
week at the user's request; the search match options followed on 2026-12-28.
**Phase 12 (signature stamps) was completed on 2026-12-28.**
**Phase 13 (text box typography) was completed the same day.** **Phase 17
(interface redesign) was completed and approved on 2026-12-29.** What comes next is in `ROADMAP.md`. None of Phase 10's on-canvas
interactions have been clicked through by Claude; the user tests them. Forgejo Actions CI workflow written but needs a runner
registered.
**Audit 2026-11-15:** this file was checked against the code — build and
clippy clean, 210 tests green (274 after Phase 11 hyperlinks); **`v0.1.0` was tagged and published
2026-11-15** (see "Release history" in the Git note below).
Architecture snapshot: `pdf-core` holds the abstractions (`PdfDocument` trait
with `page_count`/`page_size`/`render_page`, `RenderedPage` RGBA8, `PdfError`);
`pdf-render` implements them (poppler-rs 0.26 + cairo-rs 0.22, ARGB32 → tight
RGBA8 over white). App state: `app::AppState` (open `Document` — which caches
all page sizes at open —, 0-based `current_page`, `ZoomMode` {FitPage default,
FitWidth, Manual}, zoom clamped [0.1, 8.0], step ×1.25) behind
`bindings::SharedAppState` (Rc<RefCell>, UI-thread only — Poppler is
thread-affine).
**Continuous scroll** (done): the canvas is a `Flickable` page column driven by
a `[PageSlot]` model (white placeholders sized from `app::PageLayout`, pure
layout math with unit tests). `bindings::ViewCache` renders lazily — visible
range ± `RENDER_MARGIN = 2` pages — and evicts anything further, so memory
stays bounded on large documents. Current page derives from the viewport
center; prev/next scroll to the page top; zoom/fit rebuild the column and
re-anchor to the current page; fit modes relayout on resize (guarded by
`SCALE_EPSILON` against redundant renders). `PAGE_SPACING = 10.0` must match the thumbnail column padding/spacing in
`ui/sidebar.slint` (the main canvas takes *all* geometry from `PageLayout`
since the spread refactor — no mirrored constants there).
**Thumbnails sidebar** (done): `ui/sidebar.slint` (160px, collapsed when no
document) shows a lazy thumbnail column reusing `PageSlot` +
`PageLayout::from_heights` (per-page scale, fixed `THUMBNAIL_WIDTH = 120`,
zoom-independent — rebuilt only on document change, band ±8, evicted beyond).
Click jumps to the page; the current page is highlighted and auto-kept in
view. `PageSlot` and the page column now live in `ui/canvas.slint`
(`PageCanvas`), shared by both columns.
**Text search** (done): `PdfDocument::find_text` (case-insensitive, per page)
returns `PageRect`s in points with **top-left origin** — `pdf-render/text.rs`
flips Poppler's bottom-left PDF coords. `AppState::run_search` walks all pages
(sync, capped at `MAX_SEARCH_HITS = 1000`), starts at the first hit on/after
the current page; next/previous wrap. Highlights are a flat
`[SearchHighlight]` model drawn in viewport coordinates over the page column
(x mirrors the page-row centering formula; rebuilt on zoom/relayout); the
current hit is orange, others yellow; jumping centers the hit vertically.
Search UI lives in the toolbar (LineEdit, Enter submits, emptying clears);
corpus `text.pdf` has Helvetica text for search tests. (210 tests across the workspace as of 2026-11-15.)
**UX fixes** (post-review): the window opens maximized (`set_maximized(true)`
in main.rs; the layout overrides the Window's own preferred size, so the
canvas carries `preferred-width/height` as fallback — restoring the previous
session's size is planned for the config persistence of the recent-files
task). Scroll rendering is **debounced** (`SCROLL_RENDER_DEBOUNCE = 120ms`,
`slint::Timer` per column in `ViewCache`; closures hold a Weak cache to avoid
an Rc cycle): flinging over many pages shows placeholders and never blocks on
Poppler, Evince-style; the page indicator still updates live on every scroll
event (`update_current_page_indicator`, pure arithmetic).
**Recent files** (done; pinning + missing-file handling added 2026-07-19):
`app/src/recent.rs` — plain-text storage at
`<config>/openpdfreader/recent-files` via the `dirs` crate, one entry per
line in display order: **pinned entries first** (line prefix `*\t`), then
plain paths, each block most recent first (pre-pinning bare-path files
load as all-unpinned). `MAX_RECENT_FILES = 10` caps *unpinned* entries
only — pinned ones are never evicted. Atomic writes (tmp + rename); paths
canonicalized for dedup on `add` (NOT on `remove`/`toggle_pin` — the file
may be gone, exact match against the stored entry); a failed write never
blocks. `RecentFile {path, pinned}`; `add` keeps an entry in its block,
`toggle_pin` moves it to its new block's front. UI: start-screen rows get
a hover/always-on-pinned **📌 toggle** (top of the list = pinned block);
**clicking a recent whose file no longer exists** shows an
`rfd::AsyncMessageDialog` warning ("deleted, moved or unavailable drive")
and removes the entry, instead of failing into the status bar — existence
checked at click time. `bindings::open_document_at` is the shared open
path (dialog, recents, future CLI arg). Window-size persistence can reuse
this config dir when tackled.
**Keyboard shortcuts** (done): a root `FocusScope` in `app.slint`
(`forward-focus` from the Window) handles ←/PageUp and →/PageDown
(prev/next page), ↑/↓ (scroll step, `SCROLL_STEP = 60px`, clamped in Rust),
+/− (zoom), Ctrl+F (focus search via `ToolBar.focus-search()`), Ctrl+O (open
dialog), Esc (refocus the document from the search field — unhandled keys
bubble up from the LineEdit). Note: `Key` is a Slint builtin namespace, NOT an
import from std-widgets. Slint gotcha: a `Flickable` without an explicit
`height` gets a compiler-forwarded `max-height` = its content height, which
propagates up and caps the whole window layout (a 1-page document rendered
thumbnail-sized). The canvas Flickable therefore carries explicit
`width/height: parent.*` (the std-widgets ScrollView pattern); the sidebar
lists are actual `ScrollView`s (visible scrollbars), which handle this
internally. Focus returns to the document only via Esc/Ctrl+F
(clicking the canvas does not move focus — Slint focus follows FocusScopes).
**Text selection & copy** (done, first Phase 3 item — Phase 2's CI item was
deferred by user decision): `PdfDocument::select_text(page, start, end)` →
(text, rects) via poppler `selected_text`/`selected_region` at Glyph level,
4x region scale for quarter-point precision. Coordinate note: poppler's
*selection* APIs use top-left origin (verified by test) — only `find_text`
returns bottom-left. Drag on the canvas selects (TouchArea over the Flickable
viewport; wheel still scrolls, drag-panning intentionally given up, as in
Evince — the canvas Flickable is `interactive: false`, otherwise it steals
the drag from the TouchArea and `moved` never fires); selection is single-page (v1), anchored to the page where the drag
started. Ctrl+C copies via `arboard` (Slint has no clipboard API); Esc or a
new press clears; overlay rebuilt on zoom like search highlights.
`ViewCache.content_width` mirrors the UI's viewport-width floor for
viewport→page x mapping.
**Table of Contents panel** (done): `PdfDocument::outline()` returns a *flat
pre-order* `Vec<OutlineEntry {title, page: Option<usize> (0-based), depth}>`
— flat + depth avoids recursive Slint components. Extraction in
`pdf-render/src/outline.rs`: poppler-rs 0.26 does not bind
`poppler_index_iter_get_action` (and its safe `IndexIter::new` is unsound —
C returns NULL for outline-less documents), so the walk uses raw
`poppler::ffi` calls; **all crate `unsafe` is confined to that module**
(`#![deny(unsafe_op_in_unsafe_fn)]`), named destinations resolved via
`poppler_document_find_dest`. `app::Document` caches the outline at open.
UI: the sidebar grows a 2-tab bar ("Pages"/"Contents") only when an outline
exists; contents rows indent by `depth * 12px` (depth clamped ≤ 8), entries
without an in-document target are muted and inert; click jumps via
`set_current_page` + scroll. Tab state is view-only Slint state
(`sidebar-tab` alias, reset to 0 by Rust on open). Corpus `outline.pdf`
(2 levels; "Section 2.1" uses a *named* dest through the catalog `/Dests`
dictionary — pins name resolution).
**Bookmarks / favorites** (done): user-created page bookmarks, per document,
persisted across sessions (Okular-style; distinct from the PDF outline).
`app/src/bookmarks.rs`: `Bookmarks` — `BTreeMap<PathBuf, BTreeSet<usize>>`
(deterministic order), stored as `<0-based page>\t<path>` lines at
`<config>/openpdfreader/bookmarks`, same policies as recent.rs (atomic
tmp+rename, canonicalized keys, failed writes logged, never blocking; a
toggle's in-memory change survives a failed write). `AppState::new` now takes
`(RecentFiles, Bookmarks)`. UI: toolbar ★/☆ button + **Ctrl+D** toggle the
current page; the sidebar tab bar is now always visible with a third "★" tab
(glyph label — three tabs must fit 160px; "Contents" still only when an
outline exists) listing "Page N" rows — click jumps, hover reveals a ✕ that
removes without jumping; empty tab shows a Ctrl+D hint. The toolbar star is
synced in `update_current_page_indicator` (the single choke point for page
changes). Stale bookmarks past the document's end stay in storage but are
filtered from the view (`document_bookmarks`).
**Highlight annotations** (done — Phase 3 complete): the write path begins.
New crate `pdf-write` (lopdf 0.44 — CLAUDE.md's 0.34 was stale, verified on
crates.io): the single public entry point is now
`save_with_edits(source, target, &Edits)` with `Edits {highlights,
rotation, page_order}`, all-optional defaults (lib.rs holds the load →
edit → temp/verify/rename plumbing; `annotations.rs`, `pages.rs` and
`rotation.rs` are in-memory edit passes applied in that order — highlight
page indices refer to the *source* order). It appends `/Highlight` annots (QuadPoints in the de-facto Acrobat order
TL,TR,BL,BR; `/C` yellow; `/F` print; no appearance stream — viewers
generate it), writes to a **sibling temp file, re-parses it as verification,
then atomically renames**; the source file is never touched. Coordinate
flip: project rects (top-left, crop-box relative) → PDF space via inherited
CropBox/MediaBox (bounded /Parent walk; page /Rotate ignored at the time — fixed 2026-11-15, see the Phase 10 step 1 snapshot; was a known
simplification). `pdf_core::Highlight {page, rects}` is the shared type.
Round-trip test: Poppler must open/render/search lopdf's output.
App flow: select text → "Highlight" button (enabled with selection) or
Ctrl+H turns the selection into a *pending* highlight (yellow overlay,
`#ffe60055`, below selection/search overlays; selection is consumed);
"Save As…" (Ctrl+Shift+S; also Save / Ctrl+S — see the Save snapshot,
enabled when pending exist) → rfd save dialog (suggests
"<stem> (highlighted).pdf") → writes the copy **and opens it** (pending
list resets, highlights render natively via Poppler). Pending highlights
are cleared on document change (they belong to the doc they were made on).
Write runs sync on the UI thread (same known simplification as rendering).
**Full-screen presentation mode** (done, first Phase 4 item): toolbar
"Present" or **F5** toggles; **Esc** leaves (checked before the
clear-selection Esc behavior); opening a document always drops back to the
reading view. Implementation: a conditional black overlay in `app.slint`
drawn *above* the regular UI (which keeps its state — search text, scroll —
for the return), showing one `presentation-image` with `image-fit: contain`;
Rust (`update_presentation_page`) renders the current page at screen-fit
scale (logical pixels via `window.size()/scale_factor()`, uncached — one
page at a time). `slint::Window::set_fullscreen` drives fullscreen; the
resize it triggers lands in `canvas-resized`, which re-renders the
presented page. Keys while presenting: ←→/PgUp/PgDn as usual, ↑/↓ and
Space change page instead of scrolling (`page_changed` routes prev/next to
the overlay instead of scrolling the hidden column). The `presentation`
flag is view-only Slint state read back via `get_presentation()`.
**Two-page spread mode** (done): checkable toolbar "Dual" button
(`dual-mode` two-way property; `AppState.spread: SpreadMode {Single, Dual}`
is authoritative, kept across documents). Book-style rows: cover alone,
then pairs 2-3, 4-5 (`dual_partner`); fit modes fit the whole row.
**Layout refactor underneath**: `PageLayout` now yields absolute
`PagePlacement {x,y,w,h}` per page (rows centered in a content block of
`content_width`; pages centered vertically within their row) and the canvas
positions pages absolutely inside the Flickable (no more VerticalLayout;
`viewport-height` is explicit from `content-height`). The single
`content-offset = (viewport-width - content-width)/2` in `canvas.slint` is
the only centering the UI does; overlay structs (`SearchHighlight`,
`SelectionRect`) carry content-block coordinates precomputed in Rust — the
old per-page centering formula and `ViewCache.content_width` are gone
(`ViewCache::content_offset` is the inverse mapping for input).
`PageSlot` gained x/y (sidebar ignores them). Selection anchoring uses
`layout.page_at_point(x, y)` (nearest page — tells spread pages apart);
`page_at(y)` still derives the current page (first page of the row).
**Sidebar scrollbars + Ctrl+wheel zoom** (done, user-requested polish):
the three sidebar lists (thumbnails / contents / bookmarks) are std-widgets
`ScrollView`s — visible scrollbars, wheel scrolling, thumbnails keep
drag-flick via `mouse-drag-pan-enabled` (`scroll-y <=> viewport-y` alias
unchanged, so lazy thumbnail rendering still works). Ctrl+wheel on the
canvas zooms (TouchArea `scroll-event` checks `event.modifiers.control`,
plain wheel is `reject`ed through to the Flickable) — **anchored on the
cursor**: the document point under the pointer stays put vertically
(`page_at_point` + rel offset captured before relayout, scroll restored
after), unlike the +/− buttons which re-anchor to the page top.
**Page rotation** (done — **per-page** since 2026-07-20; was whole-document):
non-destructive view rotation in clockwise quarter turns, per page, + baking
it into a saved copy. `pdf_core::Rotation {R0, R90, R180, R270}` carries the
shared geometry: `apply_to_size`, `apply_to_rect` (unrotated page space →
rotated view, both top-left) and `unapply_to_point` (the inverse, for input
mapping) — unit-tested in pdf-core. `render_page` (trait + all impls) takes a
`Rotation`; the renderer swaps the surface axes and prepends a cairo
translate+rotate, so rotation costs nothing (pixel-pinned test on
minimal.pdf's black half). App: **`AppState.rotations: Vec<Rotation>`
indexed by *original* page** (reset to all-R0 on document change — a saved
rotation shows up natively instead); `page_rotation(original)` reads one,
`rotate_pages(&[original], clockwise)` turns a set, `any_page_rotated()`
drives Save-As enablement, `page_rotations_edit()` collects the non-R0 pages
as `Vec<pdf_core::PageRotation {page, rotation}>` for the writer. Every
render/overlay/size call is keyed by the page's own rotation:
`rotated_page_sizes()` (enumerate → `page_rotation`), `rotated_page_size`,
`display_page_sizes`, `effective_scale` (current row), the canvas/thumbnail/
grid/presentation/export renders, and all text overlays (search/selection/
pending highlights each apply `page_rotation(that page)`). Text geometry
**stays in unrotated page space**; `viewport_to_page_point` clamps in view
space then unapplies the page's rotation — search, selection, copy and
highlighting all work per-page-rotated. **Which pages turn**: reading-mode
toolbar ⟲/⟳ + **Ctrl+←/→** rotate the **current page**; organizer-mode
⟲/⟳ rotate the **whole selection** (no-op with an empty selection). Both go
through `wire_rotation` (checks `get_organizer()`), then `rotation_changed`
relayouts (a rotated page's aspect changes) + re-anchors / refreshes the
grid. "Save As…" enables on pending highlights OR any page rotation
(`view-rotated` synced in `refresh_view` via `any_page_rotated()`) and calls
`save_with_edits`. Write side (`pdf-write/rotation.rs`):
`add_rotations(document, &[PageRotation])` writes `/Rotate = (inherited +
delta) % 360` on each listed **source** page (1-based lookup via
`get_pages()`; bounded /Parent walk for the inherited value; content
untouched), applied **before reorder** in the pipeline (highlights → OCR →
rotations → reorder → merge) so a page's rotation travels with it and
reorder's materialize leaves the now-explicit /Rotate alone. Round-trip
tests: per-page /Rotate values, accumulation across saves, rotation+reorder,
highlights+rotation, and rotation confined to the primary on merge.
**Page export as image** (done): toolbar "Export…" / **Ctrl+E** saves the
*current page* as PNG or JPEG. `app/src/export.rs` (pure app logic, no UI):
`EXPORT_DPI = 300` (fixed; print standard, raised from 150 by user request
2026-07-19), `ExportFormat::from_path` picks
the format from the extension case-insensitively, `resolve_target` defaults
unknown/missing extensions to PNG *appending* ".png" (save dialogs don't
enforce extensions on every platform), `export_page` encodes RGBA8 into a
sibling temp file then atomically renames (JPEG at quality 95 via `to_rgb8`
— pages are opaque, alpha drop is lossless; PNG keeps RGBA). New dependency
`image 0.25` with `default-features = false, features = ["png", "jpeg"]`
(verified 0.25.10 on crates.io). The export renders with the current view
rotation applied (what you see is what exports) and pins the page at click
time; render+encode run sync on the UI thread (same known simplification).
rfd flow mirrors "Save As…": suggested "<stem> - page N.png", errors land
in the status bar, no state borrow across await. Tests: format/extension
resolution, PNG round-trip through the image crate (pixel-pinned on
minimal.pdf), JPEG near-black tolerance + R90 dims, failed export leaves
no temp file.
**Page reordering** (done): drag a thumbnail in the sidebar to move the
page; "Save As…" writes the new order. **Live-preview model** (user
request 2026-07-19, replacing a first sidebar-only staging): the *whole
view* follows the pending order (`AppState.page_order`, `page_order[j]` =
original index at display position j; identity until touched, reset on
document change) — the canvas is a live preview of the saved result.
**Two index spaces**: `AppState.current_page` is a *display position*;
engine calls (render/find_text/select_text/page_size) and persisted state
(bookmarks, `Highlight.page`, `SearchHit.page`, outline targets) use
*original* indices; `original_page()` / `order_position()` map between
them, `display_page_sizes()` feeds both layouts. Concretely: layout+render
walk display order; fit scales use the page displayed at the current
position; search *collects* hits in display order and `run_search` starts
from the current position (`resync_search_order` re-sorts an active
search after a drop, keeping the current hit); overlays place rects at
`placement(order_position(hit.page))`; selection hit-tests a position,
selects on its original; bookmarks list/jump as positions but store
originals (rows map back on ✕); outline clicks jump to
`order_position(target)`; presentation/export render the original behind
the current position (export filename/status use the position). On drop
the viewed *page* is followed to its new position (canvas re-anchors).
Toolbar "N / M" shows positions — exactly the saved result's numbering.
Drag UX: the per-thumb TouchArea
distinguishes click from drag by a 6px threshold (pointer-event down/up +
moved; no `clicked` handler), reports column-coordinate y (`row.y +
mouse-y` — same space as the mirrored Rust `thumb_layout`); Rust tracks
`ViewCache.thumb_drag` (from, insertion target via slot midpoints), dims
the dragged slot (`dragged-thumb`) and drives a `drop-indicator-y` line
(hidden on no-op targets); drop commits `move_page(from, to)` (insertion
semantics). The sidebar highlight is back to the plain `index + 1 ==
current-page` comparison — both columns live in display space, no mapping
property needed. **Thumbnail drag-panning was traded for reorder-drag**
(wheel + scrollbar still scroll; no edge auto-scroll while dragging —
revisit).
Write side (`pdf-write/src/pages.rs`): validates the permutation, then
**flattens the page tree** — root /Kids in new order, /Count, every page
re-parented to root — after **materializing inheritable attributes**
(Resources/MediaBox/CropBox/Rotate, PDF 32000 7.7.3.4) onto pages that
inherited them (bounded /Parent walk); orphaned intermediate nodes remain
as unreachable objects. Corpus `inherited.pdf` (nested tree, MediaBox +
Rotate 90 on an intermediate node) pins exactly that. Save order:
highlights → reorder → rotation, so highlight indices target source pages
and travel with them (round-trip test). Save As enablement/suffix/status
gained the reorder case ("(reordered)" when it is the only edit).
**Page deletion & extraction** (done — Phase 4 write-path features rest on
one mechanism): `Edits.page_order` now means **pages to keep, in order** —
a subset deletes the rest, and pdf-write's flatten generalizes from
permutation to any distinct in-range subsequence, calling lopdf's
`prune_objects()` when pages were dropped so deleted/extracted copies
don't carry the whole source (test pins that dropped Page objects are
gone). **Deletion** (live preview like reordering): hover ✕ on a
thumbnail (hidden on the last remaining page — a PDF needs ≥ 1) or
**Delete** key (current page); `AppState::delete_page(position)` removes
the entry, keeps the viewed page/neighborhood in view, and drops
dependent pending state (that page's pending highlights, the selection,
its search hits — search dies if emptied); persisted bookmarks stay in
storage, their rows just hide (`order_position` returns `Option`; `None`
= deleted → overlays/outline rows/bookmark rows skip). Toolbar **"Reset"**
(enabled on any page-set edit) restores the document's set+order and
keeps showing the viewed page — the mis-click safety net in lieu of undo.
"Save As…" suffix: "(edited)" when pages were deleted, "(reordered)" for
pure moves. **Extraction**: toolbar "Extract…" saves the *current page*
alone as a new PDF — literally `save_with_edits` with a one-page
keep-list; the extracted copy is deliberately **not** opened (pending
edits on the open document survive). Multi-page extraction (ranges,
multi-select) is future polish. `resync_search_order` sizes its lookup by
the *document's* page count, not the (possibly shortened) order — indexing
by original would overflow after a deletion.
**Merge multiple PDFs** (done — Phase 4 complete): toolbar "Merge…" →
multi-select picker ("PDFs to append") → save dialog ("<stem>
(merged).pdf") → the merged copy opens, like "Save As…". Pending edits
ride along: the result is *the current view* (highlights, rotation, page
set/order) plus the appended files verbatim. `Edits.merge_with:
Vec<PathBuf>`; pipeline order highlights → reorder → rotation → **merge
last**, so per-page edits never leak onto appended pages (pinned by
test). `pdf-write/src/merge.rs`: per appended file — load, materialize
inheritable attributes *before* import (the pages leave their inheritance
chain behind; reuses `pages.rs` helpers, now pub(crate)), 
`renumber_objects_with(primary.max_id + 1)` + `max_id` bump (the lopdf
merge recipe — imported objects stay consistent, no id collisions),
extend `objects`, attach pages to the primary's root (/Parent + append to
/Kids following an indirect array if present + root /Count = leaf count;
mixing Page refs next to a still-nested primary tree is valid). Imported
catalogs/old trees are pruned. Tests: 3+1+2-page merge with text layers
surviving renumbering, inherited MediaBox/Rotate carried over on import,
rotation+reorder confined to the primary, missing source fails naming the
file and leaves no target.
**Image-only page detection** (done — Phase 5 begins): the OCR-candidate
signal. `PdfDocument::is_image_only(index)`: at least one raster image
AND no extractable text (whitespace-only counts as none — scanners emit
stray blank glyphs); a blank or *vector-only* page is not a candidate
(known simplification: text converted to outlines won't be flagged).
Implementation in `pdf-render/text.rs` via safe poppler-rs bindings
(`Page::text` + `Page::image_mapping` — no ffi needed). `app::Document`
caches the per-page flags at open (`is_image_only`, `image_only_count`).
UI: opening a document with candidates appends "— N page(s) without a
text layer (OCR candidates)" to the status path; an amber **"No text
layer"** toolbar indicator follows the current page (synced in
`update_current_page_indicator` + the presentation branch, mapping the
display position to its original page). Corpus `scan.pdf`: p1 raster
image without text (2x2 RGB XObject scaled to the page), p2 Helvetica
text, p3 entirely blank — pins image+no-text vs text vs blank; a
minimal.pdf check pins vector-only ≠ scan. The OCR action itself is the
next task (tesseract enters there, not here — no new dependencies yet).
**OCR via Tesseract** (done): new crate `pdf-ocr` (leptess 0.14; the
third engine, behind the same clean-separation rule — no PDF structures
in it). `recognize(&RenderedPage, scale, languages)` → `Vec<OcrWord
{text, rect}>` in page points: RGBA8 → in-memory PNG →
`set_image_from_mem` + `set_source_resolution`, output parsed from
**hOCR** (`get_hocr_text`) by a dependency-free parser (pure fn, unit
tested without the engine; words under confidence 30 or degenerate boxes
dropped; nested markup stripped, entities unescaped).
`DEFAULT_LANGUAGES = "spa+eng"`, callers fall back to "eng" on Init
errors. Real-engine integration test renders corpus text.pdf at 300 dpi
and checks words + geometry. **Invisible text layer**
(`pdf-write/text_layer.rs`, the OCRmyPDF pattern): render mode 3 text in
a shared Helvetica/WinAnsiEncoding font (resource name `OpenPdfReaderOcr`;
Latin-1 covers Spanish, unmappable glyphs drop per-glyph), each word
stretched onto its box via `Tz` (approx. 0.5 em/glyph — no real metrics,
known simplification), baseline at box bottom; the page's original
content is wrapped `q…Q` via a prefix stream so a scan's unbalanced
transform cannot drag the layer along; /Resources materialized first
(never mutate a shared ancestor), /Contents normalized to an array.
**Content streams are raw bytes** — pushing WinAnsi bytes through a Rust
String re-encodes them as UTF-8 and corrupts the text (found the hard
way; ñ became Ã±, and Poppler could even segfault on the result).
`Edits.ocr_text: Vec<PageText>` applies before reorder (source indices,
travels with its page — tested). App: `AppState.ocr_texts` staging
(per-page replace on re-run, cleared on doc change, dropped with deleted
pages), toolbar **"OCR" button** on image-only pages (replaces the plain
indicator; becomes "OCR ✓" once staged), sync 300 dpi recognition on the
UI thread (batch/async is the later roadmap task), "Save As…" gains the
`has-pending-ocr` enablement, "(searchable)" suffix and status part;
merge carries staged OCR too. Round-trip tests (no Tesseract needed —
fabricated words): find_text/select_text hit the layer at its boxes,
`is_image_only` flips false, the scan still renders, Latin-1 survives,
specials escape, out-of-bounds fails clean.
Known simplifications to revisit: rendering is synchronous on the UI thread
(scrolling fast through heavy pages will hitch; candidate for async render
jobs); (screen scale: handled since 2026-12-28, see `app::raster_scale`);
fit scales derive from the *current* page, so mixed-size documents shift
slightly when the anchor page changes.
Git: the repository is `OpenProjects/OpenPdfReader`, on a self-hosted **Forgejo**
(moved there on 2026-12-30): `ssh://git@edjmir.com/OpenProjects/OpenPdfReader.git`.
**Branches are pushed to the project**, not to a fork, and **always through the ssh URL**.
`main` is protected: changes go in by pull request (see "How we work").
**Release history (2026-11-15):** the repository was *restarted with one clean commit*
before going public, because the early history contained a third-party paper that cannot be
redistributed. That history is not public: never push it to this repository. `v0.1.0` is the first
tag, made on the commit that dates the changelog; a release is a signed-off
annotated tag (`git tag -a vX.Y.Z`) plus a Forgejo "Release" page whose notes
are the changelog section — source archives are generated by Forgejo, there
are no binaries yet (Linux = build from source; Windows/macOS unsupported). **Forgejo Actions** CI workflow written
(`.forgejo/workflows/ci.yml`, Linux build+clippy+test with all system deps)
but **not yet green — no Forgejo Runner is registered on the instance**
(user, 2026-07-20). Windows + macOS CI jobs remain deferred.
**Phases 3, 4 and 5 are complete** (Phase 5 finished 2026-07-19).
**Language pack selection** (done): the OCR spec is user-chosen, not
hardcoded. `pdf_ocr::available_languages()`: `*.traineddata` stems from
the **first** tessdata dir that has any (mirroring the engine's single
data dir; `TESSDATA_PREFIX` first, then Fedora/Arch/local/Debian paths),
sorted, `osd` excluded; empty when none found (the engine may still have
a compiled-in path). `app/src/ocr_languages.rs`: `OcrLanguages
{available, selected, storage}` persisted at
`<config>/openpdfreader/ocr-languages` (one code per line, **priority
order** — first is Tesseract's primary; same policies as recent.rs:
atomic tmp+rename, failed writes logged, in-memory change survives).
Invariants: selection never empty (last language can't be untoggled),
deduped, and filtered to installed packs on load — fallbacks: default
spa+eng → defaults ∩ available → first available; with an empty scan the
stored codes are trusted as-is. Toggling on appends (lowest priority).
`AppState::new` now takes `(RecentFiles, Bookmarks, OcrLanguages)`;
`toggle_ocr_language` logs failed persists. UI: next to the OCR button
(same visibility) a **"spa+eng ▾" button** opens a `PopupWindow`
(`close-on-click-outside`) with a `CheckBox` per installed pack (empty →
"No language packs found"); `OcrLanguage {code, selected}` struct,
`refresh_ocr_languages` rebuilds model+label on wire and after each
toggle. `wire_ocr` recognizes with `state.ocr_languages().spec()`; the
eng fallback on Init errors stays, now skipped when the spec already is
"eng". Note: the invisible layer is still WinAnsi/Latin-1 — packs
outside Latin-1 coverage (rus, jpn…) will drop unmappable glyphs
per-glyph (pre-existing simplification, more reachable now).
**Batch OCR with progress UI** (done — **Phase 5 complete**; the first
work moved off the UI thread). No tokio: Poppler is thread-affine, so
the UI thread rasterizes **one page at a time** and hands the pixels to
a short-lived `std::thread` worker running `pdf_ocr::recognize`; results
return through an `mpsc` channel collected by a 100ms poll `Timer`
(state/cache are `Rc`s a worker cannot touch — polling instead of
`invoke_from_event_loop` for exactly that reason). `ViewCache.batch_ocr:
Option<BatchOcr {queue, total, done, words, skipped, spec, sender,
receiver, poll}>` — **dropping the struct cancels the job** (timer dies
with it, receiver closes, the in-flight worker's send fails silently);
the poll closure holds the cache weakly (same no-cycle rule as the
debounce timers). Work list: `AppState::ocr_candidates()` — image-only
pages in the pending view without a staged layer, display order. The
language spec is snapshotted at start (mid-run toggles apply to the next
batch); per-page eng fallback as in single OCR. Robustness: pages
deleted mid-batch are skipped at dispatch *and* discarded on arrival
(`order_position` check); render/recognize failures count as skipped and
the batch continues; opening a document cancels any running batch. UI:
toolbar **"OCR all"** (visible when candidates exist and no batch runs;
per-page OCR + language picker hide during a run) → progress Text
"OCR 3 / 7" + **"Cancel"** button; already-recognized pages stay staged
on cancel. `refresh_batch_ui` is the single sync point (wired into
open, page_set_changed, per-page OCR and the poll); final status
summarizes words/pages/skipped. Known limitation: the per-page
rasterization still hitches the UI briefly (same sync-render
simplification as everywhere else).
**Staged-OCR selection** (post-Phase-5 fix, user report 2026-07-19: "OCR
doesn't make the text selectable"): the *saved* copy was always
selectable right where the words show (pinned by the new real-engine
end-to-end test `pdf-ocr/tests/end_to_end.rs`: renders text.pdf p0 at
300 dpi, embeds it as a hand-rolled image-only scan PDF, recognizes,
writes the layer, then select_text over the recognized word's own box —
pdf-write is now a pdf-ocr *dev*-dependency for it). The actual gap was
the **pending** layer: between "OCR" and "Save As…" the engine sees no
text, so dragging selected nothing. `AppState::update_selection` now
routes image-only pages with staged text to `staged_ocr_selection`:
words intersecting the dragged **rectangle**, in recognition order
(rectangle semantics, not the engine's linear glyph walk — a known
simplification that disappears once the copy is saved and Poppler takes
over). Copy (Ctrl+C) and Highlight work on it unchanged — staged OCR
words can be highlighted before saving.
**Phase 5 is complete.**
**Organizer mode** (done — a PDF Arranger-style enhancement to Phase 4's
page manipulation, user request): a full-window thumbnail grid with
multi-selection for batch reorder/delete/extract. Toolbar checkable
**"Organize"** / **F8** enters; **Esc** or double-click (opens that page
in the reading view) leaves; opening a document leaves it. It is a
*view mode*, not a new save path — everything remains the pending
live-preview (`page_order`), so "Save As…" writes it and "Reset" undoes
it, identical to the sidebar reorder/delete. `ui/organizer.slint`
(`OrganizerGrid` + `GridCell {x,y,w,h,image,selected}`): a `Flickable`
of absolutely-placed cells (canvas pattern — `interactive:false`, a
single `content-offset` centers the block), lazy-rendered like the
thumbnail column. It overlays the reading view inside a new
`content-area` wrapper in `app.slint` (whose size Rust reads via
`organizer-width/height` to lay the grid out). `app::GridLayout`
(pure, unit-tested): fixed `ORGANIZER_CELL_WIDTH = 180`,
`ORGANIZER_SPACING = 16`, row-major wrap by available width, absolute
`PagePlacement` per cell (vertically centered in its row), plus
`visible_range`, `insert_position(x,y)` (row band → horizontal
midpoint) and `indicator(pos)` for the drop line. Selection lives in
`AppState` as display positions (`organizer_selected: BTreeSet<usize>`
+ `organizer_anchor`): `organizer_click(pos, ctrl, shift)` does the
plain/Ctrl-toggle/Shift-range logic (Ctrl+Shift extends without
clearing); `organizer_select_all` (**Ctrl+A**),
`clear_organizer_selection`. Batch ops: `delete_selected_pages`
(**Delete**; descending so positions don't shift; refuses to empty the
document) and `move_pages(&[positions], to)` (drag — moves the whole
selection block if the dragged cell is selected, else just it;
re-selects the landed block and follows the viewed page); both reuse
`delete_page`/the reorder machinery. Any page-set edit *clears* the
selection (positions shifted) — set on `move_page`, `delete_page`,
`reset_page_edits`, `set_document`. "Extract…" in the toolbar's
organizer cluster saves the selection (display order) as a new PDF via
the same one-shot keep-list `save_with_edits` (copy not opened, like
single-page extract). `bindings::wire_organizer` owns the grid cache
(`grid_layout`/`grid_rendered`/`grid` model/`grid_render_timer`/
`grid_drag`), mirroring the thumbnail lazy-render + debounce pattern;
`organizer_page_set_changed` refreshes both the grid and the reading
view underneath so leaving is instant. Organizer-mode ⟲/⟳ rotate the
selection (see the per-page **Page rotation** snapshot — done 2026-07-20).
**Phase 6 — Security in progress** (user decision 2026-07-20: start with
opening protected files, on the read path; qpdf encryption is the next
task).
**Open password-protected files** (done — first Phase 6 item; read path
only, no qpdf yet): opening an encrypted PDF pops a modal password
prompt, unlocks with Poppler, and re-prompts on a wrong password.
`pdf-render`: `PopplerDocument::open_with_password(path, &str)` beside
`open` (shared `open_inner(path, Option<&str>)`); the poppler
`from_file` password arg does the work, and a
`glib::Error.kind::<poppler::Error>() == Encrypted` maps to the new
`pdf_core::PdfError::PasswordRequired` — a *recoverable* variant distinct
from `Open`. Wrong passwords also surface as `Encrypted`, so the retry
path is the same code. `app::Document::open`/`open_with_password` share
`from_poppler` (the size/outline/image-only caching). Flow in
`bindings`: `open_document_at` catches `PasswordRequired` →
`prompt_for_password` (stashes the path in `AppState.password_pending`,
raises the modal); `open_document_with_password` retries — success →
`install_document` (the shared open tail, extracted from the old
`open_document_at`) + closes the modal + clears the pending path; wrong
password → re-prompt with `password-error`; other error → status bar.
`wire_password` wires submit/cancel. UI: a conditional modal overlay in
`app.slint` above everything (dim backdrop swallowing clicks, panel with
a `LineEdit { input-type: password; init => focus() }`, an error line,
Cancel/Unlock); Enter submits, and while it is up the root key handler
swallows all keys (Escape cancels) so the hidden document never reacts.
Corpus `encrypted.pdf`: `text.pdf` AES-256-encrypted (user password
`secret`, owner `owner`) by the qpdf CLI in `generate.py`
(`write_encrypted`, guarded by `shutil.which("qpdf")`, the result checked
in so tests never need qpdf). Tests: pdf-render `encrypted.rs`
(no-password → PasswordRequired, wrong → PasswordRequired, right → opens
+ finds text, plain doc ignores a password), app wrapper + pending-path.
**AES-256 encryption of a saved copy** (done — via the qpdf CLI, no crate;
see the two-engine note for why a subprocess): toolbar **"Encrypt…"** →
password modal → save dialog → an AES-256 protected copy with the pending
edits baked in (the copy is **not** opened — it would only re-prompt).
`pdf-write/encrypt.rs`: `Encryption {user_password, owner_password}` +
`save_encrypted(source, target, &Edits, &Encryption)`. Pipeline reuses
the crate's discipline: `save_with_edits` writes a plain **staging**
sibling (lopdf, verified), then `encrypt_file` runs `qpdf @-` (args —
`--encrypt --user-password=… --owner-password=… --bits=256
[--allow-insecure] -- input tmp` — fed **one per line on stdin**, so
passwords never hit the process list), checks exit status + a non-empty
output, and atomically renames the encrypted temp onto `target`; staging
is always cleaned up, `source` never touched. `--allow-insecure` is added
when owner==user or owner is empty — the app's **single-password model**
(user==owner; distinct owner passwords arrive with the permissions task,
a known simplification). Passwords with newlines are rejected (they'd
split a line-based arg). Missing `qpdf` → a clear "not installed" error.
App: `wire_encrypt` shows the modal (`encrypt-prompt`), validates the two
fields in **Rust** (empty / mismatch → `encrypt-error`, re-show), then
snapshots edits like "Save As…" and spawns the save dialog; both
passwords are the one the user typed. Tests: `pdf-write/tests/encrypt.rs`
(guarded on qpdf presence) — encrypted copy opens only with the password
(round-trips through the new Poppler password API), pending rotation
survives encryption, missing source fails with no target; plus unit tests
for the arg layout / allow-insecure / newline-rejection.
**Editing/re-encrypting an *encrypted* source** (fix 2026-07-20, user
report — "encrypt fails on an already-open encrypted file"): lopdf cannot
parse an encrypted PDF, so any write on an encrypted source (Save As,
Extract, Merge, Encrypt) failed. `app::Document` now keeps the
`password` it was opened with (`Document::password()`); `Edits` gained
`source_password: Option<String>`, and `save_with_edits` first
`encrypt::resolve_source`s the source — qpdf `--decrypt --password=…`
into a sibling temp (a `SourceFile` guard deletes it on drop) when a
password is set — before lopdf loads it. All five write snapshots in
`bindings` pass `document.password()`. The qpdf invocation is shared:
`run_qpdf(&[String])` (stdin `@-`), used by both encrypt and decrypt.
**UI: the modals use a custom `PasswordField`** (`ui/password_field.slint`)
instead of `LineEdit`: Slint's LineEdit clears its password-reveal on
focus loss and does not expose the flag, so this wraps a raw `TextInput`
whose obscuring is an **owned** `revealed` property + an eye toggle — the
shown/hidden state now persists across fields. The root key handler
**rejects** (not accepts) non-Escape keys while a modal is up, so **Tab
traverses** the fields (accepting swallowed it) while document shortcuts
still never fire; Escape cancels.
**CI on Forgejo** (workflow written 2026-07-20): the remote is a
self-hosted Forgejo (not GitHub); `.forgejo/workflows/ci.yml` runs Linux
build+clippy+test with every current system dep (poppler, cairo, glib,
Slint's xcb/wayland/fontconfig, tesseract+leptonica+eng/spa, clang, qpdf).
Not green yet — the user has **no Forgejo Runner registered** (needs one
labelled `ubuntu-latest` + `[actions] DEFAULT_ACTIONS_URL = github`).
Windows/macOS jobs still deferred.
**Permissions** (done — print/copy/modify/annotate restrictions): the
"Encrypt…" button became **"Protect…"** and its modal now carries an
optional open password (+ confirm) and four **allow** checkboxes
(printing / copying / modifying / commenting+forms), all allowed by
default. `pdf_write::Permissions {print, copy, modify, annotate}` (all
`true` = the PDF default) rides on `Encryption`; `build_encrypt_args`
emits only the **deny** flags for what's unchecked (`--print=none`,
`--extract=n`, `--modify-other=n --assemble=n`, `--annotate=n`, `--form=n`) — qpdf leaves the rest
allowed. Key PDF fact driving the UX: **restrictions only bite when the
owner password differs from the user password** (a viewer holding the
owner password ignores permissions). So the **single-password model
split**: when nothing is restricted, plain protection still uses
user==owner (+`--allow-insecure`, unchanged); when *any* box is
unchecked the modal reveals a **permissions (owner) password** (+
confirm) that Rust validates as non-empty, matching, and *different from
the open password*. An empty open password + restrictions = "opens
freely but restricted" (valid, owner≠user). The modal's fields are
bound to root `encrypt-*` properties (reset on open); `wire_encrypt`
reads and validates them (no per-field callback args). Known
simplification: re-editing via the app a file that has **no** open
password but *is* restricted fails (Poppler opened it without a password
so no `source_password` is held to feed qpdf `--decrypt`). Tests:
`build_encrypt_args` emits exactly the denied flags; a real qpdf+Poppler
round-trip asserts `--show-encryption` reports print/extract "not
allowed" while untouched caps stay "allowed" and the file still opens
with the user password.
**Digital signature validation** (done — read & *validate*, never create):
Poppler validates CMS/PKCS#7 signatures through its active crypto backend
(NSS on this machine). `pdf-render/signatures.rs`:
`document_signatures(doc, page_count)` walks each page's
`form_field_mapping()`, keeps the `FormFieldType::Signature` fields and
runs `signature_validate_sync(VALIDATE_CERTIFICATE | WITHOUT_OCSP, …)`
(offline — no OCSP/AIA network). poppler-rs 0.26 doesn't bind the mapping's
`.field` member, so it's read from the raw `ffi::PopplerFormFieldMapping`
struct — the crate's only `unsafe` besides `outline.rs`, confined here.
**Enabling the signature bindings needed poppler-rs feature `v23_8`**
(⇒ poppler-glib ≥ 23.8) and a new `gio = "0.22"` dep (for
`Cancellable::NONE`). `pdf_core` gained `SignatureField`,
`SignatureStatus`, `CertificateStatus`, `CertificateSummary` and a
`PdfDocument::signatures()` trait method (only PopplerDocument implements
it). `app::Document` caches signatures at open (`signatures()`). UI:
`bindings::signature_row` maps each to a `SignatureRow {signer, status,
detail, kind}` — kind 0/1/2 = valid(green)/warning(amber)/error(red);
"valid signature but untrusted/self-signed cert" is the amber middle
case, digest-mismatch/invalid are red. A toolbar **"🔏 Signatures (N)"**
button (only when `has-signatures`) opens a read-only modal listing them;
`refresh_signatures` runs in `install_document`. The wording, the coverage and the
fixtures are of 2026-12-29: see "Final review".
**Phase 6 complete** except **creating** signatures (deferred by roadmap).
Still open: register a Forgejo Runner to get CI green;
Windows/macOS CI jobs.
**Form filling / AcroForm** (done — first Phase 7 item): fill text,
checkbox and choice fields and save a filled copy. **Both reading and
writing use lopdf** (`pdf-write/forms.rs`) — the field read for the panel
and the field written on save are the *same* object, matched by
fully-qualified name, so there's no cross-engine correspondence; Poppler
is used only for the cheap `has_form_fields()` detection at open (a
`PdfDocument` trait method; the signature ffi walk was refactored to
share `page_fields`). `pdf_core` gained `FormField {name, label, kind}`,
`FormFieldKind::{Text{value,multiline}, Checkbox{checked,on_state},
Choice{value,options}}`, and the write side `FormFill {name, FormValue}`.
`forms::list_fields(source, password)` walks `/AcroForm /Fields`
recursively (inheriting `/FT`, joining `/T` into the FQN, recursing into
field-kids, treating a node with no field-kids as terminal); checkbox
on-state is the non-`Off` key of the widget `/AP /N`. Filling is an
`Edits.form_values: Vec<FormFill>` pass (`forms::fill_fields`, applied
first — document-level, order-independent): sets `/V` (text/choice as a
**UTF-16BE hex string**, checkbox as a `/V`+`/AS` Name), drops stale
`/AP` on modified text fields, and sets **`/NeedAppearances true`** so
viewers regenerate the shown value. All lopdf object access is
pattern-based (no `as_str()`-style API guessing). **`list_fields` also
returns each field's `page` + `rect`** (top-left origin, points) — the
widget `/Rect` (bottom-left, from the field dict or first widget kid),
flipped with the page's inherited MediaBox height, page index from
`get_pages()`. **In-canvas editing** (the Evince/Adobe experience,
replacing the earlier panel — user request 2026-07-20 "I couldn't tell
which field was which"): interactive controls are overlaid *on the
pages* at each field's rect. `Document` caches `has_form_fields`;
`install_document` lists the fields once, `AppState` holds the
`form_fields` (positions) + editable `form_values` (seeded from current
values) + a `form_edited` flag. `bindings::refresh_form_widgets` builds
a `[FormWidget]` model exactly like the search/selection overlays
(`page_rotation.apply_to_rect` → `placement(order_position(page))` →
viewport coords), rebuilt with the view (zoom/relayout); `canvas.slint`
renders one control per widget **inside the Flickable, above the
selection TouchArea** (so a field captures its own clicks, selection
works elsewhere). **Evince-style latent widgets with live page rendering**
(user requests 2026-07-20/21 — an always-opaque box hid the info in small
fields, then a *persistent* box still looked pasted-on vs. the native
render): a field shows only a faint blue highlight while idle (the page's
rendered value shows through — a custom `TextInput`'s text is transparent);
a text field turns into a **styled opaque editing box** (white, rounded,
focus-blue border, drop shadow) **only while focused**. On blur, the value
is **committed into the page render**: `commit_form_field` calls the new
`PdfDocument::set_form_field(name, &FormValue)` (Poppler
`text_set_text`/`button_set_state`/`choice_select_item` by the field's
**`name()`** = fully-qualified name, matching lopdf's FQN — *not*
`mapping_name()`, which is the `/TM` export name and usually absent),
evicts the field's page from the render cache and re-renders it, then
rebuilds the widget model. So the filled value appears **natively in the
page**, with no overlay lingering — text edits via
`form-committed(name)` on blur (gated by a local `dirty` flag), checkboxes
and choices commit on their single interaction (the page render then
reflects them; their overlays stay latent, a `✓`/value is never drawn by
us). `TextInput` values are seeded in `init` (not a reactive binding, so
typing isn't reverted; a rebuild re-seeds). Clicking the page outside any
field (`selection-started`) refocuses the key handler, dropping focus from
the widget. Edits fire
`form-{text-edited,checkbox-toggled,choice-selected}(name, …)` (+
`form-committed`), which update `form_values` and set `has-form-edits`;
the Poppler set is display-only (the lopdf write path is the source of
truth for the saved file). There's no separate
save: form edits fold into the **pending-edits model** — "Save As…"
enables on `has-form-edits`, its snapshot carries
`form_values: pending_form_values()`, suffix "(filled)". Corpus
**Radio groups** (done 2026-07-21): a radio group is *one* `/Btn` field
(`/Ff` bit `1<<15`) with a widget kid per option, each with its own
`/AP /N` on-state and rect. `list_fields` emits **one `FormField` per
option** (kind `Radio {on_state, selected}`), all sharing the group's FQN;
`fill_fields` writes `FormValue::Radio(on_state)` by setting the group `/V`
and each widget's `/AS` (its own on-state if chosen, else `Off`).
`AppState::set_form_fields` collapses the options into a single per-name
`form_values` entry (the *selected* option wins over the first Off).
In-canvas each option is a circle drawn (opaque) with a filled dot when it
is the group's selection — **not** the latent+native approach the other
fields use, because Poppler can't be told which option to render without
positional matching; `form-radio-selected(name, on_state)` just records the
value and rebuilds the overlay (no page re-render), and a save+reopen then
shows it natively. Corpus `form.pdf` gained a "gender" group (options
M/F, M selected). `form.pdf` (hand-built AcroForm: text field
"fullname"=World at /Rect [20 60 180 80] + checkbox "subscribe", on-state
"Yes") — pure-Python, no new system dep. Tests: list fields + values +
geometry (incl. the two radio options), fill round-trip (values come back,
Poppler still opens it), radio selection moves the group value,
unknown-name ignored, UTF-16BE string round-trip; the set-by-name path
(`set_form_field` finds "fullname"/"subscribe", not "nope"). Known
simplifications: push buttons skipped; one widget per non-radio field
(multi-widget fields use the first); re-editing a no-open-password
encrypted form fails (same limitation as other writes on such files);
only the *focused* text field shows a plain-white editing box (all other
fields show the native render, except radio which is drawn); the live
commit re-renders the whole page
synchronously on the UI thread (fine per field; same known
sync-render simplification).
**Save / Save As / graceful close** (user request 2026-07-21): the write
flow now has both **Save (Ctrl+S)** — writes the pending edits back onto
the *current* file (temp + atomic rename, honoring the never-in-place-
partially rule since lopdf loads the whole source before overwriting),
then reopens it (so edits are native, pending state resets, and a re-save
never double-applies; the display position is restored — the saved
arrangement is the file's own order, so the position maps to the same
visual page) — and **Save As (Ctrl+Shift+S)** — the chosen-path copy flow,
**always enabled** with a document open (an unedited Save As writes a
plain "(copy)"). Both share `build_pending_edits` (snapshots
highlights/rotations/page_order/ocr_text/source_password/form_values);
**Save** is enabled only via `AppState::has_unsaved_edits()`. **Graceful
close** (`wire_close` → `slint::Window::on_close_requested`): with unsaved
edits, returns `KeepWindowShown` and raises an **in-app Slint modal**
(`close-prompt`, a compact horizontal design — replaced the squished
native zenity dialog) with four choices — **Save** (in place → `hide`),
**Save As…** (rfd path picker → write → `hide`), **Discard** (`hide`),
**Cancel** (dismiss). No edits → `HideWindow` immediately (no dialog).
**Case-insensitive shortcuts**: every `Ctrl+`letter binding normalizes with
Slint's `event.text.to-lowercase()` so it fires regardless of Shift/Caps
Lock (previously `== "s"` missed `Ctrl+Shift+S` and any Caps-Lock combo).
**Text replacement without reflow** (done 2026-07-21; matching reworked the
same day after user testing): swap text inside a text-show operator
(`Tj`/`TJ`) in a page's content stream, keeping its position and font — the
flagship Phase 7 item. `pdf_core::TextEdit {page, original, replacement}`
(source page index) is the shared type; `Edits.text_edits` applies **before**
reorder/merge (source indices travel with their page).
`pdf-write/src/text_edit.rs`: lopdf resolves each font's encoding
(`Dictionary::get_font_encoding` → WinAnsi/Standard/`/Differences`/
`/ToUnicode`), so the run is located by its *decoded* text — no
render-to-content position mapping; the walk tracks the active font via `Tf`.
**Folded, multi-operator matching over `Tj`/`TJ`/`'`/`"`** (reworked twice
after user testing on real PDFs): real PDFs split a visible line into several
show operators and render spaces three incompatible ways — a space *glyph*, a
`Td` move, or *kerning* inside a `TJ` — and word processors emit the `'` and
`"` show-on-next-line operators (`'`: text is operand 0; `"`: operands
`[aw, ac, text]`). `show_ops` decodes all four operator kinds (a `TJ` array
collapses to one string, kerning dropped), and `locate` compares **folded**
characters (`fold_char`: whitespace/soft-hyphen/ZWSP vanish — covers
Poppler's NBSP/trailing-newline selections —, Latin ligatures U+FB00–FB06
expand to their letter sequences so an ASCII selection matches a ﬁ glyph,
typographic quotes/hyphens map to ASCII; em/en dashes NOT folded) with a
folded-position → source-cell map, so a match may **span consecutive
operators** and a boundary landing inside a ligature consumes the whole
glyph. On replace: the first matched operator keeps its prefix and gets the
*whole* replacement, fully-covered middle operators are emptied (an emptied
`'` still line-moves), the last keeps only its suffix; a replaced `"` keeps
its aw/ac operands. **Match spaces**: the page `/Contents` (array
concatenated by lopdf = ONE space, spans may cross the stream boundary —
`multistream.pdf` pins it); internal scaffolding (`EditStream`/`StreamEdit`/
`collect_streams`, rebuilt-operations model) is ready for Form-XObject
streams as separate spaces (planned; a span never crosses page↔XObject).
Each new operator string must **round-trip** through *its own* font
(`encode_checked`) — a subset font missing a glyph silently *drops* it, so a
natively-unrepresentable replacement is never silently corrupted.
**Form XObjects** are part of the match space: `collect_streams` walks `Do`
chains (`MAX_XOBJECT_DEPTH = 4`, cycle-guarded, deduped), each Form XObject
becomes its own stream with its `/Resources /Font` **overlaid** on the
page's (font-dict chain, later shadows earlier); write-back via
`Stream::set_plain_content` + best-effort `compress()`. **Shared XObjects
are refused**: `edits_touch_shared_xobject` counts pages reaching the id
(lazily, only for a Ready edit) → `SharedAcrossPages` and apply no-ops.
**Fallback font** (user decision 2026-07-21: substitute with confirmation):
when only the *replacement* fails the native round-trip but is
WinAnsi-representable (`text_layer::encode_win_ansi_checked`), the first
matched operator is spliced into `[original-kind prefix op] [Tf
/OpenPdfReaderEdit size] [Tj replacement] [restore Tf clone] (+ suffix Tj)`
— size cloned from the active `Tf`, base-14 picked by `fallback_base14`
(family/weight/slant from `/BaseFont` substrings, unit-tested) and
registered on the page (`materialize_inherited` first) or the XObject's own
resources. Verdict `OkWithFallbackFont`; apply only acts when
`TextEdit.allow_fallback_font` (the modal shows an amber warning on first
submit, the button becomes "Replace anyway", second submit confirms; flag
reset on open/cancel/errors). Not even WinAnsi → `UnsupportedChars`.
**ToUnicode normalization** (fix 2026-07-21, user report: "no puedo editar
nada en papers científicos"): compact CMap serializers (Elsevier et al.)
glue tokens — `/CIDSystemInfo<<...>>def` and `currentdict/CMap` — which
makes lopdf's ToUnicode parse fail *silently* (StandardEncoding fallback →
text decodes to nothing → nothing ever matches). `pub
normalize_tounicode_streams(&mut Document)` inserts the missing spaces
(token-equivalent PostScript; byte-level, patterns can't occur inside hex
strings) on every `begincmap` stream in memory; called by `check_text_edit`
and `apply_text_edits`. This unlocked the whole scientific-paper corpus
file (a real paper, since **removed from the repository** — see "Corpus
licensing" below; `compact_cmap.pdf` pins the same behaviour with a
synthetic file) AND makes same-charset replacements in subset CID fonts come out
native `Ok` (fewer false substitute-font offers). See the **"Upstream
watch"** note in the Key dependencies section: a pinning test flags when
lopdf fixes this and the pass can retire. **Referenced `/Resources /Font`**
(fix 2026-07-21, user report "me deja editarlo pero no guardarlo"): journal
PDFs keep `/Font` behind an indirect reference on every page;
`add_font_resource` (page + XObject variants) now follows the reference
instead of rejecting it — previously a confirmed fallback-font edit
validated fine (`check_text_edit` never touches resources) and then the
save failed with "not an inline dictionary". Corpus `referenced_font.pdf`
pins the full round-trip. TeX Type1C fonts with builtin encodings (CM
Maths etc.) remain undecodable (real limit).
**Substitute fonts are subsetted CID fonts** (2026-07-21, second pass —
the first cut blew a 39.5 kB file up to 1.9 MB editing 7 words across 4
fonts). Four compounding causes, all fixed:
(1) **no subsetting** — the whole font file went in (Adwaita Mono is 1.4 MB,
84% glyph outlines); (2) **no dedup** — `register_fallback_font` re-ran
`fc-match`, re-read the file and re-embedded on *every edit*, so 7 words
meant up to 7 full copies; (3) a **correctness bug**: the single fixed
resource name `OpenPdfReaderEdit` meant a second edit on a page
**overwrote** the first's `/Font` entry, silently retypefacing its text and
orphaning the earlier font (still serialized); (4) the `/FontFile2` was
never Flate-compressed.
`pdf-write/src/substitute_font.rs` (new) owns the fix. **The system
substitute had to become Type0/Identity-H**: `subsetter` *removes the `cmap`
table* and renumbers glyph ids ("you must provide your own cmap table in the
PDF" — its docs), and a simple `/TrueType`+`/WinAnsiEncoding` font resolves
codes through exactly that table, so a simple font is impossible, not merely
risky. Text is written as **2-byte glyph ids** (hex strings) with a
mandatory **`/ToUnicode` CMap** (`beginbfchar` chunked at 100 — Adobe's
limit, and the classic silent killer of search; tokens spaced so our own
`normalize_tounicode_streams` loader can re-read it on a second edit pass).
Graph: Type0 → `/DescendantFonts [CIDFontType2]` (`/DW 1000`, `/W` in
remapped-gid order, `/CIDToGIDMap /Identity`) → `/FontDescriptor` →
`/FontFile2` (Flate). `/BaseFont` carries a 6-letter subset tag (§9.6.4)
only when subsetting succeeded; if `subsetter` ever fails the program is
embedded whole with a `/CIDToGIDMap` **stream** — large but always correct,
never wrong glyphs. **Ordering**: stream rewriting stays eager, but
`GlyphRemapper::remap` is idempotent and monotone, so object ids are
*reserved* on first use, glyph ids handed out as edits arrive, and
`SubstituteFonts::finish` subsets once at the end with the union of every
edit's glyphs — inside `apply_text_edits`, never later (merge renumbers
objects and would trip over the placeholders). Resource names are
`OpenPdfReaderEdit{FNV1a64 of the font's path+index}`: two fonts can never
collide on a page, and re-editing an already-edited file reuses the name for
the *same* font (a counter would reintroduce bug 3 across saves). The
in-flight font objects are excluded from the match space by **object
identity** (`skip_fonts`), so a placeholder is never decoded, while
substitutes from *previous* saves stay editable. **The base-14 path is
untouched** — same simple Type1 dictionary, same WinAnsi bytes; only its
resource name is now per-font. Measured: 4 edits over 3 fonts grew the
corpus fixture by **4.5 kB** where the old code would have added ~1.16 MB.
Also compressed now: the rewritten page content when `/Contents` was a
multi-stream array (lopdf leaves that case raw) and the OCR text layer.
Deliberately **not** done: no document-wide `Document::compress()`, no qpdf
in the save path, no `prune_objects()` (orphans are now a few kB per
edit→save→reopen cycle, not 400 kB).
**System-font substitutes** (done 2026-07-21, upgrading the base-14
fallback): when a confirmed substitute-font edit is applied, the editor
first tries to **embed the installed system font genuinely matching the
run's `/BaseFont`** — the document keeps its real typeface (Open Sans stays
Open Sans) — and only falls to base-14 when none matches.
`pdf-write/src/system_font.rs`: discovery via the **`fc-match` CLI**
(subprocess like qpdf — no FFI, no crate; missing binary degrades to
base-14). **Verification is mandatory**: fc-match always answers with the
*nearest* font even for nonexistent names (asking for DejaVuSans returned
Droid Sans on this machine), so a candidate is accepted only when its
PostScript name or family+style matches the request after folding
case/spaces/punctuation; subset prefixes (`ABCDEF+`) stripped first.
Validation (ttf-parser 0.25.1, pinned to what `subsetter` parses with so
both agree on a font): must have TrueType outlines (`glyf` — CFF/.otf
rejected, `/FontFile2` can't carry them), OS/2 fsType ≠ Restricted
(license), face index 0 only (no .ttc secondaries), sane units_per_em.
`system_font.rs` holds **no PDF objects** — it resolves, validates, and
exposes metrics (already scaled to PDF glyph space; copying raw font units
used to overstate every descriptor metric by ×2.048 on a 2048-upem font),
char→glyph ids and advances. The face is re-parsed per call on purpose:
`Face<'a>` borrows the bytes, so storing both would need a self-referential
(unsafe) type, and parsing is zero-copy microseconds. Flags are **Symbolic**
(Nonsymbolic asserts a StandardEncoding charset, meaningless for Identity-H,
and the two are mutually exclusive per table 123) plus FixedPitch/Italic.
A font that resolves but lacks a glyph for any replacement character falls
to base-14 rather than drawing `.notdef` boxes. **Font size** is preserved
by construction (the substitute `Tf` clones the active `Tf`'s size operand,
fractional sizes included; `Tm` scaling applies unchanged since the matrix
is untouched) — pinned by the 9.5pt assertions. Corpus: `system_font.pdf`
(p1 `ABCDEF+OpenSans-Bold` → real embedded Open Sans Bold; p2 an impossible
name → fc-match's nearest guess rejected, base-14 Helvetica, nothing
embedded; both 9.5pt) and `multi_font.pdf` (four runs, three `/BaseFont`s on
ONE page — pins distinct resource names and one-embed-per-font). Known
simplifications: no subsetting of *variable* fonts and no CFF/`/FontFile3`;
fsType PreviewAndPrint is allowed (only Restricted refused); the modal
cannot say which substitute will be used (its message covers both); the
WinAnsi gate still bounds what may be offered, so a CID substitute's ability
to draw Greek/Cyrillic/CJK is not yet reachable.
**Occurrence disambiguation**: `show_ops` tracks each op's text-line origin
(`BT`/`Tm`/`Td`/`TD`/`TL`/`T*` translation components; `cm` ignored;
`'`/`"` imply T*), `locate_all` returns every occurrence, and
`prepare_replacement` picks the one nearest `TextEdit.anchor` (selection
bounding rect via `app::rect_union`, mapped to PDF space via
`page_box_top_left`); XObject occurrences rank last (origins not in page
space); no anchor → first match (regression-pinned). **`UndecodableFont`
diagnostics**: `FontInfo.reliable` (structural heuristic mirroring lopdf's
fallback: `Identity-H/V` without ToUnicode, or no `/Encoding`+`/ToUnicode`
on TrueType/Type0/subset-prefixed fonts) + decode-time signals (skipped
ops, U+FFFD) → a failed match on such a page reports "font the editor
can't read" instead of a generic not-found; unreliable-font ops stay
matchable (ASCII-compatible builtins often decode fine). Public API:
`can_replace_text(&Document, page, original) -> bool` and
`check_text_edit(source, password, &TextEdit) -> TextEditability {Ok,
OkWithFallbackFont, NotFound, UnsupportedChars, SharedAcrossPages,
UndecodableFont}` (decrypts via `resolve_source` first) — the app shows a
precise message per variant. `pdf_core::TextEdit {page, original,
replacement, allow_fallback_font, anchor: Option<PageRect>}` + `Default`
(`Eq` dropped — `PageRect` is `PartialEq`). **Known limits**: text in an
XObject shared by several pages is refused (opt-in editing = future);
fonts lopdf can't decode never match (no TrueType-cmap/DescendantFont
support in lopdf); same-line duplicate phrases still first-wins (origins
are per *line*); XObject fallback registers on the XObject's own
resources; `cm`-transformed text origins are approximate. Corpus:
`split_text.pdf` (3-operator line), `multistream.pdf` (2-stream
`/Contents`), `quote_ops.pdf` (`'`/`"`), `ligature.pdf` (ToUnicode →
U+FB01, tiny charset — also the fallback fixture), `xobject_text.pdf`
(private + shared Form XObjects), `undecodable.pdf` (subset TrueType, no
encoding), `repeated_text.pdf` (same phrase on two lines),
`compact_cmap.pdf` (Elsevier-style glued-token ToUnicode + non-ASCII show
codes + explicit /Widths — pins the normalization pass end to end). App: `AppState.text_edits: Vec<PendingTextEdit {page,
original, replacement, rects}>` (rects = the selection's, for the preview;
cleared on doc change, dropped with a deleted page, `add_text_edit` replaces
an earlier edit of the same run). Flow: select text → toolbar **"Edit
text…"** (enabled with a selection) or **Ctrl+T** → modal pre-filled with
the selection (`edit-text-*` properties) → validate → pending edit + a
**white preview box painting the new text over the run** (`TextEditRect`
overlay, union of the run's rects in rotated view space; **not clipped** so a
longer replacement stays readable, mirroring the no-reflow saved layout;
rebuilt in `refresh_view` like the other overlays; the preview font is
generic — approximate until saved, where Poppler renders the real font).
`has_unsaved_edits`/Save enablement and `build_pending_edits`/Save As suffix
("edited") + merge carry text edits; encrypt does not (parity with forms).
Content streams handled as raw bytes throughout (the WinAnsi-through-String
corruption caveat from the OCR text layer applies — `encode_text` returns
bytes, never routed through a Rust `String`; the fold table only compares
*decoded* chars). Tests (`pdf-write/tests/text_edit.rs`, 34 + unit tests
for `fallback_base14` and the substitute-font CMap/tag/naming helpers): whole-run/substring/second-page replaces,
trailing-newline tolerance, multi-operator spans (incl. `Tj → '` across
kinds and across the 2-stream `/Contents` boundary), `'`/`"` replaces (aw/ac
numerically preserved via lopdf reload), ligature fold + NBSP/soft-hyphen
needles, `OkWithFallbackFont` vs `Ok` vs `UnsupportedChars` verdicts,
fallback only-when-confirmed (content gains 3 `Tf`s + the
`/OpenPdfReaderEdit` resource), private-XObject replace with shared header
intact, shared-XObject refusal (check + apply no-op), `UndecodableFont` vs
plain `NotFound`, anchor picks first/second occurrence + no-anchor
regression pin, compact-CMap normalization (raw-lopdf failure pinned +
post-normalization match + save round-trip), and the size/CID work: the
embedded program is subsetted (`/Length1 * 5 <` the on-disk font) and
Flate-compressed, several fonts on one page keep **distinct** resource
names with the shared font reusing one, a font used twice is embedded once,
the rewritten multi-stream page content is compressed, and — the only check
that can catch a `cmap`-less CID font rendering *blank*, since `find_text`
reads `/ToUnicode` rather than glyphs — the edited page is **rasterized and
its ink counted**. All through Poppler round-trips.
**Undo (Ctrl+Z)** (done 2026-07-21, user request): takes back the last edit
of any kind. **Snapshot-based, not command/inverse**: the pending edits are
a handful of plain vectors, so `AppState::push_undo` clones them into an
`EditSnapshot {rotations, highlights, ocr_texts, page_order, form_values,
form_edited, text_edits, current_page}` — cheap, and it *cannot* drift out
of sync the way a hand-written inverse would. `undo()` restores one and
drops transient state that could now dangle (text selection, organizer
selection, the search — a `Search` keeps no query to re-run, so the user
re-submits, as after a page deletion); `current_page` rides along so undo
returns you to where the change happened. `push_undo` sits at the top of
every mutating method, and **operations that build on others push once**:
`delete_page` is a pushing wrapper over `delete_page_inner`, so deleting an
organizer selection of N pages is a single Ctrl+Z. No-ops never enter the
history (an empty `rotate_pages` selection; `set_form_value` with the value
it already has — the in-canvas widgets commit on every blur, typed into or
not). History is capped at `MAX_UNDO_STEPS = 50` (OCR layers make snapshots
non-trivial) and cleared on document change. UI: toolbar **"Undo"** button
(enabled via `can-undo`) + **Ctrl+Z**; `bindings::refresh_undo_state` is the
sync helper, called wherever an edit is recorded — the same per-handler
pattern `has-form-edits` already used — plus `refresh_view` and
`refresh_batch_ui`. Deliberately outside undo: bookmarks and recent files
(persisted app state, not document edits) and the view (zoom/spread). Known
granularity: batch OCR records one step **per page**, not one for the whole
run. There is no redo.
**Image replacement** (done 2026-07-21 — the last technical item of Phase 7):
click a picture on the page, pick a PNG/JPEG, and it is swapped in.
`pdf-write/src/images.rs`. **Geometry comes from the graphics state**, which
nothing in the crate tracked before: an image always covers the unit square
and the CTM maps it onto the page, so `walk_content` runs a `q`/`Q` matrix
stack, composes `cm`, and records `(object id, CTM)` at each `Do` —
descending into Form XObjects with their `/Matrix` (bounded, cycle-guarded).
All four corners of the unit square are transformed and bounded, so a
rotated or flipped placement still yields the rectangle it occupies;
`page_box_top_left` flips it to the project's top-left points.
`list_images(source, password) -> Vec<PdfImage {id, page, rect, width,
height, pages_used}>` mirrors `forms::list_fields`; one entry per
*occurrence*, and `pages_used > 1` marks an object drawn on several pages.
**Replacement rewrites the image object in place**, keeping its object id,
so every `Do` and every resource dictionary still resolves and **no content
stream is touched** — the flip side, chosen deliberately with the user, is
that a shared letterhead logo changes on every page, which the modal warns
about first. **Aspect ratio is preserved by padding, not by scaling**: since
the CTM is left alone the picture is still stretched onto its frame, so the
replacement is centred on a transparent canvas whose proportions match the
frame (the short side is padded; the picture keeps its own resolution) and
the stretch becomes a no-op. That works no matter how many places draw the
image, which rewriting the CTM would not. Transparency — from padding or
from the source — becomes a `/SMask` DeviceGray image; both streams are
Flate-compressed. Decoding uses the workspace `image` crate added to
pdf-write: lopdf's `embed_image` feature would do it but pulls a wider codec
set than the workspace ships and *drops alpha* instead of writing an
`/SMask`. App: images are listed at open like form fields; a canvas click
hit-tests them through the same `viewport_to_page_point` mapping as text
selection (**smallest hit wins** — pictures overlap, and the tightest is
what the user aimed at), the pick is drawn as a blue outline (an outline,
not a fill, so the picture stays visible), and toolbar **"Replace image…"**
opens the confirmation modal → file picker → staged `ImageEdit`. Staging is
per image object (re-picking replaces the pending swap) and rides the whole
pending-edit machinery: undo, `has_unsaved_edits`, Save/Save As (suffix
"images"), merge. Known limits: no cropping or repositioning (the frame is
whatever the page already had); the picked file must be PNG or JPEG (the
workspace codecs); JPEG is re-encoded rather than passed through as
`DCTDecode`, since padding needs the pixels anyway.
**Phase 7 essentially complete** — only the "maybe never" reflow text
editing remains.
**Menu bar + two-row contextual toolbar** (done 2026-07-22 — Phase 8 begins;
user decision 2026-07-21: menu + contextual toolbar, not an overflow button).
34 controls in one `HorizontalLayout` overflowed the window. Slint 1.17 has a
**native `MenuBar`** (verified in `builtins.slint`: `Menu`/`MenuItem`/
`MenuSeparator`, `checkable`, `enabled`, `shortcut: @keys(...)`), so nothing
is hand-rolled. It is a direct `Window` child — it may not sit in a `for`/`if`
— and carries `visible: !presentation` so presentation mode stays pure black
while its shortcuts keep working. Four menus: **File** (Open/Save/Save As/
Export/Extract/Merge/Protect/Signatures), **Edit** (Undo, Highlight
selection, Replace text…, Replace image…, Delete page, Reset page edits,
Find…), **View** (zoom, fit, rotate, Two-page spread, Organize, Presentation)
and **Tools** (the three tools, Bookmark, OCR this page / all pages).
`toolbar.slint` is now **two rows**: row 1 is fixed (Open · ◀ N/M ▶ · − % +
Fit page Fit width · ⟶stretch⟵ · search ▲ status ▼), row 2 is **contextual**
and only exists with a document open (`height: page-count > 0 ? 88px : 46px`),
carrying the tool group, that tool's actions, rotate/bookmark, Undo/Reset, the
OCR cluster, and Organize/Present at the right. ~21 controls on screen at once
instead of 34, in two rows.
**Three Slint traps this hit, all load-bearing:**
(1) **Menu-bar shortcuts are processed *before* the focused element**
(`window.rs::process_menubar_shortcuts`, which aborts propagation on a match),
so only keys no text input uses may live there: **Ctrl+O/S/Shift+S/E/H/T/D/F
moved to `MenuItem.shortcut`; Ctrl+C, Ctrl+Z and Ctrl+A deliberately stayed in
the root `FocusScope`** — `TextInput` implements copy/undo/select-all itself
and a menu shortcut would steal them inside the search box, a form field or
the Replace-text modal. `@keys` key literals must be **lowercase**
(`@keys(Control + "s")`); modifiers match **exactly**, so Ctrl+Shift+S needs
its own entry. Shortcut keys are lowercased at match time, which is what the
old hand-rolled `event.text.to-lowercase()` was for.
(2) **A shortcut fires regardless of what is on screen**, so every `MenuItem`
is gated on `!modal-open` (a root property OR-ing the six prompts) — otherwise
Ctrl+O would open a file dialog behind the password modal. `menu-ready` adds
`page-count > 0`. The runtime filters shortcuts by `enabled`, so disabling the
item disables the key.
(3) **Assigning to a `checked`/`checkable` property drops its binding.**
`MenuFromItemTree::activate` does `checked.set(!checked)` *before* calling
`activated`, and Slint's `Button` does the same in its TouchArea — so a
radio-style group bound `checked: tool == 0` would leave several buttons lit,
and `checked: current-bookmarked` would go stale on the next page. Only the
Two-page-spread item keeps `checkable` (with a **two-way** `checked <=>
dual-mode`, which propagates instead of dropping); the tool buttons and the
Organize button use **`primary:`** for the pressed look, and the tool /
bookmark / Organize menu items are plain items.
Five root properties became write-only when Save enablement collapsed into one
flag and were **deleted** (`has-pending-highlights`, `view-rotated`,
`has-form-edits`, `has-text-edits`, `has-pending-ocr`): the new
`has-unsaved-edits` mirrors `AppState::has_unsaved_edits()` — which also fixed
a real gap, the old toolbar expression omitted image edits.
`bindings::refresh_undo_state` became **`refresh_edit_state`**, the single
sync point for both `can-undo` and `has-unsaved-edits`.
**Persistent tool modes** (done 2026-07-22, same session): `app::Tool`
{`SelectText` (default), `Highlight`, `PickImage`} on `AppState`, **view
state** — kept across documents like `ZoomMode`/`SpreadMode`, and deliberately
**outside the undo history**. `set_tool` drops what the previous tool owned
(the text selection and the picked picture) and returns whether it changed.
`bindings::select_tool` is the single entry: it syncs the `tool` int property
(mapping in `tool_index`/`tool_from_index`; `Tool` has no `repr` — the .slint
`tool` properties document the same 0/1/2) and rebuilds both overlays.
The canvas now routes press/release **by tool** instead of always selecting:
`selection-started` picks an image when `PickImage` is active and anchors a
text selection otherwise (**a press no longer does both** — clicking a picture
in reading mode is gone by design), and the new **`selection-finished`**
callback (pointer-up in the same `pointer-event` handler) is where the
`Highlight` tool turns the drag into a pending highlight *and stays active*
for the next passage. The `TouchArea`'s `mouse-cursor` names the tool
(text / crosshair / pointer). **Escape returns to `SelectText`** before
clearing the selection (checked after the presentation/organizer exits).
Row 2 shows only the active tool's actions: "Highlight selection" + "Replace
text…" with `SelectText`, nothing with `Highlight` (the drag *is* the action),
"Replace image…" + a "Click a picture on the page" hint with `PickImage`.
Latent bug fixed on the way: `highlight_current_selection` called `push_undo`
*before* checking there was a selection, so with the Highlight tool every
plain click would have recorded an empty undo step — it now checks first
(pinned by `a_highlight_with_no_selection_is_not_an_undo_step`).
**Live preview for image replacement** (done 2026-07-22 — **Phase 8
complete**; the gap Phase 7's image work left). A staged swap only showed
after saving, because the canvas is Poppler rendering the file *on disk*,
which still holds the old picture. `ImagePreview {x, y, width, height, image,
rotation}` + `rebuild_image_previews` paint the chosen file over the frame the
original occupies, in the same content-block coordinates as every other
overlay and rebuilt from `refresh_view` alongside them. **One entry per
*occurrence*, not per edit**: an image object drawn on several pages is
rewritten in place, so all of them change — the confirmation modal already
warned about it, and now it is visible. Drawn at the **bottom** of the overlay
stack (it is page content; highlights and search hits stay readable above it),
over an **opaque white** rectangle so the original is gone the way it will be
after saving — the written file pads with transparency and the page shows
through, so white is an approximation, the same one the text-edit preview
makes. `image-fit: contain` is *exact*, not an approximation: `images.rs` pads
the replacement onto a canvas matching the frame's proportions precisely so
the CTM's stretch becomes a no-op. On a **rotated** page the Image's axes are
swapped and centred before `transform-rotation` (note: `rotation-angle` is
deprecated in Slint 1.17), so `contain` fits the frame the rotation lands on.
Decoding goes through the workspace `image` crate — the same codecs
`pdf-write` uses to write the swap, so the preview can never show something
the writer would refuse — and is **memoized** in `ViewCache.preview_images`
(keyed by the picked path, `None` caching a file that will not decode, cleared
with the document): the overlay is rebuilt on every zoom and relayout, and
re-reading the file each time would be wasteful. Known limitation, shared with
pending highlights and text edits: the preview is the reading canvas only —
thumbnails, the organizer grid and presentation mode still render the file on
disk.
**Printing** (done 2026-07-22 — **Phase 9 complete**; the one capability the
reader was missing outright). `app/src/print.rs`, no UI types in it: the
caller snapshots a `PrintRequest` and shows the `PrintOutcome`.
**The dialog is the desktop's**, per the user's 2026-07-21 decision — printer,
copies, range, duplex, paper size and quality all come from
`org.freedesktop.portal.Print` instead of being reimplemented. Two steps:
`PreparePrint` raises the dialog and returns `Settings` + a token, then
`Print` takes that token and a **file descriptor** (the portal's sandbox
design: an app can only print what it already has open, so never a path).
**Between the two the pending edits are baked into a spooled temp PDF** via
`save_with_edits` — the same writer "Save As…" uses — so *what prints is what
is on screen*, not what is on disk. The spool lives in the system temp dir
(never beside the user's document) and is **unlinked the instant it is
open**: the portal only ever sees the fd, so nothing is left behind even if
the process dies mid-print.
**Page range is split by who can actually answer it.** `Ranges` stays with the
portal — its backend hands the range to CUPS against the file we send, whose
numbering is exactly what the dialog showed. `Current` and `Selection` cannot
be delegated (CUPS has no idea which page is on screen or which thumbnails are
selected), so they become a **keep-list on the spool**, reusing the page-subset
machinery behind deletion and extraction; `PreparePrintOptions`'
`has_current_page` / `has_selected_pages` are what make the dialog offer them.
**The `ashpd` runtime question from the old roadmap note is settled with
evidence** (2026-07-22): (1) with `default-features = false, features =
["async-io", "print"]` it adds **exactly one crate** to the lock — zbus 5.18
and the whole async-io stack are already linked, pulled by Slint's accesskit
and ksni, and rfd's portal file dialogs use the same path; (2) zbus starts its
**own executor thread** when built without tokio
(`connection/builder.rs::start_internal_executor`, `internal_executor: true` by
default), so awaiting these futures from `slint::spawn_local` on the UI thread
is exactly how rfd already works here. Verified live against portal **version
4** on this machine (GNOME + gtk backends): `PreparePrint` raises the dialog
and blocks for the user. **The CUPS `lp` fallback was deliberately cut**: it
has no dialog, so falling back to it would blind-print a whole document to the
default printer. Without a portal the app now says so and prints nothing —
paper is not recoverable. The dependency is `[target.'cfg(unix)'.dependencies]`
and `print.rs` has a `#[cfg(not(unix))]` arm reporting the platform as
unsupported, so Windows/macOS keep building.
UI: File ▸ **"Print…"** with `shortcut: @keys(Control + "p")` (Ctrl+P is not
one of `TextInput`'s standard shortcuts, so the menu-bar rule from Phase 8
holds). The dialog is raised with `identifier: None` — a real
`WindowIdentifier` needs Wayland's xdg_foreign export via ashpd's gtk4/
raw-window-handle features, so the dialog is not parented to our window
(known simplification). Tests (`print.rs`, 4): display positions map to
original pages and stale ones are skipped, the spool holds the whole document
and **leaves nothing in the temp dir**, a keep-list spools only those pages,
and an unreadable source fails without leaving a spool. The portal
conversation itself is not unit-tested — it needs a user in front of a dialog.
Still open: Forgejo Runner for CI; Windows/macOS CI jobs.
**Markup model + highlight colours** (done 2026-11-15 — Phase 10 step 1).
`pdf_core::Highlight` became **`Markup {page, rects, kind: MarkupKind, color:
Rgb}`** (`MarkupKind` has only `Highlight` until step 2; `Rgb` is u8 per
channel with `from_hex`/`to_hex`/`components`), `Edits.highlights` →
**`Edits.markups`**, `annotations::add_highlights` → `add_markups`,
`AppState::pending_highlights` → `pending_markups`. `/C` is written from the
markup's colour. `app/src/markup_settings.rs`: `HIGHLIGHT_PALETTE` (six
colours, yellow first = the old fixed one) + `MarkupSettings`, persisted at
`<config>/openpdfreader/markup-settings` as `<key>\t<value>` lines
(`highlight-color\t#rrggbb`; unknown keys skipped so later tools can add
lines; off-palette or malformed → default; same atomic tmp+rename policy as
`ocr-languages`). `AppState::new` takes it as a **fourth** argument. The
colour is a *tool setting* like `Tool`: kept across documents, **outside
undo**, and changing it never recolours highlights already made (each
`Markup` carries its own). UI: row 2 shows six round `Swatch`es while the
Highlight tool is active (`highlight-palette` / `highlight-color-index` /
`highlight-color-selected(int)`; the `for` uses a conditional model because
Slint cannot nest `if` and `for` on one element); Ctrl+H / "Highlight
selection" under the Select tool use the same persisted colour without
showing the palette. The pending overlay struct is now `MarkupRect` with a
per-rect colour (alpha `0x55` applied in Rust, `overlay_color`).
**`/Rotate` bug fixed on the way** (suspected in the audit, confirmed by a
failing test first): rects reach the writer in the space the page is
*displayed* in, but `annotations.rs` only flipped against the unrotated box,
so on any page with `/Rotate` — including one the app itself rotated and
saved — highlights landed elsewhere. `annotations::PageFrame` (box + inherited
`/Rotate`; `to_pdf(point)` = `Rotation::unapply_to_point` then flip) now maps
each displayed corner individually, which also keeps the QuadPoints order
"as the text reads" on a turned page. Pinned by
`a_highlight_on_a_rotated_page_lands_where_it_was_drawn` (R0 control + three
turns, rasterized through Poppler and tinted pixels counted under the hit).
**Still ignoring `/Rotate`** (same class of bug, not touched — out of this
step's scope): `page_box_top_left` callers, i.e. the OCR text layer
(`text_layer.rs`), `images::list_images` rects, the text-edit anchor, and
`forms.rs`'s own flip. Steps 3–5 must use `PageFrame`, and those four should
be migrated to it. Not visually smoke-tested in the running app this
session (no GUI run) — the palette row is compile-checked only.
**Underline and strike-through** (done 2026-11-15 — Phase 10 step 2; parts of
the step 1 snapshot above are superseded where they disagree).
`MarkupKind` gained `Underline` and `StrikeOut`, written as `/Underline` /
`/StrikeOut` with the very same Rect/QuadPoints/`/C` as a highlight (still no
`/AP` — Poppler draws both as thin lines, pinned by a render test that counts
red rows: few of them, and none in the upper half for an underline).
**`Tool::Highlight` is now `Tool::Markup`** (UI int still 1; toolbar button
"Markup", Tools menu "Mark up text"): on release it calls
`AppState::mark_current_selection(settings.kind())`.
`highlight_current_selection` (Ctrl+H / "Highlight selection" under the Select
tool) is a wrapper that **always** makes a highlight, whatever the tool's kind.
`markup_settings.rs` was reshaped: `MARKUP_KINDS` (the order the UI's
`markup-kind` int indexes), `palette(kind)` — `HIGHLIGHT_PALETTE` (pastels)
for highlights, a new saturated **`LINE_PALETTE`** for the two line kinds,
because a pastel hairline vanishes on white — and `MarkupSettings {kind,
colors: [Rgb; 3]}` with **one colour per kind** (defaults: yellow highlight,
green underline, red strike-through). Storage lines: `markup-kind\t<name>`
and `<name>-color\t#rrggbb` for highlight / underline / strikeout; each line
is validated on its own (a colour must be in *its kind's* palette) and a
step-1 file with only `highlight-color` still loads. API: `kind`/`set_kind`,
`color(kind)`/`color_index(kind)`/`set_color_index(kind, i)`;
`AppState::set_markup_kind` / `set_markup_color_index(kind, i)`. UI: with the
Markup tool active, row 2 shows **Highlight / Underline / Strike** buttons
(`primary:` marks the active one) followed by the six swatches of that kind's
palette; root/toolbar properties `markup-kind`, `markup-palette`,
`markup-color-index`, callbacks `markup-kind-selected(int)`,
`markup-color-selected(int)`; `bindings::refresh_markup_settings` is the
single sync point. Pending overlay: `markup_overlay_rect(kind, rect)` cuts the
strip **in page space, before the view rotation** (so "under the text" stays
under the text on a turned page) — full rect for a highlight, a strip of
`MARKUP_LINE_THICKNESS = 0.07` × height (floor 0.75pt) at the bottom or the
middle — and `overlay_color` is translucent for highlights, opaque for lines.
Save As suffix: "highlighted" when every markup is a highlight, else "marked
up"; the status says "N markup(s)". Still not visually smoke-tested by Claude
(no GUI run). **Noticed, not changed:** the Tools-menu tool items and
"Bookmark this page" in `app.slint` are `checkable` with a one-way `checked:`
binding, which contradicts trap (3) of the menu-bar snapshot (the runtime
assigns `checked`, dropping the binding → stale check marks) — verify in the
running app and make them plain items if so.
**Usability pass** (2026-11-15, user report after testing steps 1–2: "Ctrl+Z,
Ctrl+Y don't work", and the desktop offered to kill the app three times).
*Freezes — root cause measured, not guessed.* On the user's 47-slide deck
Poppler needs up to **1.5 s per page** (7.5 s for all, 3 s for the first 17
thumbnails) **regardless of zoom** — large embedded photos — and all of it
ran on the UI thread: opening a file, zooming, and *every edit or undo*
(`refresh_view` used to drop and re-rasterize every visible page) blocked
past the compositor's not-responding timeout. Fix, `app/src/render_worker.rs`:
one worker thread owning **its own `PopplerDocument`** (same path +
password; two independent documents on two threads are safe — pinned by a
stress test comparing pixels while the main thread searches/selects/renders),
a `Mutex<VecDeque>` + `Condvar` job queue (`Open`, `SetFormField`, `Render`;
document jobs first and in order, then renders by `RenderTarget` priority
Canvas > Grid > Thumbnail), outcomes over `mpsc`, and a wake-up through
`Weak<AppWindow>::upgrade_in_event_loop` → the Slint callback `render-ready`
→ `bindings::deliver_renders` (no polling, no global state). `retain` prunes
queued renders that scrolled out; dropping the handle stops the thread.
`bindings::RenderTracker` (one each for canvas/thumbnails/grid) holds the
layout `generation`, the `pending` and `stale` slot sets and the per-slot
`SlotKey = (original page, rotation)`: **`relayout`** lets a page keep its
picture **wherever it lands** (matched by key, not by slot number — fix
2026-11-15 after the user saw every page after a deletion/move re-render,
because the first cut compared slot by slot; `relayout` returns the *old
slot* each new slot takes its image from, and `pdf_core::Rotation` gained
`Hash` for the key map) — still *rendered* if the scale is unchanged (so an
edit, undo, delete or reorder re-rasterizes nothing that already had a
picture), *stale* (stretched stand-in until the fresh render lands) on zoom
— instead of flashing white;
**`plan`** returns what to request (nearest the viewport middle first) and
what to evict; **`accept`** refuses outcomes of an old generation or of a
slot no longer pending. `install_document` resets the trackers and sends
`Open`; `commit_form_field` mirrors the value to the worker and marks the
page stale. **Still synchronous on the UI thread** (one page, user-initiated):
presentation mode, page export, OCR rasterization, print spooling, and the
open-time scans (`is_image_only` for every page ≈ 110 ms on that deck,
`list_images`, `list_fields`) — presentation page flips on heavy decks will
still hitch.
*Shortcuts.* The old root-`FocusScope` Ctrl+Z only fired while that scope (or
a descendant) had focus, and Slint **clears the focus when the focused item
stops being visible** (`process_key_input`) — which the contextual row does
every time it swaps buttons. So: **Undo (Ctrl+Z), Redo (Ctrl+Y) and Copy
(Ctrl+C) are now `MenuItem` shortcuts**, which fire wherever focus is, gated
on a new root property `document-keys = menu-ready && !text-editing`
(`text-editing = toolbar.search-focused || form-text-focused`); disabled, the
menu bar lets the key through, so a focused text field keeps its own
undo/copy. *This supersedes trap (1) of the menu-bar snapshot* ("Ctrl+C/Z
deliberately stay in the FocusScope"): they can live in the menu **if gated
on text-editing**. The FocusScope keeps Ctrl+Z/Ctrl+Shift+Z/Ctrl+Y/Ctrl+C as
second spellings. `canvas.form-text-focused` is set by the form `TextInput`'s
`changed has-focus` and cleared by Rust in `refresh_form_widgets`. Rust calls
the new `focus-document()` after tool / markup-kind / colour changes and
undo/redo to hand the keyboard back. New shortcuts, all visible in the menus:
Ctrl+Q Quit (same path as the window close button), Ctrl+Plus / Ctrl+Minus
zoom (plain +/− still work), Ctrl+0 Fit page, Ctrl+2 Fit width (Acrobat's
numbering), F3 / Shift+F3 find next/previous, F5 / F8 moved into the menu,
Home / End first/last page. The Tools-menu tool items, Organize and Bookmark
are **plain items now** (the stale-check-mark trap noted above; the bookmark
item's *title* toggles instead).
*Redo.* `AppState.redo_stack`: `undo` pushes the current snapshot there,
`redo` pops it (pushing the current one back onto the undo stack), any new
edit (`push_undo`) and a document change clear it; `snapshot()`/`restore()`
are shared by both. `can-redo` + a toolbar "Redo" button; "Reset" was renamed
"Reset pages". (The Undo snapshot's "There is no redo" is obsolete.)
*Also:* `openpdfreader file.pdf` opens the file (`wire` takes
`initial_document`; the .desktop's `Exec=… %f` finally works), and
`slint::set_xdg_app_id("openpdfreader")` — **after** `AppWindow::new()`, it
errors with "no platform" before — names the window for the shell (the
"«Desconocido» no responde" dialog; needs the .desktop installed to resolve).
Smoke-tested by launching the release build on the deck from the command
line: canvas pages delivered first, then the 17 thumbnails, no panics. The
new toolbar/menu entries themselves were not clicked through.
**Free-text boxes** (done 2026-11-16 — Phase 10 step 3): type text straight
onto a page, the way to fill a form that was never made into one.
*Writer* (`pdf-write/src/free_text.rs`): `pdf_core::FreeText {page, rect,
text, font_size, color, rotation}` → a `/FreeText` annotation with a **real
`/AP` stream** (a Form XObject drawing the wrapped lines in base-14
Helvetica/WinAnsi, clipped to the box), `/DA`, `/Contents` (UTF-16BE),
`/Border [0 0 0]`, no `/C` (that would be a background). `Edits.free_texts`,
applied right after the markups. **Layout is public and shared with the
preview** — `wrap_free_text(text, size, box_width)`, `free_text_height`,
`free_text_leading` (1.2 × size), `FREE_TEXT_PADDING = 2pt`,
`free_text_supported(char)` — so a pending box is drawn with the very lines
that get written. Widths come from **Adobe's Helvetica AFM** (table generated
from texlive's `phvr8a.afm`, Euro added by hand); the encoder is a true
**CP1252** one (Latin-1 plus curly quotes, dashes, €, …) — *not*
`text_layer::encode_win_ansi_checked`, which is really Latin-1-by-codepoint.
Each line is centred in its pitch (first baseline = top − padding − half the
spare leading − 0.718 em) — the preview centres each line vertically in a
`leading`-high `Text`, so both agree. **Rotation**: `rect` is in the page's
stored display space like `Markup` (through `PageFrame`); `rotation` is the
*view* turn at creation, and the `/AP` `/Matrix` rotates by page `/Rotate` +
that, with `/BBox` in the reading frame — viewers fit the turned bbox onto
`/Rect`, so no translation is computed. Pinned by render tests on four
stored/view combinations (ink inside the box, one horizontal line, anchored
top-left). Unsupported characters make the *writer* fail (`Malformed`); the
app never sends any.
*App*: `Tool::TextBox` (UI int **3**; `tool_index`/`tool_from_index`),
toolbar "Text" button, Tools ▸ "Add text box". Press/drag/release reach
`text_box_pressed/dragged/released` from `wire_selection` (routed by tool);
`ViewCache.text_box_drag` holds the gesture in the page's **view space**
(`viewport_to_view_point`, split out of `viewport_to_page_point`) and feeds
the `textbox-outline` rubber band. On release `app::text_box_view_rect`
makes the box — the dragged rect, or for a click (< 12pt on an axis) a
`DEFAULT_TEXT_BOX_WIDTH = 200`pt one-line box at the click — never shorter
than one line and always inside the page (`fit_in_view`), and
`ViewCache.text_box_editing: TextBoxDraft {page, rect (view space), rotation,
font_size, color}` opens the **in-canvas `TextInput`** (`textbox-editing`,
`textbox-x/y/width/height/font-size/padding/color`, two-way `textbox-text`;
multi-line, word-wrap, grows downwards, `init => focus()`).
**`commit_text_box`** is the single exit and is safe to call any time (no
draft → no-op): it reads `textbox-text`, trims, **replaces characters the
writer cannot draw with `?`** and reports how many (losing the whole box to
one stray glyph would be worse), wraps, grows the height to fit the lines,
`fit_in_view`, maps back with `app::view_rect_to_page`, and
`AppState::add_free_text` (one undo step); empty text adds nothing. It runs
when the input loses focus (`textbox-commit` — a click elsewhere, Escape via
the key handler's refocus), from `select_tool` (any tool change, Escape),
before Save / Save As / Print, and when `place_text_box_editor` finds the
draft's page deleted or turned. A new document drops the draft.
`rebuild_free_text_overlay` (in `refresh_view`) builds the `[FreeTextBox]`
model — display rect, reading-frame size, pre-wrapped `lines: [string]`,
scaled font/leading/padding, and `rotation` = how far the page has been
turned *since* the box was typed (the inner frame is `transform-rotation`ed)
— and re-places the typing box at the current zoom. Settings in
`MarkupSettings`: `textbox-size` (one of `TEXT_SIZES` = 8…36, default 12,
`step_text_size`) and `textbox-color` (`LINE_PALETTE`, default black); row 2
shows `A−  12 pt  A+`, the swatches and a hint; changing them restyles the box
being typed. `text-editing` includes `textbox-editing`, so Ctrl+Z/C/Y belong
to the input while typing. Save As suffix "annotated", status "N text
box(es)". **Known limits:** WinAnsi only; no re-editing, moving or deleting a
box except Undo (steps 4–5); pending boxes show on the reading canvas only
(thumbnails/grid/presentation render the file on disk, like other pending
edits); the typing box wraps with Slint's own metrics, so a line break can
shift by a word when the box is committed and re-wrapped with the AFM table;
a click on the typing box's 2pt padding falls through to the page and starts
a new box. **The interaction was not clicked through by Claude** — it is
compile-checked, the pure geometry and state are unit-tested, the writer is
render-tested, and the app was only launched.
**Select and delete annotations** (done 2026-11-16 — Phase 10 step 4; the
first time the app *edits* an annotation instead of only appending one).
*The spike the plan asked for passed:* Poppler honours the Hidden flag set
through `AnnotExt::set_flags` — a render right after shows the page without
the annotation, clearing the flag brings it back — and the annotation lopdf
lists is found again in Poppler by **type + stored `/Rect`** (the two
engines share no object identity). Pinned by
`pdf-write/tests/annotations.rs::poppler_hides_and_shows_exactly_the_listed_annotation`
(yellow/red ink counted through hide → hide other → show → show).
*Types* (`pdf-core`): `AnnotationId {number, generation}`, `AnnotationKind
{Markup(MarkupKind), FreeText}`, `PdfAnnotation {id, page, kind, rects,
native_rect}` — `rects` are hit areas on the displayed page (one per
QuadPoints quad for markup, so a click between two highlighted lines misses;
the `/Rect` box for free text), `native_rect` is `/Rect` relative to the
displayed box's bottom-left, unrotated: *only* a cross-engine locator.
`PdfDocument::set_annotation_hidden(&PdfAnnotation, bool) -> bool`.
*Write engine* (`pdf-write/annotations.rs`): `list_annotations(source,
password)` (the `list_images`/`list_fields` pattern; only the four kinds the
app writes — links, widgets, pop-ups, ink etc. are not listed),
`PageFrame::to_display` / `relative` (inverse mapping, `/Rotate` included —
pinned on three turned pages), `Edits.deleted_annotations: Vec<AnnotationId>`
→ `delete_annotations` runs **before** the new ones are added: the reference
leaves the page's `/Annots` (rewritten inline, removed when emptied) together
with any pop-up whose `/Parent` is the doomed annotation, and the objects are
dropped; unknown ids are ignored.
*Read engine* (`pdf-render/annotations.rs`): `set_hidden` walks
`page.annot_mapping()`; poppler-rs 0.26 does not bind
`PopplerAnnotMapping.annot`, so it is read through the raw ffi struct — the
crate's **third confined `unsafe`** (after `outline.rs` and `signatures.rs`,
same pattern and `#![deny(unsafe_op_in_unsafe_fn)]`). Match tolerance 0.5pt;
exact duplicates (same type, same rect) are indistinguishable and all hidden.
*App*: `AppState.annotations` (listed in `install_document` after the images),
`selected_annotation: Option<AnnotationTarget {Existing(id) |
PendingMarkup(index) | PendingFreeText(index)}>`, `deleted_annotations` (in
the undo snapshot, `has_unsaved_edits`, Save/merge/print).
`select_annotation_at(page, point)` hit-tests existing (not yet deleted) and
pending annotations alike, **smallest area wins**; `annotation_rects(target)`
feeds the outline; `delete_selected_annotation()` is one undo step — a pending
one leaves its list, an existing one is marked for removal. Index-based
targets are dropped whenever the lists can change (undo/redo, page deletion,
tool change, new document). **Interaction (deviation from the first plan,
which said "a select tool"):** no new tool — with the Select tool a press and
release that selected no text is a *click* and picks the annotation under it
(`on_selection_finished` → `pick_annotation_at`); a press clears the pick, a
drag still selects text. Blue outline (`annotation-selection`, one rect per
fragment); row 2 shows **"Delete annotation"** while one is selected, Edit ▸
"Delete annotation", and the **Delete key removes the annotation instead of
the page** while one is selected (routed in `app.slint` by
`annotation-selected`). *Live preview:* `sync_hidden_annotations` compares
`pending_deleted_annotations` with `ViewCache.hidden_annotations` and, for
each difference, flips the flag in the UI thread's document **and** the render
thread's (`RenderWorker::set_annotation_hidden` → `Job::SetAnnotationHidden`,
a document job like `SetFormField`), then marks that page stale in the
canvas/thumbnail/grid trackers. It runs inside `refresh_view` — cheap when
nothing differs — which is how undo and redo restore a deleted annotation.
Save As suffix "edited", status "N annotation(s) removed". **Known limits:**
annotation kinds the app does not write cannot be selected; a document's
annotations are listed once at open (a Save reopens and relists); the same
"no open password but restricted" limitation as other lopdf reads; exact
duplicate annotations hide together in the preview though only the selected
one is removed from the file. **Not clicked through by Claude** — engine
round-trips and state logic are tested, the app was launched, the click
interaction itself is unverified.
**Move and edit annotations** (done 2026-11-16 — Phase 10 step 5, **Phase 10
complete**). One idea carries all three operations: **adoption**. An
annotation already in the file is never modified in place — `AppState::adopt`
marks it for removal (`deleted_annotations`, so step 4's Hidden-flag preview
hides it natively) and re-creates it as a *pending* annotation with the same
place and content; from then on every change is an ordinary edit of a pending
annotation. Pending ones are adopted as themselves. `adopt` records no undo
step; each public operation pushes exactly once.
*Reading a box back* (`pdf-write/annotations.rs`): `PdfAnnotation.free_text:
Option<FreeTextContent {text, font_size, color, rotation}>` — text from
`/Contents` (`forms::decode_pdf_string`), size and colour from the `/DA`
string (`parse_default_appearance`: operand before `Tf`, last `rg`/`g`; size 0
or absent → 12pt black), rotation from the `/AP /N` stream's `/Matrix` less
the page's `/Rotate`. **Pinned lossless**: a box written, listed, deleted and
written again from what was read renders *pixel-identical*, across four
stored/view rotation combinations
(`a_text_box_read_back_can_be_written_again_identically`).
*State* (`app.rs`): `annotation_kind(target)`, `free_text_of(target)` (a
pending box as is, an existing one rebuilt from its content — **`None` when
its text holds characters the writer cannot draw**: rewriting must never
silently change what a box says, so such a box can only be deleted),
`begin_move_selected_text_box() -> Option<index>` (one undo step for the whole
drag) + `set_free_text_rect(index, rect)` (the drag's steps, no undo),
`replace_text_box(target, Option<FreeText>)` (re-edit; `None` removes;
**unchanged content is a no-op**, so opening and closing the editor rewrites
nothing), `recolor_selected_markup(color)` (keeps the markup selected; same
colour twice is not an edit), `selected_markup_color()`.
*Interaction, all with the Select tool:* a **press on a text box** selects it
and arms `ViewCache.text_box_move` (`text_box_move_pressed`; the press is
*taken*, so it starts no text selection — on markup or empty page it is not,
and step 4's click-on-release pick applies); the drag becomes a move only past
`MOVE_THRESHOLD = 3pt` (a click must not rewrite anything), is computed in the
page's **view space** and kept inside the page (`fit_in_view`), and the first
real movement calls `begin_move…` + one `refresh_view` (to hide an adopted
original natively). **Double click** on the page (`TouchArea.double-clicked` →
`selection-double-clicked` → `annotation-edit-requested`) or the row-2 **"Edit
text"** button re-edits: `reedit_selected_text_box` opens the typing box
loaded with the words, in the box's own size and colour, with
`TextBoxDraft.replaces = Some(target)`; the pending box being edited is left
out of the overlay; `commit_text_box` then routes to `replace_text_box`
(emptied text removes the box) and does a full `refresh_view`. A re-edited box
takes the *current* view rotation, so one typed before the page was turned
reads upright again. `on_selection_started` now commits the typing box first
for every tool (the focus-loss commit arrives after the press is handled).
**Recolour**: with text markup selected, row 2 shows that kind's palette
(`annotation-kind` 1 = markup, 2 = text box; `annotation-palette`,
`annotation-color-index` — −1 for a markup still in the file, whose colour is
not read); a swatch → `recolor_selected_markup`.
**Known limits:** adopting a text box written by *another* program re-typesets
it in Helvetica without its border, background or rich text (only our own
boxes are lossless); a box cannot be moved to another page or resized (only
moved, and it grows when re-edited); moving is press-and-drag on the box, so
text *under* a text box cannot be drag-selected with the Select tool; markup
cannot be moved (decision a). **Not clicked through by Claude** — the engine
round-trip and every state operation are tested; press/drag/double-click
behaviour is unverified on screen.
**Pointer feedback** (2026-11-16, user request after Phase 10: "it is
difficult to tell what action I'm doing"). Slint has no custom-image cursors,
so the feedback is two things. (1) **Cursor shapes that say what a press will
do** (`canvas.slint`, `selection-area.mouse-cursor`): Select tool — `move`
over a text box and `grabbing` while it is carried, `pointer` over markup,
`text` elsewhere; Markup tool — `text` (it marks text; was crosshair); Text
tool — `crosshair`; Image tool — `pointer`. The Select tool's part needs to
know what is under the pointer: `changed mouse-x/mouse-y` on the TouchArea
(only with tool 0 and `has-hover`) fire `hovered(x, y)` → root
`canvas-hovered` → Rust hit-tests with the new non-mutating
`AppState::annotation_at` (which `select_annotation_at` now wraps) and sets
`hover-kind` (0 nothing / 1 markup / 2 text box), **only when it changes** —
the callback runs on every pointer move. (2) **A tool badge riding beside the
pointer** (a 22px tag at mouse + (12, 14), no TouchArea so it never takes a
click, hidden while the typing box is open): with the Markup tool an "A" on a
band of the current colour (highlight), with a line of the colour under it
(underline) or through it (strike-through); with the Text tool a "T" in the
text colour. Colours come from new root properties `markup-color` (set in
`refresh_markup_settings`) and `text-tool-color`
(`refresh_text_box_settings`). Thumbnails and organizer cells show
`grab` / `grabbing` (they are draggable to reorder), sidebar tabs and the
thumbnail ✕ show `pointer`. Known gap: a text box that cannot be moved
(unsupported characters) still shows the `move` cursor. Not seen on screen by
Claude — compile-checked and launched only.
**Text controls follow what is in hand** (fix 2026-11-16, user report: "when
I double click a text I can add more text, but I cannot resize the text").
Two causes. (1) The size stepper and colour swatches were only shown with the
Text tool, while re-editing happens under the Select tool. (2) They were std
`Button`s, which **take the keyboard focus when clicked** — and the typing
box commits the moment its input loses focus, so even where visible, "A+"
closed the box instead of enlarging its text. Now: `toolbar.slint` has
**`QuietButton`** (a `TouchArea`, no `FocusScope` — clicking it moves no
focus; `Swatch` already was one) for A− / A+, and the controls show whenever
`text-controls` holds: Text tool, **or** a box is being typed
(`textbox-editing`), **or** a text box is selected with the Select tool
(`annotation-kind == 2`). `bindings::restyle_text_box` sends a change to
whatever is in hand: the box being typed is restyled live (and, only when it
is a *new* box, the tool's setting follows); else the selected text box
(`AppState::restyle_selected_text_box(size, color)` — one undo step, stays
selected, a box from the file is adopted/rewritten, same style = no edit);
else the Text tool's setting. `text_box_style` is the read side of the same
rule and feeds the label and active swatch (`textbox-size-label` is a string
now: "12", or "9.5" for another program's box; colour index −1 when off the
palette). Stepping uses `markup_settings::stepped_text_size(size, steps)`,
which works from sizes that are not on `TEXT_SIZES`. `app::fitted_text_box`
grows a box to hold its lines **along its own reading direction** (the stored
width for a box typed in a quarter-turned view), inside the page; a box never
shrinks. `MarkupSettings::text_color_index` was removed (unused). The pointer
badge keeps showing the *tool's* colour — what a new box will be. Font
*family* choice and resize handles were scheduled as Phase 13.
**Save image** (2026-11-16, user request: "it would be useful to also save
that image on your computer"). With the Image tool and a picture picked, row 2
has **"Save image…"** next to "Replace image…" (also Edit ▸ "Save image as…"):
an rfd save dialog (PNG / JPEG, suggested `<stem> - image pN WxH.png`) and the
picture is written **at its stored resolution** — its own pixels, not the size
it is drawn at. Decoding is **Poppler's** (`PdfDocument::extract_image(page,
rect)` → `pdf-render/src/images.rs` → `Page::image(id)`, a cairo surface
repacked to RGBA8: `ARgb32` un-premultiplied, `Rgb24`, `A8` as gray; anything
else is refused), so every filter and colour space Poppler reads works without
the write engine growing decoders; encoding reuses `export::export_page`
(atomic temp + rename). The picture is found by **where it is drawn** — the
editor lists images through lopdf and the engines share no identity.
**Poppler quirk pinned by test:** `PopplerImageMapping.area` reports a
non-square picture with **width and height exchanged** (a 160x40 frame comes
back 40x160, at the right top-left corner), so `images::mismatch` compares the
sides both ways round and lets the corner (≤ 2pt) decide. The mapping's fields
are not bound by poppler-rs 0.26 → read through the raw ffi struct, the
crate's **fourth confined `unsafe`** (plain-data copy, same pattern as
`signatures.rs` / `annotations.rs`). Known limits: a soft mask (transparency)
is not applied — the base picture is saved opaque; the match relies on
`list_images` rects, which still ignore page `/Rotate` (see the step 1 note),
so it can miss on stored-rotated pages; a staged replacement is not what is
saved (the original in the file is). Tests: every picture in `images.pdf`
extracts at its stored size, a replaced 40x10 red PNG comes back pixel-exact,
and list → extract → encode writes a 2x2 file. The dialog itself was not
clicked through.
**Hyperlinks with destination previews** (done 2026-11-16 — Phase 11; user
request: "I love how GNOME's Document Viewer shows a preview of the
destination, it works excellent with acronyms").
*Types* (`pdf-core`): `PdfLink {rect, target}` (rect: points, top-left origin,
the page as displayed — the convention everywhere), `LinkTarget::{Page {page,
view}, Unresolved(name), Uri(String), Other}` and `LinkView::{Top, WholePage,
At {x, y}}` (what to show of the destination page; `At` is top-left points).
`PdfDocument::links(index)` and `render_region(index, region, scale,
rotation)` (a clamped window of the page *as displayed under a view rotation*;
an empty result is an error). `Unresolved` is an in-document jump to a named
destination **nobody defined**; `Other` is everything not followable (Launch,
remote, JavaScript, named actions such as NextPage — not supported yet).
`Uri` is returned *as written, unchecked*; the app decides what to open.
*Engine* (`pdf-render/src/links.rs` — the crate's **fifth confined `unsafe`
module**, same raw-ffi pattern as `outline`/`signatures`/`annotations`/
`images`, since poppler-rs 0.26 binds none of `PopplerLinkMapping`/
`PopplerAction`/`PopplerDest`'s fields). **Coordinates, each verified against
`tests/corpus/links.pdf` including a `/Rotate 90` page:** *link areas* come
back in the page **as displayed** (already turned by `/Rotate`) but with the
origin at the **bottom-left** — only a flip against the displayed height; the
list comes back **reversed** (Poppler prepends), so it is reversed again to
file order; *destination points* come back in **raw user space** (unrotated,
not crop-box-relative) → shifted by `poppler_page_get_crop_box` and flipped
against its height; the stored `/Rotate` is **not reachable** from Poppler's
API, so on a page whose reported size is its crop box *swapped* the anchor is
dropped (`LinkView::Top`; a 180° page is undetectable and would be flipped —
known, rare). `/XYZ`'s "was a left/top given?" lives in a C **bitfield**
exposed as one `c_uint` (`change_left` = bit 0, `change_top` = bit 1) — a
test with `/XYZ null 70 null` pins it. Named destinations resolve through
`poppler_document_find_dest`; a name that does not resolve → `Unresolved`.
`renderer::rasterize_region` is the old `rasterize` generalized (which now
calls it with the whole page): the surface is the region's size, the origin
slides by `translate(-x·scale, -y·scale)` and the rotation is still done
against the *full* rotated page's device size; a test checks that a region
render equals the same crop of a full render **in all four rotations**.
*What a real Beamer deck taught*: about a third of its links are ones that Poppler
cannot resolve. All the internal ones are **named** destinations; those are `glo:*` —
**glossary/acronym entries whose targets were never written into the file** (the name
appears once in the whole PDF: the link itself). No viewer can preview those, so the hover says
why instead of showing nothing ("This link's destination is not in the
document ("glo:name")") — otherwise the feature looks broken on exactly the
documents the user had in mind. Beamer also puts every slide's destination a
point *above* the page's top edge (`y = −1`), which led to the next rule.
*App logic* (`app/src/links.rs`, pure + tested): `preview_geometry(page_size,
rotation, view, view_scale)` — a box of `PREVIEW_WIDTH × PREVIEW_HEIGHT` =
420×190 px at the reading zoom clamped to [1, 2], starting 8pt left / 14pt
above the destination point and **pulled back inside the page** rather than
cut; for **page-level destinations** (`Fit`, `Top`, or a point within 1pt of
the top edge — Beamer) the **whole page** fitted into 420×300 **when that is
still ≥ 0.55× readable** (a 16:9 slide is ~0.9; an A4 page would be ~0.36 and
gets the top-window instead). `jump_offset` = how far down to scroll.
`openable_uri`: only **`http`, `https`, `mailto`**, trimmed, no whitespace or
control characters, ≤ 2048 bytes — a PDF can put `file:`, `javascript:` or a
custom scheme in a link and a click must never run what the author chose;
anything accepted starts with a letter, so it can never be read as an option.
`open_uri` spawns `xdg-open` / `open` / `rundll32 url.dll,FileProtocolHandler`
(**Windows branch unverified**) and reaps the child on a thread. No new
dependency.
*State*: `Document::links(page)` caches per page behind a `RefCell` (the
pointer asks on every move); `AppState::link_at(page, point)` — **smallest area
wins** (a word inside a linked phrase). The render worker gained
`RenderTarget::Preview` (**highest priority**, declared before `Canvas`; a
document job still goes first) and `RenderRequest.region`.
*Interaction, Select tool only.* `canvas-hovered` (already fired on every
pointer move for annotation cursors) now also hit-tests links **after** our own
annotations: `page_point_inside` requires the pointer to be **on** the page
(selection clamps to the edge so a drag may wander; hovering must not, or the
grey gutter would count as an edge link). `set_hovered_link` acts only on a
*change*: it cancels the old preview, outlines the link (`link-hover-rects`, a
faint blue wash) and starts a 350 ms `Timer` (weak cache reference — the cache
owns the timer); `hover-kind` 3 = link → pointing-hand cursor.
`show_link_preview` then: web link → tooltip with the address; unresolved →
explanatory tooltip; page link → `preview_geometry`, a **`PreviewKey` (page,
region, scale, rotation) cache of 24 images** hit → shown at once, else a
`Preview` render request. `link_preview_serial` is bumped by every cancel, so
an outcome that arrives after the pointer moved on is dropped
(`deliver_link_preview`). The popup (`canvas.slint`, inside the Flickable, no
TouchArea so it never takes a click) is placed at where the pointer *was* when
asked (`link-preview-x/y`, so it does not chase the pointer), below it when
there is room in the visible area, above it when not, kept inside the width;
a picture + a "Page N" caption, or two lines of text. Dismissed by a press, a
scroll, a tool change, a zoom/relayout (`refresh_view`), the pointer leaving
(`hover-left`), a new document. **A click** (pointer travelled < `CLICK_SLOP`
= 4 px between press and release — *not* "nothing got selected": a shaky hand
selects the glyph under it and the link must still open; the hair-width
selection is dropped) follows the link **before** the annotation pick, so a
link wins over an annotation lying on it. Page jump: `jump_to_link_destination`
scrolls so the destination point sits `LINK_JUMP_MARGIN` = 48 px below the top
(page-level: the page top), refuses a deleted page with a message.
*History:* Back/Forward stacks of `ViewAnchor {page, offset}` — the page at the
top of the viewport and how far into it **in view-space points**, so a place
survives a zoom or relayout; capped at 50; a new jump clears Forward; entries
whose page was deleted are skipped. **View ▸ Back / Forward** (Alt+←/→, gated
on `can-go-back/forward`) and a row-1 **"↩ Back"** button.
*Tests:* engine — every link kind, named and dangling destinations, the
bitfield, `/Rotate`, region render = crop in four rotations; app — geometry
rules, URI policy (11 hostile and valid cases), `link_at`, worker `Preview`
priority and region request. **Known limits:** the preview shows the file on
disk (a *pending* highlight or text box is not drawn in it, like thumbnails);
preview and jump are for the Select tool only; the popup cannot be entered or
clicked (it vanishes when the pointer leaves the link, unlike Evince's
popover); named actions (NextPage/PrevPage…), Launch and remote links are
listed but not followed; a link lying on one of *our* annotations still wins a
click (so such an annotation can't be picked by clicking where it overlaps the
link); destinations on a `/Rotate 180` page
are mirrored. **The hover/click interaction was not exercised on screen by
Claude** (no virtual display here): engine and logic are tested, the app was
launched on the fixture and on the real deck, and the preview *content* for a
real citation was rendered and inspected as an image.
**Search stepping from the keyboard** (2026-12-28, user report: Enter only
re-ran the search, so stepping meant clicking ▲/▼). `toolbar.slint`'s
`search-step(forward)`, called from the search field's `key-pressed`: Enter /
Down = next, Shift+Enter / Up = previous while the field still holds
`submitted-query` and there are results; otherwise it runs the search. ▲/▼
hand the focus back to the field, and Ctrl+F selects the old query.
Confirmed working by the user.
**Search match options** (2026-12-28). `pdf_core::SearchOptions {match_case,
whole_words, ignore_accents}` (all off = the old search);
`PdfDocument::find_text_with(index, query, options)` is the trait method and
`find_text` a default-options shorthand. The engine uses Poppler's
`find_text_with_options`. **Poppler ignores its diacritics flag when the query
is not ASCII**, so `pdf-render/text.rs::without_accents` strips the query's
accents first (NFD minus combining marks), and leaves it as typed when the
result still is not ASCII (Greek, Cyrillic: accents stay significant).
`app/src/search_settings.rs` persists them at
`<config>/openpdfreader/search-settings`; fifth argument of `AppState::new`.
UI: an "Aa ▾" popup left of the search field, `primary` while any option is
on; a toggle re-runs the search at once. Corpus `accents.pdf` pins every
option. Confirmed working by the user.
**Signature library** (2026-12-28 — Phase 12, first item).
`app/src/signature_stamps.rs`: `SignatureStamps` is a *directory* of PNGs,
`<config>/openpdfreader/signature-stamps/<name>.png`, with no index file; the
name is the file stem and is unique. `add(source)` takes a PNG or JPEG,
applies its EXIF orientation (phone photos), re-encodes RGBA8 PNG and writes
temp + rename; a taken name gets " (2)", nothing is overwritten. Directory
0700 / files 0600 on unix. `AppState` owns it (sixth argument of `new`), outside
undo. `load_picture` / `has_transparency` are public: placing a stamp must read
files through `load_picture`. UI: Tools ▸ "Signature stamps…" (works with no
document) opens `ui/stamp_library.slint`: previews on white, a warning on
opaque pictures, two-click removal. The panel says a picture is not a digital
signature. `rename` refuses an empty, unusable or taken name (the row keeps what
was typed). Every control that vanishes hands the focus to the window first, or
Escape would stop closing the panel. **Out of scope by user decision
(2026-12-28): removing a scan's background** — stamps are expected to be
transparent PNGs already. Panel, clicks and keys checked with simulated window
events; confirmed working by the user.
**Placing a signature stamp** (2026-12-28 — **Phase 12 complete**).
*Writer* (`pdf-write/src/stamps.rs`): `pdf_core::Stamp {page, rect, picture:
Arc<StampPicture>, rotation}` → a standard `/Stamp` annotation whose `/AP`
form draws the picture, with an `/SMask` when it has transparency
(`images::image_streams`, shared with image replacement). `Edits.stamps` runs
after the free texts. Stamps sharing the same `Arc` share one embedded image.
`PageFrame::bounds` and `PageFrame::upright_matrix` now hold the `/Rect` and
`/Matrix` rules that free text and stamps have in common. `list_annotations`
also lists `/Stamp`, **including other programs'**, so those can be deleted.
*App*: `Tool::Stamp` (UI int 4). `AppState.active_stamp` holds the chosen
picture's *pixels*: renaming or removing the library file never affects what
is already placed. Choosing the tool takes the last chosen stamp, else the
first readable one; an empty library opens the panel instead. The panel's rows
have "Place". A click fits the picture in 150×75 pt centred on the pointer, a
drag sizes it, always in proportion and inside the page (`stamp_geometry.rs`).
A ghost of the picture follows the pointer. The new stamp stays selected:
"Smaller" / "Larger" (×1.15), Delete, and dragging it (Stamp or Select tool)
through the text-box move gesture, now `begin_move_selected` / `move_pending`.
**Known limits:** a stamp already in the file can be selected and deleted, not
moved or resized (its picture is not read back); no resize handles (Phase 13
plans them for text boxes — do both together); like other pending
edits, unsaved stamps show on the reading canvas only. Checked with
simulated window events: place, drag, resize, turn, undo, save, delete.
Confirmed working by the user.
*Checking on screen:* `take_snapshot` returns stale frames while the window is
not visible; run with `SLINT_BACKEND=winit-software`, which does not.
**Font choice for text boxes** (2026-12-28 — Phase 13, first item; replaces
the "WinAnsi only" limits of the free-text snapshots above).
`FreeText.font` / `FreeTextContent.font: Option<String>` is a family name,
`None` = the built-in Helvetica, still written exactly as before.
*Layout* moved to `pdf-write/src/text_face.rs`: **`TextFace`** (Helvetica or an
installed font) has `wrap`, `leading`, `height`, `supports`, `unsupported`, and
replaces the free `wrap_free_text` / `free_text_*` functions. App and writer
share it. The line pitch is 1.2 em, or the font's own ascent + descent if that
is larger. `installed_fonts()` runs `fc-list` and keeps, per family, the
upright face nearest Regular, *only* if it is TrueType with index 0 (for a
variable font: the instance its outlines draw by default); otherwise the family
is left out rather than offered in its Thin. CFF/.otf fonts are not offered.
**Scripts that need shaping** (Arabic, Hebrew, Indic, Thai, combining marks)
are refused by `needs_shaping` even if the font has them: text is written one
glyph per character and would come out garbled.
*Writer*: `free_text.rs::BoxFonts` draws through `SubstituteFonts::draw`, so a
font is one compressed subset per save however many boxes use it. The family is
stored in the standard `/DS` style string (`font-family:'…'`) and read back
from there; a box whose font is not installed can only be deleted, and a save
naming a missing font fails instead of changing the text.
*App*: `text_fonts.rs::TextFonts` (on `AppState`) lists and loads fonts lazily;
`textbox-font` in `markup-settings`. The font button and list act on whatever
is in hand, like size and colour (`TextBoxChange`). A font that lacks characters
already in the box is refused, with a message; on commit, characters the font
lacks still become `?`, and the message names them. `font_picker.slint` is an
in-window panel, **not a `PopupWindow`, and holds nothing that takes the
keyboard**: the typing box commits when its input loses the focus.
Checked with simulated clicks and keys: typing survives opening the list and
choosing. Known limits: no search field in the list; a save that also embeds a
substitute font for a text edit does not share its subset with the boxes.
**Single-key tools** (2026-12-28 — Phase 16, pulled forward). V / H / U / K /
T / I / S in the Tools menu, where "Mark up text" became Highlight, Underline
and Strike through (each sets the markup kind, then the tool). The shortcut
itself is conditional, `shortcut: root.tool-keys ? @keys("t") : @keys()`, and
**`enabled` is not used for it**: that greyed the entries out for the mouse
while the search field had the focus. `tool-keys` = `document-keys` minus
presentation, organizer and the open font list. Any new text field must be part
of `text-editing` (or of `modal-open`), or it will lose these letters. Checked
with simulated keys in all those states. As with the toolbar buttons, changing
tool drops the text selection (Ctrl+H is what highlights it).
**O, F P, F W and the dead menu** (same day). `O` (organize, both ways) and the
two-key sequences `F P` / `F W` (fit page / width; `fit-armed`, 1.5 s) live in
the root key handler (`letter-key`), because a `MenuItem` takes one shortcut and
no sequences; the menu titles name them.
**Slint trap:** a menu entry's id is renumbered whenever *any* property read by
*any* `MenuItem` is touched, even to an equal value through a binding, and an
open menu then ignores clicks. Opening a menu moves the focus, so **no
`MenuItem` may read anything that depends on the focus**: `text-editing` is
assigned, not bound, turns on with a field's focus and off only when the
document is used again (`leave-text`); `save-ready` does the same for Save while
a box is being typed. A relative path on the command line is made absolute in
`main.rs`. Checked with simulated clicks and keys.
**Bold and italic** (2026-12-28 — Phase 13, second item). `pdf_core::FontStyle
{bold, italic}` on `FreeText` / `FreeTextContent`; `/DS` carries it as
`font-weight` / `font-style`. Helvetica uses the four base-14 faces (bold has
its own AFM width table). For installed families `InstalledFont` keeps up to four
faces: a file of its own, or, for a **variable font**, the same file at a point
of its weight axis (`SystemFont.weight`, `subset_with_variations`; if that
subset fails the save fails, since the whole file would draw the wrong weight).
Italics that exist only as an axis, and later faces of a `.ttc`, are not used.
A missing style is refused with a message; choosing a font that lacks the
current style falls back to `TextFonts::nearest_style`. `TextFonts::face` and
`TextFace::load` / `built_in` take the style. UI: B / I buttons and Ctrl+B /
Ctrl+I in the root key handler (not menu entries: opening the menu would end the
typing). The choice persists as `textbox-style`.
*Found on the way:* Slint does not know "Helvetica" and drew it in the interface
font; `TextFonts::screen_family` uses what fontconfig stands in for it. And
**Poppler 26.08 crashes when two threads make their first page read at once**
(shared colour profiles set up without a lock; about 1 run in 10 of the
`text_layer` tests, older builds too): `document.rs::prepare_colour_profiles`
does that first read under a `Once`; 300 runs clean afterwards.
**Per-word looks and underline** (2026-12-28 — Phase 13, third item; replaces
the "one look per box" parts of the snapshots above).
*Model* (`pdf-core/src/text_runs.rs`): `FreeText.runs` / `FreeTextContent.runs`,
a list of `TextRun {len in bytes, look: TextLook {font, style, underline,
color}}` that must cover the text exactly (`runs_fit`; the writer refuses
otherwise). A box has one font size, by choice.
*Layout* (`pdf-write/src/text_layout.rs`): **`TextLayout`** is the only layout,
for writer, preview and typing box alike; it replaces `TextFace::wrap` /
`height` / `leading`. It also answers where the caret, a click and a selection
go. Runs of spaces are kept now. The underline has fixed metrics
(`UNDERLINE_OFFSET` / `_THICKNESS`), so it is one line across fonts.
*File* (`rich_text.rs`): `/DS` holds the first look, `/RC` (standard XHTML
subset) the runs when there are several. Reading ignores an `/RC` whose text is
not that of `/Contents`.
*Typing box* (`canvas.slint`): Slint's `TextInput` draws one look only, so it is
kept **transparent**, for the keyboard, clipboard and input methods, and the
words (`LaidOutText`), caret and selection are drawn from the layout. A
`TouchArea` over it handles the mouse; Up/Down/Home/End and Ctrl+Z/Y are
intercepted, because the field would answer from its own invisible layout and
its undo knows no looks. `text_draft.rs::TextDraft` works out each edit from old
text, new text and caret, and keeps the undo history of words *and* looks.
*Controls*: with words selected a change applies to them; with none, to what is
typed next (Ctrl+A for all); on a selected box, to all of it. The tool's setting
follows only in a new box with nothing selected. Mixed looks show as "Several
fonts" / no swatch. Underline: U button, Ctrl+U, `underline` in `textbox-style`.
Checked with simulated input, mixed fonts and turned pages included; **input
methods (dead keys, IBus) could not be simulated**.
*Checking on screen:* `winit-software` stretches page pictures by up to 0.4%
(its scale has 8 fractional bits) and ignores `transform-rotation`: neither is
the app's doing.
**Resize handles** (2026-12-28 — **Phase 13 complete**). `resize_handles.rs`
(pure) says where the handles are, which one is under the pointer and what a
drag gives; Rust draws none of it itself but sends the centres
(`resize-handles`). A text box has corners plus the middle of any side of at
least 40 px; it re-wraps while dragged, is never shorter than its text, and a
box exactly as tall as its text stays so when only its width changes. A stamp
has corners only and keeps its proportions, opposite corner fixed. The gesture
is `TextBoxMove` with a `handle`, worked out in `frame`: the view the box's text
reads upright in, so it is right on a page turned since. `hover-kind` 4–7 are
the handle cursors. One undo step per drag. Limits: a stamp already in the file,
or a text box that cannot be rewritten here, has no handles; (from the keyboard:
see "Final review"). Checked with simulated drags: new and
saved boxes, turned page, stamps, undo, save.
**Visual base** (2026-12-28 — Phase 17, step 1; positions unchanged, that is
step 2). **Rules, enforced by `crates/app/tests/interface.rs`:** literal colours
only in `ui/theme.slint`; every new foreground/background pair goes into that
test's contrast table; no Unicode character as an icon (arrows naming a key are
fine). `Theme.dark` is derived from the lightness of the toolkit's text colour,
because `Palette.color-scheme` may say "unknown"; the `page-*` tokens do not
change with the theme, since they lie on paper.
*Controls* (`controls.slint`): `ToolButton`, `PushButton`, `BadgeButton`,
`Swatch`, `Tab` (all on `Pressable`), `Field` (replaces `LineEdit` and the old
`PasswordField`), `Dialog`, `DialogText`, `CheckBox`, `DropDown`, `ScrollBar`.
The last three replace the toolkit's, whose colours follow the desktop's accent
and not `Theme`; only `ScrollView` / `ListView` remain, with their own bar
hidden, and the menus, which D5 replaces. A `TextInput` must set its selection
colours for the same reason. A click never takes the focus; Tab
does, unless `focusable: false`, which **every control shown while a text box is
typed must keep** until step 2 (D4). `tip` = name + shortcut, as tooltip and
accessible name. The tooltip lies *above* the `TouchArea`, or never shows.
*Palettes* reach the UI as `[PaletteColor {color, name}]`
(`markup_settings::color_name`), and the active name is written.
*Theme choice*: View ▸ Theme, `interface_settings.rs`, wired by
`bindings::wire_theme`, apart from `AppState`.
*Narrow windows*: labels turn into icons (`fit-labels` in `toolbar.slint`; it is
*set* on width changes, a binding would loop through the layout). With the text
controls the window still cannot go below about 1160 px: step 2 solves it.
**Layout** (2026-12-28 — Phase 17, step 2; replaces every "toolbar", "row 2" and
"status bar" of the snapshots above).
*Commands*: menu, context menus, bars and rail all go through `run(id)` in
`app.slint`; the menu lists there are the one table of titles and shortcuts, which
the shortcut dialog also reads.
*Menu* (`menu.slint`): F10 or Alt+letter opens it. Drawn by us on Linux;
`native-menu` keeps the system's on macOS and Windows, **still to be tried
there**. Slint has no menu role, so entries are announced as buttons: an accepted
limitation. Orca was not tried.
*Rules*: menu 32 px + main bar 44 px. No control of the bar or the rail may move
with the tool. **The page never jumps**: the pages always start 40 px down
(`inset` in `canvas.slint`), and the options bar covers that strip; Rust's canvas
height is the visible one, without it. The options bar starts at the right of the side panel, which gives way (see step 3).
The window's minimum is 900×480; below 1060 px the bar shows icons only.
*Options bar*: shows the active tool's options, or those of the selected
annotation (D3), whose markup kind can change too. *Typing box*: transparent,
accent border; Tab goes to the options and back. It ends with Esc, a click
outside (which only ends it: a new box needs another click, or a drag), another
tool, or focus in another field (`typing-over`); then the document has the
keyboard again. A box from the file is hidden while it is being edited.
*Notices*: `window.notify(…)` vanishes, `window.notify_error(…)` stays and must
say what to do. They never take the focus. Long tasks show in the bottom strip
with Cancel; saving runs in `background.rs`: no Cancel, and closing waits for it. OCR, one page
or all, always runs as the batch job; scanned documents get one notice each.
*Side panel*: 180–400 px, F9; width, tab and visibility persist in
`interface_settings.rs`.
*Checking on screen*: the window ignores a size set before it is shown; change the
preferred size instead.
**Search bar, Organize, error prevention** (2026-12-28 — Phase 17, step 3).
*Before it*: zoom percentages are for 96 dpi (1 pt = 96/72 px at 100 %), converted
in one place, maximum 600 %. No page is rasterized above 128 megapixels, and
neighbours of a page above 32 are reduced. Export and OCR still use 300 dpi whole.
*Highlights* are multiplied into the page picture by `multiply.rs` (Slint has no
blend modes); new ones carry `/BM /Multiply`. Search matches are still painted over.
*Options bar*: drops the hint, then the colour's name, then the swatches, which
become one button with a list. The panel's width is limited so that it fits.
*Errors opening*: `error.rs::OpenFailure`; the notice names the file, its tooltip the
path, and a missing recent file can be removed from the list there.
*Search*: `search_bar.slint` reports the area it covers and the current match is
scrolled, or the page lowered, clear of it. Its options are list 8.
*Lists* (`lists` / `show-list` in `app.slint`): every pop-up list, context menus
included, is a row there. `return-focus` says where the keyboard goes afterwards.
*Organize*: `organizer_cursor` is the page with the keyboard, `organizer_anchor`
where a Shift range starts. The cell width is `PageSize`, kept in
`interface-settings`. "Move to…" takes the new position of the first page.
*Undo in a notice* (`offer-undo`) goes away at the next edit (`edit-serial`), or it
would undo something other than what it names.
*Menu key / Shift+F10*: `context-by-key`; the thumbnail list is one Tab stop.
*Limits*: dragging does not scroll the grid at its edges ("Move to…" reaches any
page); after a save, the file is still reopened on the UI thread; Orca not tried.
**Keyboard and accessibility** (2026-12-28 — Phase 17, step 4; replaces what the
snapshots above say about `key-handler` having the focus).
*Focus*: `key-handler` only hears the keys nobody used. The focus of the document
is `page-keys`, or the page `cursor` of the grid in Organize. **Tab follows the
order of the elements in the file**, which is why `content-area` is written
options, tools, panel, document; `z` would change it. A hidden part must be
`visible: false`, or Tab reaches it.
*Zones* (`Zone` in `controls.slint`): F6 goes through main bar, options, tools,
panel, document, search and notices, skipping what is not there. `enter()` puts
the focus on a disabled scope: Slint then hands it to the next that takes it.
*Coming back*: every control numbers itself when it gets the focus
(`Keyboard.last`); `focus-document()` returns to that one if it still exists, or to
the document. Do not replace a model that did not change (`changed_palette`,
`refresh_form_widgets`): it destroys the control with the focus.
*Dialogs*: `Keyboard.modal` keeps Tab inside; a control outside a dialog that is a
`PushButton`, `CheckBox` or `Field` needs `in-dialog: false`.
*Lists* (pages, contents, bookmarks) are one Tab stop, gone through with the arrows.
*Shortcuts*: the menu tables and `other-keys` in `app.slint` feed the shortcut list;
`also` is a second key, answered by the key handler. `single-keys` turns off the
letters, F P / F W and + / -.
*Tests*: `accessibility_tests.rs` finds the focus by its ring. It needs Slint's debug
information, which `build.rs` asks for in debug builds, and `opt-level = 2` for
`i-slint-core`. New controls are covered by themselves; new dialogs must be added.
*Not possible without a mouse yet*: selecting any text but a search match, and
resizing a text box.
*Orca*: **it cannot read the text of the document** (pages are pictures, and Slint
1.17 gives AccessKit no text runs). The user tests it.

**Without a mouse, languages and sharpness** (2026-12-29 — Phase 17, step 5).
*Keys on the page* (`item-key` in `app.slint`, `bindings/page_items.rs`): Alt+↓/↑ go
through the annotations, or the images with their tool; Enter opens the options.
With the Text or Stamp tool, Enter places one (`Arranging`), the arrows move it 4 pt,
40 with Shift, and Esc ends. The panel's edge is a Tab stop.
*Texts*: every one is English inside `@tr()`, Rust's included: those are functions of
the global `Texts` (`ui/texts.slint`), called through `texts(&window)`. Whole sentences
only, never joined pieces. The Spanish is `crates/app/lang/es/LC_MESSAGES/app.po`,
built into the program by `build.rs`. **To add a text**: write it in `@tr()`, add its
entry to the `.po`, one line per text (`msgctxt` only for `@tr("context" => …)`,
`msgid_plural` for plurals), « » in Spanish. `tests/interface.rs` fails on a text
without `@tr()`, one without Spanish, an entry nothing uses, or a repeated Alt letter.
*Errors*: `texts::reason` turns an `AppError` into a sentence; the detail is logged.
*Language*: `InterfaceSettings` (`sys-locale` gives the system's) and
`select_bundled_translation`, which changes it at once; Rust then renews what it had
already written (`renew_texts`). **A `for` over a list of `@tr()` texts makes its rows
anew when the language changes, and the focus is lost**: loop over a number instead.
Tests must choose English themselves, since Slint starts in the system's language.
*Room*: Spanish is longer. Bars measure hidden copies of their buttons and give up
words for icons (`page-words` in `options_bar.slint`). Dialogs do not scroll: each must
fit in 900×480.
*Sharpness*: at 100, 125, 150 and 200 % the page on screen is pixel for pixel what
Poppler draws, with both `winit-femtovg` and `winit-software`.
*Checking on screen*: only one window at a time has the system's focus, so simulated
keys need a `WindowActiveChanged(true)` first when several run at once.

**Final review** (2026-12-29 — Phase 17, before the merge).
*Digital signatures*: `pdf_write::signature_coverage` says how much of the file each
signature covers: `WholeFile` only if its `/ByteRange` leaves out nothing but its own
`/Contents` (Poppler's `pdfsig` accepts more: `signed_gap.pdf`). Without that, "The
document has not changed" is not said. **None is shown green**: whether a certificate
was revoked can only be asked over the Internet (OCSP), and the program never connects:
see "No Internet connection". `texts.rs` puts
the warning first. Poppler crashes when two threads validate at once, hence the lock
in `pdf-render/signatures.rs`.
*Typing*: Undo and Redo of the bar are the ones of the box being typed
(`textbox-can-undo` / `-redo`); any change empties what could be redone.
*Alt+Shift+arrows* resize what is selected (`resize_selected`), 8 pt at a time, by its
right or bottom edge as seen.
*Menu*: `letters` of a `MenuRow` are its single keys, shown after the shortcut.
*Protect*: `LabeledField` keeps its name above. The permissions password is the
owner's (`asked_encryption`, checked with qpdf).
*The page does not jump* is now a test, at the start, middle and end.

**Complete copies** (2026-12-29, branch `corregir-copias-incompletas`; replaces what
the snapshots above say about edits that are "quiet no-ops" and about
`build_pending_edits`).
*One source*: `outputs.rs::Output` is **the only place that lists the pending
changes**; save, protect, extract, merge, print and export all start from it. Never
build `pdf_write::Edits` anywhere else in the app. Export draws a page of a temporary
copy, in a `PrivateFolder` (0700). Every output commits the box being typed first.
Its tests make one change of each kind and check each output: extend them with every
new kind of change.
*Nothing is left out in silence*: the writer fails with `WriteError::NotIncluded(Change)`
and leaves no file; `texts.rs::not_included` says which change and what to do.
*Looks* (`field_look.rs`): filled fields, underlines and strike-throughs carry an `/AP`,
because printing filters draw nothing else. `/NeedAppearances` is only left on for what
could not be drawn. A field whose value did not change keeps its look.
*Printing*: `flatten_for_printing` (qpdf) makes annotations part of the page, since
libcupsfilters 2.2.1 loses some. qpdf's exit code 3 means done, with warnings.
*Dates of signatures* are all in local time.
*Leaving a document*: `leave_document` asks about unsaved changes, for closing and for
opening another one; **every new way of opening a document must go through it**. What it
is left for waits in `ViewCache.leaving` and `go_on` goes there once the file is written.
Files can't be dropped on the window: Slint 1.17 takes no drops from other programs.
Links to other PDFs are not followed. The system opens a new window for each file.
*Signed documents*: any save writes the file anew and spoils its signatures, so
`ask_save`, `ask_save_as` and "Protect" warn first (`SignedStep`) if one is still good.
"Save As…" with nothing changed is a copy byte by byte (`copy_exactly`). A signature whose
bytes are not in the file (`SignatureCoverage::Mismatch`) is said to be not valid.
*OCR layer*: words beyond Latin-1 use Type 3 fonts that draw nothing (`BlankFonts`), so
every alphabet is kept; right-to-left words are written backwards, as they are seen.
*qpdf missing*: `WriteError::NoQpdf`; printing stops if there is something to flatten.
*Leaving the program*: dropping `RenderWorker` waits for its thread, or Poppler could go
away under it and crash. Nothing may keep the window's closures alive after it.
*Known gap*: Poppler 26.08 may show a certificate as not checked, see "Protected documents".

**Editing text without spoiling the line** (2026-12-29, branch `editar-texto-espacios`;
replaces what the text-replacement snapshots above say about how operators are rewritten,
several edits, and the white preview box).
*What was wrong*: a `TJ` was written back as one string, so every space that was a number
in it was lost (all of LaTeX); a space the font lacks was written anyway; and what is
drawn apart on the same line did not move.
*Writer*: `text_edit.rs` finds the words and decides; `font_facts.rs` says what a font has
(glyph included) and how wide it is; `text_lines.rs` places every glyph of the page
(`Layout`), plans what follows the change on *that* line, column or cell (`LineChange`)
and writes it. Only the words that differ are drawn again. `content_stream.rs` copies
every other operator **byte by byte**: lopdf rounds numbers and loses inline pictures.
*Refusals*: `TextEditability::Unsafe(UnsafeEdit)`, each with its sentence in `texts.slint`.
When in doubt, refuse. `Crowding` (past the margin, over something) is warned of first.
*Several edits* are made in order, each on the page as the ones before left it: never
merge or reorder them.
*App*: with pending text edits the open document **is** a private copy with them made
(`Document::show_text_edits`, `sync_text_edits`, inside `refresh_view`), so the screen is
what will be saved. `Document::shown_file` is that copy, for reading; outputs start from
`path`. Links, marks and pending marks follow their words (`LineShift`).
*Tests*: `text_edit_lines.rs`, on pages made by pdfTeX, LuaTeX, XeTeX and LibreOffice.
*Limits*: accents drawn as separate glyphs (old LaTeX fonts, OT1) are not found; standard
fonts that are not embedded are refused if the line has a glyph lopdf cannot name;
scripts that need shaping cannot be typed.

**Alignment when replacing text** (2026-12-29, branch `editar-texto-alineacion`).
*One mechanism*: `LineChange::align` works out a `Motion` (how far every point along the line
moves) from `TextEdit.alignment`; glyphs, underlines, links and marks all follow it. Justified
widens the spaces between words, within limits (`TextEditability::BadSpacing`).
*Nothing adds up*: `EditedLines` keeps the original ends of each line through the pending
edits, which are made again in order. A saved file starts afresh.
*Detection* (`text_align.rs`, pure geometry): a guess from the lines around; in doubt, left.
Reviewing an edit whose replacement is the original tells it (`TextEditReview.alignment`).
*Columns*: `Neighbourhood::parts` decides where a cell ends. Too few parts and an edit drags
the next cell; too many and the rest of the line stays behind. After touching it, change
random words of many documents and check that no other line moves.
*Dialog*: `AppState::set_trial_text_edit` shows the change on the page before it is made. It is
only in `show_text_edits`, never in `pending_text_edits`, so no output has it. Where a
review takes over 300 ms (`SLOW_TEXT_EDIT`) there is no preview, and the dialog says so.
*Limits*: short cells that are all as wide are often taken as left; in documents of over
100 MB opening the dialog and replacing block the window for seconds each.

**Protected documents** (2026-12-29, branch `conservar-proteccion`; replaces what the
snapshots above say about copies without a password and temporary files).
*Saving keeps the protection*: `encrypt.rs::save_keeping_protection` uses qpdf's
`--copy-encryption`, which keeps both passwords, the permissions and the method without
knowing the other password, and compares `--show-encryption` before and after. What can't be
kept is `ProtectionNotKept`, and the user chooses (`Keep`); known case: RC4 inside version 4,
which qpdf only writes as AES. A weak one (RC4, or revision 5) stays and is said.
*No copy without a password on the disk*: `Scratch` is a file in memory (`memfd`), used for
the text preview, export, print and what qpdf reads; decrypting comes back through a pipe.
The only file written is `<target>.openpdfreader.tmp`, already protected, mode 0600, renamed
at the end. **Never write a decrypted copy to a folder.** `clear_leftovers` removes, at start,
what older versions left in the temporary folder.
*Only `Output::save` keeps the protection*; `save_open` is for extracting and merging.
Whatever makes a new file from a protected or signed document must ask `may_lose` first;
that dialog starts on Cancel.
The limits of a document are respected: see "Limits of a document".
*Certificates "not checked"*: Poppler 26.08 may say it of a certificate that it can check, if
a document of the same signer was closed meanwhile. Not a fault of this program.
On big documents the dialog of text replacements blocks the window while it analyses.

**Limits of a document** (2026-12-30, issue #50).
*What is allowed*: `pdf_core::Allowed`, from Poppler, corrected with what only qpdf tells: whether
the password is the one of permissions (`Protection.owner`; Poppler goes on refusing sharp
printing) and whether the protection has just four permissions (revision 2: moving pages goes
with changing, forms with commenting). The accessibility permission is ignored on purpose, and
nothing given to screen readers may ever depend on `Allowed`.
*What needs what*: `restrictions.rs::Need` in Rust and `ui/restrictions.slint` for the commands,
with the same numbers. **Every new action goes into both.** It is checked three times: the
button or key (`run` in `app.slint`), the callback (`refused` in `bindings.rs`) and what does it
(`AppState::may` in each change, `Output::require` in each output). A new file without the
protection (extract, merge, protect again, save without it) needs `Need::Everything`.
*Unlocking* (`AppState::unlock`) lasts until the document is closed, saving included
(`keep_unlocked`), and never changes the file: its limits stay when saving.
*Printing*: with low resolution only, pages are printed as pictures of 150 dpi; the "print to a
file" of the system is refused in a document with limits, once its dialog is closed.
*Preference*: `document-restrictions` in `interface-settings`, on by default.
*Tests*: `restrictions_tests.rs` and `pdf-render/tests/allowed.rs`, with documents protected by
Ghostscript, LibreOffice, MuPDF and pypdf (`generate_restricted.py`).

**The font of a replaced text** (2026-12-29, branch `fuente-parecida`; replaces what the
snapshots above say about substitute fonts, `fc-match` and base-14).
*Order* (`font_choice.rs`, `SubstituteFonts::resolve`): the run's own font; the same one
embedded elsewhere in the document with those letters (`embedded_again`, not a substitute);
the same one installed; a known equivalent (`TexFont`: Computer Modern, cm-super, CMU →
Latin Modern at the nearest design size; `EQUAL_FAMILIES`); the most alike (`most_alike`,
by slant, weight, spacing, serif, widths, x-height and stem, measured on the outlines); and
Helvetica and its like. The whole new word is in one font.
*Installed fonts* come from one `fc-list` per edit. Never from `fc-match`: it answers with
something for any name. CFF fonts (`compact`, the `.otf` of Latin Modern) are embedded as
`/FontFile3 /CIDFontType0C`; text boxes still use TrueType only.
*Permissions* (`may_be_embedded`): installable or editable, subsets allowed. "Preview and
print" is refused, for text boxes too. No font comes with the program: adding one needs the
approval of the user.
*Resource names*: a page may already have a subset of the same font from an earlier save;
`register_font` never overwrites it.
*Dialog*: `TextEditReview.substitute` has the family and the missing letters. If it is
`equal` (the same family, or a known equivalent), it is only said; one that is just similar
is a warning that needs a second yes.
`uncover_edited_line` keeps the line in sight (`clear_place`, pure); it uses
`selected_rects`, since the selection on screen goes away with the preview. `PagePlace`
puts the page back at the end.
*Tests*: `text_edit_fonts.rs` compares ink and height of the letters with those of before,
on `letters_*.pdf`, and once more with the TeX fonts hidden (`FONTCONFIG_FILE`).
*Limits*: without Latin Modern nor CMU installed, a LaTeX word is only similar.

**Release scaffolding for v0.1.0** (2026-07-22, user request — first release,
"genuinely open source, anyone can read/build/use it"). Decision after a
portability audit: **v0.1.0 is Linux-only and says so** rather than claiming
the three platforms. The audit found the hard constraints, all now documented
in the README's Platform-support table and `docs/PACKAGING.md`: two C libs
that dynamically link (**Poppler**, **Tesseract**/Leptonica, + cairo/glib/
fontconfig) and two runtime CLIs (**qpdf**, **`fc-match`**); printing is
Linux/BSD-only (XDG portal, already `cfg(unix)`-gated) and font substitution
needs `fc-match` (degrades to base-14 without it) — neither crashes off Linux,
so macOS is *experimental/unverified* and Windows *not supported yet* (the
Poppler-on-Windows risk CLAUDE.md always flagged, still unproven — no CI). The
distribution story chosen is **build-from-source now** (most open, documented
per-distro: Fedora/Debian/Arch) with **Flatpak as the planned end-user route**
(bundles the C deps, sketched in PACKAGING.md; app id `com.edjmir.OpenPdfReader`).
New files: `LICENSE` (verbatim GPL-3.0 text), `README.md`, `CHANGELOG.md`
(Keep-a-Changelog, v0.1.0 dated), `docs/PACKAGING.md`,
`assets/icons/openpdfreader.svg` (the icon `assets/icons` always promised but
never held), `packaging/openpdfreader.desktop` (passes desktop-file-validate).
**The shipped binary is renamed `app` → `openpdfreader`** via a `[[bin]]` in
`crates/app/Cargo.toml` (package stays `app`, so `cargo run -p app` and the
smoke-test command are unchanged; the module is still `crate::app`). Next
release steps (not done): register a Forgejo Runner to get CI green, then add
macOS/Windows CI jobs before *claiming* either. (`v0.1.0` itself is done.)

---

## What Claude should NOT do
- Do not use `unwrap()` or `expect()` outside of tests.
- Do not mix PDF logic into `.slint` files or UI bindings.
- Do not add dependencies without justification, and verify versions on crates.io.
- Do not implement future-phase features while a current-phase task is unfinished.
- Do not generate placeholder `// TODO` code and leave it. Either implement it or
  note it explicitly here in CLAUDE.md.
- Do not write to the user's original file in place. Temp file + atomic replace, always.

---

## How we work (workflow)
- **Rules shared with the other contributors** (decision of the user, 2026-12-30; they
  replace "one active branch at a time" and merging straight into `main`).
  `CONTRIBUTING.md` has them whole:
  - Every piece of work starts with an issue of `OpenProjects/OpenPdfReader`, and has a
    short branch of its own, from the latest `main` and pushed to the project, not to a fork:
    `fix/12-espacios-al-editar`.
  - Commits: `type(PDF #N): Description`, checked by `.githooks/commit-msg` and
    `commits.yml`.
  - **Never add `Co-Authored-By: Claude …` nor "Generated with Claude Code"** to a commit,
    a pull request or an issue (decision of the user, 2026-12-30), whatever the tool
    suggests. Human co-authors are kept. The hook and Actions refuse those lines.
  - Changes reach `main` only through a pull request reviewed by the other person, with a
    merge commit. All the tests, clippy and the release build pass before. The branch is
    deleted on merging, never by force; the tags stay.
  - **The history of `main` is not rewritten again.** It was twice, on 2026-12-30, without
    touching any file: to link each commit to its issue, and then to take out the lines that
    named Claude as an author and give all the commits one address and one signing key.
    Hashes written down before then no longer exist.
- **One task per session.** Each Claude Code session tackles exactly one module or feature.
- **This file is the source of truth.** After each session, update "Current phase"
  here, and take what is finished out of `ROADMAP.md`. Claude has no memory between sessions — this file
  and the repository ARE the memory.
- **If a decision changes the architecture**, update the relevant section here
  before writing code.
- **Compile before considering a task done.** `cargo build` and
  `cargo clippy -- -D warnings` must pass with zero errors and zero warnings.

