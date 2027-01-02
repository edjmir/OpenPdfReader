# Changelog

All notable changes to OpenPdfReader are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project
aims to follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- The limits of a document are respected: printing, copying, changing, moving pages,
  commenting and filling in forms, each on its own. What isn't allowed is disabled and
  says why. The permissions password unlocks it without opening it again, and
  Preferences has an option to ignore the limits.
- "Protect" can allow filling in forms without allowing comments.
- "Replace text" chooses the font by what it looks like when the original one lacks a
  letter: another copy of it in the document, the same one installed, a known equivalent
  (Latin Modern for the Computer Modern of LaTeX, at the same design size), or the most
  alike. The dialog says which letters are missing and which font will be used, and only
  asks for a second yes when that font is just similar.
- The "Replace text" dialog never covers the line being changed: it moves to the other
  side or, if there is no room, the page moves.
- Fonts whose makers don't allow them in documents that can be edited are neither
  embedded nor offered for text boxes.
- Saving a document that has a password or limits keeps them, whichever password it was
  opened with. If the protection is old and weak it says so, and if it can't be kept it asks.
- Extracting, merging or exporting from a protected document warns that the new file will
  not be protected; and from a signed one, that the new file will not have its signatures.
  The warning starts on Cancel.
- Copies made while working are kept in memory: no readable copy of a protected document
  is written to the disk. What earlier versions may have left in the temporary folder is
  removed when the program starts.
- "Replace text" keeps the alignment of the line: a centered title stays centered, a
  number on the right of its cell stays there, and in justified text the spaces give
  way. It proposes the alignment, you can choose another, and the page shows the
  change before you make it.
- The signatures window says that OpenPdfReader doesn't connect to the Internet, and
  whom to ask about a signature that matters. A test now makes sure of it.
- New layout: one main bar, the five tools in a column on the left, and a bar
  with the options of the active tool or of the selected annotation. Nothing
  moves when you change tool.
- The menu works from the keyboard (F10 or Alt+letter, arrows, first letters).
- Type a page number to go to it, and pick a zoom from a list (Ctrl+1: actual size).
- Selecting text offers Copy, Highlight, Underline, Strikethrough and Edit text;
  the right button opens a menu on the page and on the thumbnails.
- A selected highlight, underline or strikethrough can become another of the three.
- The side panel can be resized or hidden (F9), and stays as you left it.
- The interface is in English and Spanish. It follows the system, or choose in
  Preferences > Language; the change is immediate. Error messages say what
  happened in plain words.
- Without a mouse: go through the annotations with Alt+Up / Alt+Down (or through
  the images, with the Image tool), Enter opens the options and Delete removes the
  annotation; with the Text or Stamp tool, Enter places one, the arrows move it
  (further with Shift) and Esc ends. The edge of the side panel moves with the
  arrows too.
- Everything in the window can be reached with Tab, and F6 / Shift+F6 jump between
  its parts. Closing a dialog or a menu brings the focus back to where it was.
- Highlight, underline or strike a search match without the mouse (Shift+F10).
- Preferences can turn off the single-key shortcuts.
- Resize a selected text box or stamp with Alt+Shift+arrows.
- Controls tell screen readers their name, role and state. The text of the
  document is not readable by them yet.
- Preferences (Ctrl+,), Properties, and a list of keyboard shortcuts (Ctrl+?).
- Light and dark interface. It follows the system, or choose in View > Theme.
- Every icon button shows its name and shortcut when the pointer rests on it,
  colours have names, and the keyboard focus is always visible.
- Hyperlinks. Click a link to follow it: internal links scroll to the
  destination, web and mail links open in your browser or mail program.
- Link previews: rest the pointer on a link and, after a moment, a small
  window shows where it leads (the cited reference, the glossary entry, the
  slide) so you can read it without leaving your place. Links to a web
  address show the address; links whose destination is missing from the
  document say so.
- Back and Forward (Alt+Left / Alt+Right, and a Back button) return to where
  a link was followed from.
- Search options (the "Aa" button beside the search field): match case, whole
  words, and ignore accents ("pagina" also finds "página"). Remembered
  between sessions.
- Text boxes can be written in any installed TrueType font, picked from a list
  beside the text size. With a font that has them, Greek, Cyrillic, Chinese,
  Japanese and other characters can be written too. Not yet: scripts such as
  Arabic, Hebrew or Hindi.
- Single-key tools: V select, H highlight, U underline, K strike through,
  T text box, I image, S signature stamp. Also O to organize pages, F then P
  to fit the page and F then W to fit its width. They are listed in the menus
  and do nothing while you are typing.
- Bold, italic and underline for text boxes (B, I and U buttons, Ctrl+B / Ctrl+I /
  Ctrl+U), with the font's own bold and italic. A font without them says so.
- Words in one text box can differ in font, bold, italic, underline and colour:
  select them while typing and choose.
- Handles to resize a selected text box, whose words wrap again as you drag, or a
  signature stamp, which keeps its proportions.
- Signature stamps (Tools menu): a library for pictures of your signature
  (add, rename, remove), stored only on your computer, and a Stamp tool that
  places one on any page: click, or drag to choose the size. A placed
  signature can be moved, resized and removed; once saved, only removed. This
  is a picture, not a digital signature.

- Organize works from the keyboard, shows the selected pages with a border and a
  mark, has three page sizes, and "Move to…" as an alternative to dragging.
- Search shows how many matches there are, and never hides the current one.
- The Menu key and Shift+F10 open the menu of the page, the thumbnails or the
  selected pages.

### Changed
- Digital signatures: the warning comes first, and a signature is never shown as
  simply "valid". "The document has not changed" is only said when the signature
  covers the whole file; one that leaves something out says that too.
- Protect document: every field keeps its name in sight while you type.
- Menus show the single keys in the column of shortcuts, and only while they are on.
- Deleting pages offers Undo, and resetting their order asks first.
- A file that does not open says why, by its name; one that is gone can be removed
  from the recent files there.
- On narrow windows the options bar stays beside the side panel.
- Zoom percentages are for the size on paper (96 dpi): what was 133 % is now
  100 %. The maximum is 600 %.
- The window keeps answering while a document is saved, merged, extracted,
  protected or prepared for printing, and only closes once the file is complete.
- Large plans take less than half the memory at high zoom.
- A text box is typed on a transparent background, as it will look when saved,
  and a click outside only finishes it.
- Messages float over the page instead of taking a status bar. Errors stay until
  closed and say what to do.
- The start screen has an Open button, and its recent files work from the keyboard.
- Search from the keyboard: in the search field, Enter or Down goes to the
  next match and Shift+Enter or Up to the previous one. Ctrl+F selects the
  previous query, so typing replaces it.

### Fixed
- Deleting pages also takes out what belongs only to them: their bookmarks, form
  fields, links, tags, layers and labels. If the document has files attached, which are
  of no page, it says that they stay.
- A file made by extracting pages has only what is of those pages. It never has the
  attachments, scripts, metadata or digital signatures of the original. What is printed
  doesn't have them either, though signatures are still seen on paper.
- A merged file doesn't look signed when one of its documents was.
- Saving leaves nothing unused in the file, such as what was replaced or deleted.
- Replacing text no longer removes the spaces of the rest of the line, as it did in
  documents made with LaTeX. Only the words that change are drawn again; the rest of
  the line keeps its look and moves by the exact difference, with its underlines,
  links and marks. Other lines, columns and table cells stay where they are.
- Replacing text warns first if the line would go past the margin or cover something,
  and explains why when a text can't be changed safely, instead of spoiling it.
- A replaced text is shown on screen exactly as it will be saved, and can be replaced
  again.
- Opening another document asks about the changes not saved yet, as closing does. They
  used to be lost.
- Documents with digital signatures: saving changes or protecting warns first that the
  signatures will not be valid in the new file, and offers a copy. "Save As…" with no
  changes copies the file as it is, and its signatures stay valid.
- A signature spoiled by a later save is said to be not valid, instead of "this
  computer can't check signatures". The signing date says that it comes from the
  signer's clock.
- Recognized text keeps every alphabet (Greek, Cyrillic, Chinese, Arabic…).
- Closing the window while a page was being drawn could end in a crash.
- "Replace text" could end in a crash in pages with a damaged picture among their text.
- "Replace text" takes much less time in some pages with very long lines.
- "Save image…" saves the image that is seen, also after replacing it.
- Without qpdf, printing and protecting say so instead of leaving something out.
- Protected copies left out filled forms, replaced text and replaced images that
  were not saved yet; merged ones, filled forms; extracted pages and exported
  pictures, every change. All of them, and printing, now show the document as it is
  on screen, a text box still being typed included.
- When a change cannot be written, no copy is made, and the message says which one
  and what to do. It used to be left out in silence.
- Filled fields, underlines and strikethroughs could be missing on paper, or in
  programs that do not draw them by themselves.
- Closing the window while typing a text box asks before losing it.
- Protecting or extracting refuses to replace the open document with the copy.
- The expiry date of a certificate is in local time, like that of the signature.
- Redo looked available while typing a text box with nothing to bring back.
- Highlights no longer fade the text under them before saving.
- Changing the zoom could land on another page.
- Pages are drawn pixel for pixel at any screen scale: uneven letter strokes at
  100 % and soft pages at the others are gone. The same goes for thumbnails,
  Organize, link previews and presentation. Very large pages at high zoom keep
  the resolution they had, to spare memory.
- "Replace text": changing the text after the font warning asks again.
- After deleting pages, the page counter kept the old total, a search listed
  some matches twice, and "next page" could go past the last one.
- Menu entries did nothing when the menu was opened with the cursor in the
  search field or in a text box.
- A file given on the command line by a relative path did not open.
- Text boxes in Helvetica were shown in another font until saved.
- With the Text tool, the Organize and Present buttons fell off the toolbar on
  narrower windows.

## [0.1.0] — 2026-11-15

First public release. Developed and tested on Linux; see the README for the
state of other platforms.

### Reading
- Open PDFs (native file dialog, recent-files list with pinning, or
  `openpdfreader file.pdf` from the command line / "Open with").
- Continuous scroll, page thumbnails, fit-to-width / fit-to-page, zoom.
- Table of contents, bookmarks, two-page spread, presentation mode.
- Full-text search with highlighting; text selection and copy.
- Pages, thumbnails and the organizer grid render on a background thread, so
  heavy documents do not freeze the window.

### Annotating
- Markup tool: highlight, underline and strike-through, each with a palette
  of colours that is remembered between sessions.
- Text boxes: drag a box (or click) and type straight onto a page, with a size
  stepper and colours; saved as standard `/FreeText` annotations.
- Select annotations with a click; delete them (Delete key), recolour markup,
  move and re-edit text boxes — including ones already in the file.
- A small badge beside the pointer shows what the active tool will make.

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
- Replace an image on a page (PNG/JPEG), with a live preview; save a picture
  from a page to disk at its original resolution.
- Undo and redo (Ctrl+Z / Ctrl+Y) across every edit kind.

### Printing
- Print through the system print dialog (XDG desktop portal), with the
  on-screen edits applied and page-range/current/selection support.

### Interface
- Menu bar (File / Edit / View / Tools) plus a two-row toolbar whose second
  row is contextual to the active tool; every shortcut is listed in the menus.
- Persistent tool modes (select / markup / text / image).

### Known limitations
- Printing and system-font substitution are Linux-only (they use the XDG
  portal and `fc-match` respectively); the app degrades gracefully elsewhere.
- macOS is unverified; Windows is not supported yet.
- Text editing with reflow is intentionally out of scope.
- Digital-signature *creation* is not implemented (only validation).
- Text boxes are Helvetica only and can write Latin-1 text (plus curly quotes,
  dashes and €); font choice, per-word colour and resizing are planned.
- Annotations written by other programs can be deleted, but only text boxes
  made by this app are guaranteed to survive move / edit unchanged.

[Unreleased]: https://edjmir.com/OpenProjects/OpenPdfReader/compare/v0.1.0...main
[0.1.0]: https://edjmir.com/OpenProjects/OpenPdfReader/releases/tag/v0.1.0
