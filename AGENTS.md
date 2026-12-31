# AGENTS.md

OpenPdfReader is a native, offline desktop PDF reader and editor in Rust (`2021`, MSRV `1.85`) + Slint `1.17` (**GPL-3.0-only**). Poppler reads/renders, `lopdf` + `qpdf` CLI write/encrypt, and Tesseract (`leptess`) runs OCR.

For full design notes, architectural history, and roadmap, read `CLAUDE.md` (later snapshots supersede earlier ones; trust current source code first). For UI/accessibility design decisions, see `docs/redesign/REDISENO_UI.md` (§12 `D1`–`D8` take precedence).

## Commands

Linux is the primary dev/CI platform. Native dependencies fall into two classes:
- **Link-time C libraries (`pkg-config`)**: `poppler-glib >= 23.8`, Cairo, GLib, Fontconfig, Tesseract, Leptonica, and `clang` (for `bindgen`; see `.cargo/config.toml` for the Fedora fallback).
- **Runtime & test CLI tools / data**: `qpdf`, `fc-list`, `fc-match` on `PATH`, plus Tesseract language packs (`eng` required, `spa` recommended; `mutool` is an optional test oracle). On native builds (`HOST == TARGET`), `crates/pdf-write/build.rs` and `crates/pdf-ocr/build.rs` fail fast when required host tools or `eng.traineddata` are missing (and warn if `spa.traineddata` is absent). Cross-compilation (`HOST != TARGET`) skips these checks automatically; two-stage packagers can opt out with `OPENPDFREADER_SKIP_HOST_TOOLS_CHECK=1` (`1`/`true`/`yes`/`y`, case-insensitive). See `README.md` for distro install commands.

```bash
cargo build --workspace
cargo build --release                                  # binary: target/release/openpdfreader
cargo run -p app -- path/to/file.pdf                   # package: app, binary: openpdfreader
cargo clippy --workspace --all-targets -- -D warnings  # mandatory: zero warnings
cargo test --workspace -- --test-threads=1             # single-threaded avoids Poppler/NSS contention
```

- Targeted suites: `cargo test -p pdf-core`, `cargo test -p app --test interface`, `cargo test -p app accessibility_tests -- --test-threads=1`.
- `qpdf` and Tesseract (`eng`) must be on `PATH` for full tests (`pdf-write/tests/protection.rs`, `app::outputs`, `pdf-ocr`); `mutool` is an optional oracle.
- Keep `with_debug_info(true)` in debug builds (`crates/app/build.rs`) and `opt-level = 2` for `i-slint-core` / `i-slint-backend-testing` (`Cargo.toml`) so `accessibility_tests.rs` works and stays fast. Use `SLINT_BACKEND=winit-software` for headless snapshots.

## Workspace Boundaries

- `crates/build-support`: Shared, zero-dependency (`std`-only) build-script helpers (`is_env_truthy`, cross-compilation and host-tool skip checks). Used strictly as `[build-dependencies]`.
- `crates/pdf-core`: Engine-agnostic traits (`PdfDocument`) and shared types (`PageRect`, `Rotation`, `TextRun`). Zero engine or UI dependencies.
- `crates/pdf-render`: Poppler + Cairo read/render backend. No `lopdf`, `pdf-write`, or Slint. Only crate allowed to use `unsafe`, confined to 5 raw-FFI modules (`outline`, `signatures`, `annotations`, `images`, `links`) with `#![deny(unsafe_op_in_unsafe_fn)]`.
- `crates/pdf-ocr`: Tesseract (`leptess`) + hOCR parser. Zero PDF structure code.
- `crates/pdf-write`: `lopdf` + `qpdf` write engine, fonts, forms, annotations, text/image editing, `Scratch`. Zero `unsafe`, zero UI types.
- `crates/app`: Declarative Slint UI (`ui/*.slint`, `snake_case.slint` filenames), Spanish translations (`lang/es/LC_MESSAGES/app.po`), and all Rust logic (`src/`). No Electron, webviews, Python/JVM runtimes, or Tokio (`async` uses `slint::spawn_local`, `app::background::run`, and `zbus`/`async-io`).

## Non-Negotiable Rules

### Security, Privacy & Licensing
- **Zero Internet connection (permanent):** Never add network calls (no OCSP/CRL/AIA fetches, telemetry, or update checks) or networking/TLS crates in `Cargo.lock` (enforced by `pdf-render/tests/offline.rs` and `app/tests/interface.rs`). Never show digital signatures as green/"valid".
- **Safe links & printing:** External links must pass `app/src/links.rs::openable_uri` (`http:`, `https:`, `mailto:` only). Printing uses the XDG portal fd handoff (`print.rs`)—never blind-print via `lp`.
- **GPL-3.0-only:** Every new dependency must be GPLv3-compatible, version-verified, and justified with a comment in `Cargo.toml`.
- **Never edit user PDFs in place or write decrypted copies to disk:** Write final files through `pdf_write::scratch::Replacement` (`.openpdfreader.tmp`, `0o600`, `sync_all`, atomic rename). Use `pdf_write::Scratch` (`memfd` via `/proc/<pid>/fd/<fd>` on Linux—never `/proc/self/fd/...`). Always invoke `qpdf @-` passing args/passwords on `stdin` (`in_one_line` rejects `\n`/`\r`; exit code `3` is success).

### Code, State & Engine Invariants
- **Software engineering, SOLID & DRY:** Always follow sound software/systems engineering practices and **SOLID** principles (Single Responsibility, Open/Closed, Liskov Substitution, Interface Segregation, Dependency Inversion). Avoid duplicated logic—extract well-documented, unit-tested shared helpers/crates (e.g., `crates/build-support`) instead of copy-pasting across crates or build scripts.
- **No `unwrap()` or `expect()` in production code** (use `Result` + `thiserror`), no global mutable state (except Poppler/NSS thread-safety locks in `pdf-render`), and no leftover `// TODO` placeholders.
- **Single output pipeline (`crates/app/src/outputs.rs`):** `Output::of(&AppState)` is the only place in `app` that builds `pdf_write::Edits` for user outputs—name every field explicitly (no `..Default::default()`), commit active `TextBoxDraft` first, and never silently drop edits (`WriteError::NotIncluded`). Route all close/open transitions through `leave_document`, and check `may_lose` / `warn_signed` before stripping encryption or signatures.
- **Threading & shutdown:** `PopplerDocument` is `!Send`; render scrolling views on `RenderWorker`, never on the UI thread. Capture `Weak` references in `ViewCache` timers and `on_close_requested` so `RenderWorker::drop` joins cleanly.
- **Coordinates & persistence:** Keep *display positions* (`page_order`) distinct from *original page indices*. `PageRect` is top-left PDF points in the displayed frame. Persist app config as dependency-free atomic UTF-8 files under `<config>/openpdfreader/` (do not add `serde`/JSON/TOML).
- **`pdf-write` pitfalls:** Preserve the pass order in `pdf-write/src/lib.rs::edited`. Call `pages::materialize_inherited` before mutating page `/Resources` and handle indirect `Object::Reference`s. Rewrite streams only via `ContentStream`, keep WinAnsi/stream data as raw `Vec<u8>`, discover fonts via `fc-list` (not `fc-match`, which is only for `helvetica_stand_in`), enforce `OS/2` editable-embedding permissions, never set `/C` on `/FreeText`, and never label signature stamps (`Tool::Stamp`) as cryptographic signing.

### UI, Accessibility & Translations (Enforced by `interface.rs` & `accessibility_tests.rs`)
- **Theme & icons:** Zero literal colors outside `ui/theme.slint` (add new pairs to the WCAG 2.2 contrast table in `interface.rs`). Zero Unicode icons (use Lucide SVGs in `ui/icons.slint`; `← ↑ → ↓` allowed only for key names). Import only `Palette`, `ScrollView`, `ListView` from `std-widgets.slint` (hide native scrollbars; set `selection-background-color:` on every `TextInput`).
- **100% i18n:** Wrap all UI text in `@tr(...)` (no concatenated fragments). Put Rust-facing strings in `ui/texts.slint` (no alphabetic literals in `bindings.rs`, `bindings/page_items.rs`, `texts.rs`). Keep `crates/app/lang/es/LC_MESSAGES/app.po` in sync: one unwrapped line per directive, Spanish guillemets `« »`, matching `{}` placeholders, no duplicates or unused entries, unique `Alt+<letter>` menu mnemonics in EN/ES.
- **Slint focus & modals:** Every interactive control needs `FocusRing`, `accessible-label`, `accessible-role`, and state properties. Set `in-dialog: false` on non-modal `PushButton`/`Field` (and `true` inside dialogs). Register new modals in `AppWindow.modal-open` and `accessibility_tests.rs`; return `reject` for non-Escape keys in `key-handler` while a modal is open. Never bind `MenuItem` properties to focus-dependent state or use `for x in [@tr(...)]` (use `for i in N:`).

## Documentation, Corpus & Git Workflow

- **Keep documentation in sync on every change:** Update `CLAUDE.md` (roadmap, current phase, design decisions), `AGENTS.md` (whenever commands, workspace boundaries, or mandatory rules change), `CHANGELOG.md`, and `README.md` / `docs/` as applicable before finishing a task.
- **Corpus licensing:** Commit only synthetic/redistributable PDFs (`tests/corpus/generate*.py`); put unredistributable real-world PDFs in git-ignored `tests/corpus/local-*.pdf`. Keep `*.pdf binary` in `.gitattributes`.
- **Branches & completion gate:** Work on one short-lived branch at a time (do not implement deferred/out-of-scope features unless asked). Before considering work done or merging to `main`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace -- --test-threads=1`, and `cargo build --release` must all pass cleanly. Delete merged branches with `git branch -d` (never force-push).
