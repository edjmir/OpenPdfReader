# Roadmap

**Goal**: a free, native and accessible PDF reader and editor that works without an
Internet connection.

This is the only list of what is planned. It has no dates. What is done is in the
[changelog](CHANGELOG.md); the technical decisions, in [CLAUDE.md](CLAUDE.md); and how to
take part, in [CONTRIBUTING.md](CONTRIBUTING.md).

## 1. First public version (0.2.0, Linux only)

- Adjustments to the notices and to the substitute font
- Respect the restrictions of PDF documents, with an option to turn it off
- Stability with damaged and very large PDFs, with fuzzing and reference images
- Recovery of unsaved changes if the program closes unexpectedly
- Review of security and licences
- Flatpak with minimal permissions and no access to the network
- Metadata, icon, screenshots and changelog

## 2. Later, in this order

1. Text of the document readable with screen readers
2. Selecting text with the keyboard
3. Text replacements in the background
4. Large plans: drawing only the visible area
5. Advanced search: list of results, range of pages, phrases across lines
6. Configurable shortcuts
7. Custom markup colours
8. Saving that keeps digital signatures valid
9. Windows and macOS

## 3. Official add-ons (optional)

- Symbols to LaTeX
- Zotero
- Checking for revoked certificates, as a separate program that says it uses the Internet

## Long term, undecided

- Editing text with paragraph reflow
- Creating digital signatures

## Not planned

- The reader connecting to the Internet
- Third-party add-ons
