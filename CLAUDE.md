# OpenPdfReader: project context

A native, lightweight PDF reader and editor in Rust, growing towards what Adobe Acrobat Pro
does. It is a long-term project: correctness and architecture matter more than speed.

**This file says what is true now**, by topic: decisions and their reasons, rules, traps and
known limits. It is read whole in every session, so keep it short:
- When something changes, **rewrite its lines here; never append a dated entry**. The history
  is in git (`git log -p CLAUDE.md`) and in `CHANGELOG.md`.
- Leave out what the code says by itself. Each module starts with a `//!` that tells what it does.
- What is planned, and its order, is only in [ROADMAP.md](ROADMAP.md). Commands and a summary of
  the rules are in [AGENTS.md](AGENTS.md); how to take part, in [CONTRIBUTING.md](CONTRIBUTING.md).

## License
**GPL v3**, always open. Every dependency must be compatible with it (GPL, LGPL, MIT,
Apache-2.0, BSD).

## Stack (final, non-negotiable)

| Layer | Technology |
|-------|------------|
| Language | **Rust** |
| Interface | **Slint** |
| Reading and rendering | **Poppler** (`poppler-rs`, cairo) |
| Writing | **lopdf**, and the **qpdf** program for protection and printing |
| OCR | **Tesseract** (`leptess`) |
| Build | Cargo workspace |

No Electron, web views, JVM, Python or other interpreted runtime.

### Two-engine architecture
Poppler reads and draws very well but hardly writes, so lopdf writes. Both are behind
abstractions of `pdf-core`, so that they can be changed without touching the interface. The two
share no object identity: an annotation or a picture listed by lopdf is found in Poppler by its
type and place.
- **qpdf is run as a program, not linked**: no FFI. Its arguments go through standard input
  (`@-`), so passwords are never in the list of processes. Exit code 3 means done, with warnings.
- **Poppler and not PDFium**: PDFium has no official binaries. Poppler is hard to build on
  Windows; that is reconsidered only with evidence from CI.

### System dependencies
The program must work on Linux, macOS and Windows. **Never take the system for granted**: what only
exists on one goes behind `#[cfg(…)]`, with an answer for the others that builds and fails clearly.

What is needed, whatever the system:
- *To build*: Rust, a C and C++ compiler, `pkg-config`, the whole `clang` (for bindgen), and the
  development files of poppler-glib (≥ 23.8, with a crypto backend for signatures), cairo, GLib,
  fontconfig, Tesseract and Leptonica. On Linux, also those of Wayland, xcb and xkbcommon.
- *To run*: `qpdf`, `fc-list` and `fc-match` (fontconfig) on PATH, and the Tesseract languages. Many
  tests need `qpdf`, `eng` and `spa`.

The commands to install it belong in the README, not here (so far it has those of Linux). State of
each system:

| System | State |
|--------|-------|
| Linux | Developed and tested |
| macOS | Being worked on: it builds, and some tests still fail |
| Windows | To be looked at later. Poppler and Tesseract need MSYS2 or vcpkg |

None is announced as supported until its tests pass there. Packages and Flatpak: `docs/PACKAGING.md`.
`.cargo/config.toml` has a path that is only for Fedora without the whole `clang`; it is harmless
elsewhere.

## Project structure

| Path | What it is |
|------|------------|
| `crates/pdf-core` | Traits and shared types. No engine code |
| `crates/pdf-render` | Reading, with Poppler |
| `crates/pdf-write` | Writing, with lopdf and qpdf |
| `crates/pdf-ocr` | Recognition, with Tesseract. No PDF structures |
| `crates/app` | The program: `ui/*.slint`, `src/app.rs` (state), `src/bindings.rs` (Slint ↔ Rust) |
| `crates/app/lang/es/…/app.po` | The Spanish of the interface |
| `assets/icons/lucide` | Interface icons (ISC, licence beside them) |
| `tests/corpus` | Test PDFs and the scripts that make them |
| `tests/support` | What the tests of several crates share, included with `#[path]` |
| `tests/golden` | Reference images of pages, and the versions they were made with |
| `tests/fonts` | The only fonts those pages see. They are not for the program |
| `fuzz` | Fuzz targets |
| `docs/redesign/REDISENO_UI.md` | Specification of the interface (Spanish). Its section 12 has the user's decisions, and wins over the rest |

The package is `app`; the program it builds is `openpdfreader`.

## Architecture principles
- PDF logic never touches the interface. `.slint` files define structure and style; Rust has
  the logic. The app depends on `pdf-core`, and on the engines only to open and write.
- No `unwrap()` or `expect()` outside tests: `Result` and `thiserror`. No global mutable state.
- **The user's file is never written in place**: a temporary file beside it, verified, renamed at
  the end. Data loss is unacceptable.
- **The scrolling views never rasterize on the UI thread**: see "Rendering".
- `unsafe` is only for what `poppler-rs` does not bind, each in its own small module of
  `pdf-render` (`outline`, `signatures`, `annotations`, `images`, `links`).
- One responsibility per module. Async only where it is really needed; there is no tokio.

## No Internet connection (decision of the user)
**OpenPdfReader never connects to the Internet**, and no feature may change that.
- *Why*: a reader sees private documents. Asking whether a certificate was revoked would tell its
  issuer that somebody is checking that signature, and when.
- *What it does not do*: ask about revoked certificates (OCSP, CRL), fetch issuers, look for
  updates, send statistics. The signatures window says so.
- *What others do*: links open in the browser, printing is the system's. Talking to the desktop
  (D-Bus, Wayland, X11) stays in the computer.
- *How it is kept*: signatures are checked with `WITHOUT_OCSP_REVOCATION_CHECK` and without
  `USE_AIA_CERTIFICATE_FETCH`. `pdf-render/tests/offline.rs` and `app/tests/interface.rs` check
  it. Poppler links libcurl only for `http` addresses, and we only give it files. To look again:
  `strace -f -e trace=socket,connect`, where only `AF_UNIX` may appear.

## Naming
- Rust and **all file names**, `.slint` included: `snake_case`. Types and Slint components:
  `PascalCase`. Slint properties: `kebab-case`.
- No abbreviations but the universal ones (`pdf`, `ui`, `id`, `ocr`).

## Dependencies
Each one is justified in a comment of its `Cargo.toml`: read it before changing versions or
features. Before adding one, check its current version on crates.io and its licence. Prefer what
is already in the lock.
- `cairo-rs`, `glib` and `gio` must match `poppler-rs`. `i-slint-backend-testing` must be at the
  exact version of `slint`.
- No font comes with the program; adding one needs the approval of the user.
- **lopdf 0.44 cannot read compact CMaps** (`>>def`, `currentdict/CMap`) and says nothing, which
  made scientific papers impossible to edit. `normalize_tounicode_streams` puts the spaces in. The
  test `the_compact_cmap_style_is_normalized_and_becomes_editable` checks that the raw file still
  fails: if it trips after an upgrade, take the workaround out.

## Testing & CI (non-negotiable quality gates)
- The three commands of `CONTRIBUTING.md` pass with no errors or warnings before a review.
- Every bug fix brings a test. What is written with lopdf is checked by opening it with Poppler,
  and by its pixels when it is about how it looks.
- **Corpus**: only files we generated or may clearly redistribute. Others go in
  `tests/corpus/local-*.pdf` (git-ignored), and tests must do without them.
- Code that parses or writes PDF bytes must be fuzzed: `fuzz/` (out of the workspace, nightly), one
  hour for each target before a version. `robustness.rs` opens the damaged files of
  `tests/corpus/broken/` and others changed at random in every test run. See `docs/FUZZING.md`.
  Reading with Poppler has no fuzz target yet.
- **Reference images** (`docs/REFERENCE_IMAGES.md`): `pdf-render/tests/golden.rs` compares pages with
  `tests/golden/`, made with one official version of Poppler, cairo and FreeType (Fedora's, until the
  Flatpak exists). Every pixel must be the same: never add a tolerance, and never write images from a
  test: only the `update_golden` example does, and a person looks at them.
- CI is Forgejo Actions, with Linux only so far. It does not run until a runner is registered
  (`docs/CI.md`): meanwhile, say on which system the checks were run.
- `interface.rs` checks the rules of the `.slint` files; `accessibility_tests.rs`, names, states
  and focus. New controls are covered by themselves; **new dialogs must be added**.
- *Checking on screen*: use `SLINT_BACKEND=winit-software`, or snapshots of a hidden window are
  stale. That backend ignores `transform-rotation` and stretches pages by up to 0.4 %. The size of
  the window can't be set before it is shown: change the preferred one. With several windows,
  send `WindowActiveChanged(true)` before simulated keys. Say what could not be tried on screen.

---

# How it works

## Coordinates and page numbers
- Rectangles are in points, from the **top left** corner of the page as it is displayed (crop box,
  turned by its `/Rotate`) and without the rotation of the view. `pdf_core::Rotation` goes to the
  view and back.
- To write, use `annotations::PageFrame`, which knows about `/Rotate`. `page_box_top_left` does
  not. **Known gap**: the OCR layer, the list of images and the form fields still ignore `/Rotate`.
- Poppler is not consistent: `find_text` and links count from the bottom left, selection from the
  top left, destinations are in raw user space. Its image areas exchange width and height.
- **Two kinds of page number**: `current_page` and the organizer use *display positions*; the
  engines, marks, search hits, bookmarks and `Edits` use the *original* number in the file.
  `original_page()` and `order_position()` convert; `None` is a deleted page.

## Pending changes
- `AppState` holds the changes until they are saved, and the screen shows them. Undo copies all of
  them (`EditSnapshot`): each change calls `push_undo` **once**, and not at all if nothing changes.
- **Tool, colours, zoom and bookmarks are not changes**: they are out of undo.
- **`outputs.rs::Output` is the only place that lists the pending changes.** Save, protect,
  extract, merge, print and export start from it; never build `pdf_write::Edits` elsewhere in the
  app. Every output first ends the text box being typed (`commit_text_box`). A new kind of change
  goes into its tests.
- **Nothing is left out in silence**: the writer fails with `WriteError::NotIncluded` and leaves no
  file; `texts.rs::not_included` says what to do.
- `pdf_write::edited` sets the order of the steps. Those of a page come before pages are moved,
  and merging is last, so appended documents are not touched.
- Annotations of the file are not changed in place: `AppState::adopt` marks the old one as deleted
  and makes a new pending one.
- Saving runs in `background.rs`, without Cancel, and closing waits for it. Then the file is opened
  again. "Save As…" with nothing changed copies byte by byte (`copy_exactly`).
- **Every way of leaving or replacing the document goes through `leave_document`**, which asks
  about unsaved changes.
- **Signed documents**: any save spoils the signatures, so `ask_save`, `ask_save_as` and Protect
  warn first if one is still good.

## Rendering
- Poppler objects stay in their thread. `render_worker.rs` has a thread with **its own document**.
  What only changes the picture (a form value, a hidden annotation) is sent to both documents.
- `RenderTracker` keeps the pictures of pages that only moved, and drops late results of an old
  layout. Previews of links go first, then canvas, grid and thumbnails.
- Zoom is for 96 dpi (100 % = 96/72 px per point), 600 % at most. On screen a page has 128
  megapixels at most, its neighbours 32; export and OCR use 300 dpi whole. At 100, 125, 150 and
  200 % the page is pixel for pixel what Poppler draws.
- Still on the UI thread: presentation mode, opening a document, and the analysis of a text
  replacement in a big one.
- Highlights and search matches are **multiplied** into the page picture (`multiply.rs`), since
  Slint has no blend modes.
- **Poppler crashes** when two threads do their first page read at once
  (`prepare_colour_profiles` avoids it) or check signatures at once (there is a lock). Dropping
  `RenderWorker` waits for its thread: nothing may keep the window's closures alive after it.

## Protected and restricted documents
- lopdf can't read encrypted files: qpdf decrypts them to memory. **Never write a decrypted copy to
  the disk yourself**: use `Scratch`, a file in memory on Linux and, elsewhere, one in a folder that
  only the user can read.
- **Saving keeps the protection** (`save_keeping_protection`, qpdf's `--copy-encryption`), compared
  before and after. If it can't be kept (`ProtectionNotKept`), the user chooses. A weak one (RC4,
  revision 5) stays as it is, and is said.
- Extracting and merging make files without protection: ask `may_lose` first; it starts on Cancel.
- Permissions only count if the permissions password differs from the one to open.
- **Limits of a document** (`pdf_core::Allowed`): every new action goes into
  `restrictions.rs::Need` **and** `ui/restrictions.slint`, with the same numbers. It is checked
  three times: the command (`run` in `app.slint`), the callback (`refused`) and what does it
  (`AppState::may`, `Output::require`). A new file without the limits needs `Need::Everything`.
- `unlock` takes the permissions password, lasts until the document is closed and never changes
  the file. A preference can ignore the limits; they are on by default.
- The accessibility permission is ignored on purpose: nothing given to screen readers may depend
  on `Allowed`.
- With low-resolution printing only, pages are printed as pictures of 150 dpi, and the system's
  "print to a file" is refused.

## Digital signatures
- They are checked, never created: signing wrongly is worse than not signing. Stamps are
  *pictures* of a signature, and must never be presented as digital signatures.
- `signature_coverage` says how much of the file each one covers. Without `WholeFile`, "The document
  has not changed" is not said. **None is shown in green**, because revocation can't be asked.
- Poppler 26.08 may say "not checked" of a certificate it can check, if a document of a signer
  already seen was closed meanwhile. It is not a fault of this program.

## Annotations
- Kinds written: highlight, underline, strikethrough, text box and stamp. Only those can be
  selected, stamps of other programs included. Marks are recoloured, not moved. A stamp already in
  the file can only be deleted.
- Underlines, strikethroughs, text boxes, stamps and filled fields carry an `/AP`: printing
  filters draw nothing else. Highlights are written with `/BM /Multiply`.
- **Text boxes**: `TextLayout` is the only layout, for file, preview and typing box alike. One size
  per box; font, bold, italic, underline and colour per word (`TextRun`), kept in `/DS` and `/RC`.
- The typing box is a transparent `TextInput` for keyboard and input methods; the words, caret and
  selection are drawn from the layout, and `text_draft.rs` has its own undo.
- Only installed TrueType fonts are offered, or Helvetica. Scripts that need shaping (Arabic,
  Indic, Thai) are refused. A box that can't be rewritten exactly can only be deleted.

## Replacing text in a page
- `text_edit.rs` finds the words and decides, `font_facts.rs` knows the font, `text_lines.rs` places
  every glyph and moves the rest of the line, `content_stream.rs` copies what does not change **byte
  by byte** (lopdf rounds numbers and loses inline pictures).
- **When in doubt, refuse** (`TextEditability`, `UnsafeEdit`), each with its sentence. There is no
  reflow. Text shared by several pages is refused.
- Several edits are made in order, each on the page the ones before left: never merge or reorder
  them. Meanwhile the open document **is** a copy with them made (`show_text_edits`); outputs still
  start from `path`.
- The dialog previews through `set_trial_text_edit`, which no output includes. If a review takes
  over 300 ms there is no preview, and it says so.
- *Alignment* (`text_align.rs`) is a guess; in doubt, left. After touching how cells are told apart
  (`Neighbourhood::parts`), change random words of many documents and check that no other line moves.
- *Font of the new word* (`font_choice.rs`), in this order: its own; the same one embedded elsewhere
  in the document; the same installed; a known equivalent (LaTeX → Latin Modern); the most alike;
  Helvetica. A font that is only similar needs a second yes. Choose from `fc-list`, **never from
  `fc-match`**, which answers anything. Respect embedding permissions ("preview and print" is refused).
- Embedded fonts are subsets in Type0/Identity-H with `/ToUnicode`: `subsetter` removes the `cmap`.
  `register_font` never overwrites a resource of an earlier save.
- *Limits*: accents drawn as separate glyphs (old LaTeX) are not found; fonts lopdf can't decode
  are not editable.

## Images, forms, OCR and pages
- *Images*: replacing rewrites the image object, so it changes on every page that draws it (the
  dialog warns). Proportions are kept with transparent padding, not by touching the page.
- *Forms*: lopdf lists and writes the fields, by full name; Poppler only draws them.
  `/NeedAppearances` stays only for what we could not draw.
- *OCR* never starts by itself. Recognition runs in a thread, one page at a time, and can be
  cancelled. The layer is invisible text over the original page; beyond Latin-1 it uses Type 3 fonts
  that draw nothing. Write content streams as **bytes**: through a `String` they get spoiled.
- *Pages*: `page_order` is the list of pages to keep, in order, and does reordering, deleting and
  extracting. Inherited attributes are written on each page before it is moved.
- *What goes with a page* (`leave_out`): all that is only of it, wherever it is written (bookmarks,
  fields, links, names, tags, layers…). `Edits::purpose` says the rest: `Document` (deleting) keeps
  what is of the document, and the window says so if it has attachments; `NewFile` (extracting) never
  has attachments, scripts, metadata or signatures; `Paper` is the same but signatures are still seen.
  Merging takes the signatures out. Every save ends by dropping the objects that nobody uses.
  Anything new that the writer adds to the catalog has to be thought of there, and its tests have a
  text in each place: add one.

## Links
- Only `http`, `https` and `mailto` are opened (`openable_uri`): a document must not choose what
  runs. Links to other PDFs, actions and programs are not followed.
- An in-document link whose destination was never written says so, instead of doing nothing.

## Printing
- The dialog is the system's, through the XDG portal: on macOS and Windows there is no printing yet.
  Without a portal nothing is printed: never send to a
  printer without asking. Annotations are flattened first (`flatten_for_printing`), because some
  filters lose them.
- Page ranges are left to the portal; "current page" and "selection" are done by us.

## Interface
**Layout**: menu 32 px and main bar 44 px; tools on the left rail; options bar for the active tool
or the selected annotation; side panel; floating notices. The window works from 900×480, and dialogs
do not scroll: each must fit there.
- **No control of the bar or the rail moves with the tool, and the page never jumps** when the
  options come and go (there is a test).
- *Commands*: menu, context menus, bars and rail go through `run(id)` in `app.slint`. Its menu lists
  are the one table of titles and shortcuts, which the shortcut list reads too.
- *Colours* only in `theme.slint`, each new pair in the contrast table of `interface.rs`. Icons are
  SVG, never characters. Use `controls.slint`, not the widgets of the toolkit.
- *Notices*: `notify` goes away; `notify_error` stays and must say what to do. They never take the
  focus. Undo in a notice goes away at the next change.
- *Typing box*: it stays open while the focus is in the options bar. It ends with Esc, a click
  outside (which makes no new one), another tool, or the focus in another field.
- *Menu*: ours on Linux, since Slint's can't be opened from the keyboard; the system's on macOS and
  Windows, still to be tried there.

**Keyboard and accessibility**
- Everything but selecting text must work without a mouse. Tab follows **the order of the elements
  in the file**; hidden parts need `visible: false`. F6 goes through the zones (`Zone`).
- `focus-document()` returns to the last control used, or to the document. Replacing a model that did
  not change destroys the control with the focus.
- Every control has a name, role and state. In a dialog `Keyboard.modal` keeps Tab inside; controls
  outside one need `in-dialog: false` if they are a `PushButton`, `CheckBox` or `Field`.
- Single keys (V, H, U, K, T, I, S, O, F P, F W, +, −) can be turned off. A new text field must be
  part of `text-editing` or `modal-open`, or it loses those letters.
- Orca reads the controls, not the text of the document: pages are pictures. **Never claim that the
  program "complies" with WCAG or ISO.**

**Texts**
- Every text is English inside `@tr()`, in whole sentences, never joined pieces. Those that Rust says
  are functions of `Texts` (`ui/texts.slint`). Each one needs its Spanish in `app.po`, one line per
  text, with « » for quotes; `msgctxt` only for `@tr("context" => …)`. `interface.rs` checks it.
- Errors become sentences in `texts::reason`; the detail goes to the log.
- Spanish is longer: bars measure hidden copies of their buttons and give up words for icons.
- Tests choose English themselves: Slint starts in the language of the system.

**Traps of Slint**
- Assigning to a property drops its binding, and the toolkit's `checked` is assigned on a click.
- No `MenuItem` may read anything that depends on the focus: opening the menu moves it, and the menu
  then ignores clicks. That is why `text-editing` is assigned, not bound.
- A `for` over a list of `@tr()` texts makes its rows anew when the language changes, and loses the
  focus: loop over a number.
- A `Flickable` without explicit size limits the whole window. The canvas one is
  `interactive: false`, or it steals the drags.
- A `PopupWindow`, or anything that takes the keyboard, would end the box being typed.
- `set_xdg_app_id` goes after `AppWindow::new()`. Files can't be dropped on the window.

## Settings on disk
Text files in `<config>/openpdfreader/`, written with a temporary file and a rename. A write that
fails is logged and never blocks; unknown or wrong lines are ignored. The stamps are PNG files in
`signature-stamps/`, with permissions only for the user.

---

# Plans

## Notes for what is in the roadmap
Decided or found out beforehand; the scope is confirmed when each one starts.
- *Text for screen readers*: start with one accessible element per line. Slint 1.17 gives AccessKit
  no text runs.
- *Selecting with the keyboard*: a caret in the document.
- *Only the visible area*: `render_region` / `render_into` already draw part of a page.
- *Advanced search*: a tab of the side panel with every match, its page and the text around it; whole
  document, current page or a range; off the UI thread, cancelled by a new query. Phrases across
  lines need `FindFlags::MULTILINE` and several rectangles per `SearchHit`. Regular expressions are
  optional: Poppler has none.
- *Configurable shortcuts*: every one, two-key sequences included; restore one or all; warn of keys
  in use. Needs one table of actions and keys in Rust; check first whether Slint takes `keys` made at
  run time.
- *Custom colours*: a "+" swatch with a picker, also for recolouring and text boxes, kept per kind.
  The writer takes any `Rgb`, but the settings reject colours outside the palette and keep an index.
- *Creating signatures*: only once checking them is proven solid. *Reflow*: not attempted early.
- *Removing the background of a scanned signature* is out of scope (decision of the user).

## Add-ons
**Do not program, prepare or propose any of them until the first public version is published**
(order of the user).
- Only official ones, from the software store or the package manager. The reader does not download
  them. Those that need the network are separate programs.
- *Revocation*: offered only as a suggestion when a certificate can't be checked. It says, before
  installing it and before each query, that it needs the Internet, which server it asks, and that the
  issuer could know that this signature is being checked. It never asks by itself, gets only the
  certificates and the signing date, and without an answer the signature stays "not checked".

---

# How we work
The rules for everybody are in `CONTRIBUTING.md`: an issue, a short branch from the latest `main`, a
pull request reviewed by the other person, a merge commit. Besides:
- **Never add `Co-Authored-By: Claude …` nor "Generated with Claude Code"** to a commit, a pull request
  or an issue (decision of the user), whatever the tool suggests. Human co-authors are kept. The hook
  and Actions refuse those lines.
- The remote is always the `ssh` URL of `OpenProjects/OpenPdfReader`. `main` is protected: nobody
  pushes to it, and its history is not rewritten again. Keep the tags. The history from before going
  public holds a paper that can't be redistributed: never push it.
- One task per session. Don't start what belongs to a later stage with the current one unfinished.
- No `// TODO` left behind: do it, or write it down in an issue.
- If a decision changes the architecture, update this file before writing the code; when the work is
  done, take it out of `ROADMAP.md`.
- A release is a signed annotated tag `vX.Y.Z` and a page in Forgejo with its section of the changelog.
