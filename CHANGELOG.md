# Changelog

All notable changes to OpenPdfReader are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project
aims to follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- Highlight colours: a six-colour palette for the Highlight tool; the chosen
  colour is remembered between sessions.
- Underline and strike-through: the Highlight tool is now a Markup tool with
  a Highlight / Underline / Strike switch, each kind with its own remembered
  colour.

- Text boxes: a Text tool to type straight onto a page (drag a box or
  click, then type), with a size stepper and colours; written as standard
  `/FreeText` annotations.
- Select and delete annotations: click a highlight, underline,
  strike-through or text box with the Select tool, then press Delete (or
  use the toolbar button). Works on annotations already in the file and on
  ones not saved yet; Ctrl+Z brings them back.
- Move and re-edit text boxes: drag a text box with the Select tool to move
  it; double-click it (or use "Edit text") to change its words. Works on
  boxes already in the file.
- Recolour markup: select a highlight, underline or strike-through and pick
  a colour.
- Pointer feedback: a small badge beside the pointer shows what the active
  tool will make (highlight, underline, strike-through in the current
  colour, or a text box); the cursor turns into a move / grab hand over
  things that can be dragged and a pointing hand over selectable markup.
- Save image: with the Image tool, save the picked picture to a PNG or JPEG
  file at its original resolution.
- Redo (Ctrl+Y / Ctrl+Shift+Z), with a toolbar button.
- Shortcuts: Ctrl+Q quit, Ctrl+Plus / Ctrl+Minus zoom, Ctrl+0 fit page,
  Ctrl+2 fit width, F3 / Shift+F3 find next / previous, Home / End first /
  last page. Every shortcut is listed in the menus.
- `openpdfreader file.pdf` opens the file ("Open with" in file managers).

### Changed
- Pages, thumbnails and the organizer grid are rendered on a background
  thread: heavy documents no longer freeze the window, and zooming keeps the
  previous picture on screen until the sharp one is ready.

### Fixed
- Text size and colour could not be changed while re-editing a text box:
  the controls now appear while typing in a box or with one selected, and
  no longer close the box when clicked.
- The window froze for seconds ("not responding") on documents with heavy
  pages, on opening, zooming and after every edit or undo.
- Ctrl+Z and Ctrl+C stopped working after using the toolbar.
- Check marks in the Tools and View menus could go stale.
- Highlights on pages with a `/Rotate` entry (including pages rotated and
  saved by the app) were written in the wrong place.

## [0.1.0] — 2026-07-22

First public release. Developed and tested on Linux; see the README for the
state of other platforms.

### Reading
- Open PDFs (native file dialog, recent-files list with pinning).
- Continuous scroll, page thumbnails, fit-to-width / fit-to-page, zoom.
- Table of contents, bookmarks, two-page spread, presentation mode.
- Full-text search with highlighting; text selection and copy.
- Keyboard shortcuts throughout.

### Page manipulation
- Reorder, delete, extract and rotate pages (per-page, non-destructive view
  plus baked-in save).
- Merge multiple PDFs.
- PDF-Arranger-style organizer grid with multi-select batch operations.
- Export a page as PNG/JPEG.

### OCR
- Detect image-only pages; recognize them with Tesseract and overlay an
  invisible, searchable text layer (OCRmyPDF pattern).
- Per-page and whole-document batch OCR with progress and cancellation.
- Language-pack selection.

### Security
- Open password-protected files.
- Save AES-256 protected copies with per-permission restrictions (via qpdf).
- Read and validate existing digital signatures (CMS/PKCS#7).

### Editing
- Fill AcroForm fields: text, checkbox, choice and radio, edited in-canvas.
- Replace a text run in place, keeping its position and font; embeds the
  matching installed system font (subsetted) when the original cannot show the
  new characters, or a standard base-14 font as a fallback.
- Replace an image on a page (PNG/JPEG), with a live preview.
- Undo (Ctrl+Z) across every edit kind.

### Printing
- Print through the system print dialog (XDG desktop portal), with the
  on-screen edits applied and page-range/current/selection support.

### Interface
- Menu bar (File / Edit / View / Tools) plus a two-row toolbar whose second
  row is contextual to the active tool.
- Persistent tool modes (select text / highlight / pick image).

### Known limitations
- Printing and system-font substitution are Linux-only (they use the XDG
  portal and `fc-match` respectively); the app degrades gracefully elsewhere.
- macOS is unverified; Windows is not supported yet.
- Text editing with reflow is intentionally out of scope.
- Digital-signature *creation* is not implemented (only validation).

[0.1.0]: https://edjmir.com/edjmir/OpenPdfReader/releases/tag/v0.1.0
