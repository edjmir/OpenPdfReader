//! Printing through the **system** print dialog.
//!
//! The desktop already owns a print dialog that knows the user's printers,
//! their paper sizes, duplex units and quality settings; reimplementing it
//! would be both a lot of UI and a worse one. So the whole conversation goes
//! through the XDG desktop portal (`org.freedesktop.portal.Print`), wrapped
//! by `ashpd`, in two steps:
//!
//! 1. `PreparePrint` shows the dialog and hands back the chosen settings
//!    plus a token.
//! 2. `Print` takes that token and a **file descriptor** of the document.
//!    The portal's design is that a sandboxed app can only print what it
//!    already has open, so the file is passed as an fd, never as a path.
//!
//! Between the two we materialize what is actually going to print: the
//! pending edits are baked into a temp PDF by [`Output`], which
//! "Save As…" uses too, so **what prints is what is on
//! screen**, not what is on disk.
//!
//! Page ranges are split by who can answer them. `Ranges` stays with the
//! portal: its backend passes the range to CUPS, against the file we send,
//! whose numbering is exactly what the user saw in the dialog. `Current` and
//! `Selection` cannot be delegated — CUPS has no idea which page we are
//! showing or which thumbnails are selected — so those become a keep-list on
//! the temp PDF instead, reusing the page-subset machinery that already backs
//! deletion and extraction.
//!
//! No UI types here: the caller snapshots a [`PrintRequest`] and shows the
//! outcome.

use pdf_render::PopplerDocument;

use crate::error::AppError;
use crate::outputs::Output;
use crate::restrictions::Need;

/// How sharp a document that only allows printing with low resolution is printed
/// (the limit that PDF viewers use).
const COARSE_DPI: f64 = 150.0;

/// Everything the print job needs, snapshotted before the dialog opens (no
/// application state may be borrowed across an await).
pub struct PrintRequest {
    /// The document with its pending changes, exactly as "Save" would write
    /// it. Cut down to some pages when the dialog asks for them.
    pub output: Output,
    /// Original page indices in display order — the pending view. Resolves
    /// the display positions below into pages the writer understands.
    pub page_order: Vec<usize>,
    /// Display position of the page being read.
    pub current_position: usize,
    /// Display positions selected in the organizer, empty when none are.
    pub selected_positions: Vec<usize>,
    /// Shown as the print dialog's title.
    pub title: String,
}

/// What came of a print request.
pub enum PrintOutcome {
    /// Handed to the printer.
    Sent(Printed),
    /// The user closed the dialog.
    Cancelled,
}

/// The pages handed to the printer.
#[cfg_attr(not(unix), allow(dead_code))]
pub enum Printed {
    Document,
    /// The one with that number.
    Page(usize),
    /// That many, the selected ones.
    Selected(usize),
    /// As typed in the dialog: "2-5,8".
    Ranges(String),
}

impl PrintRequest {
    /// Original page indices for a set of display positions, in the order
    /// given. Positions past the pending view are skipped — the page set can
    /// have shrunk since the snapshot.
    fn pages_at(&self, positions: &[usize]) -> Vec<usize> {
        positions
            .iter()
            .filter_map(|&position| self.page_order.get(position).copied())
            .collect()
    }
}

/// Bakes the pending edits into a copy, opened for reading. The portal only ever
/// sees the descriptor: the copy has no name in any folder, and lasts as long as
/// the job needs it.
pub(crate) fn spool(output: &Output) -> Result<std::fs::File, AppError> {
    output.require(Need::Print)?;
    // Better no paper than one that lacks a change: the system's filters lose
    // some annotations.
    let copy = pdf_write::flatten_for_printing(output.scratch()?)?;
    if !output.allowed.print_sharp {
        let pictures = PopplerDocument::open(copy.path())?.as_pictures(COARSE_DPI)?;
        copy.write(&pictures).map_err(|source| AppError::Io { path: output.source.clone(), source })?;
    }
    copy.into_file().map_err(|source| AppError::Io { path: output.source.clone(), source })
}

/// Runs the whole print conversation. `preparing` is told when the
/// pages start being written (true) and when they are (false).
#[cfg(unix)]
pub async fn print(mut request: PrintRequest, preparing: impl Fn(bool)) -> Result<PrintOutcome, AppError> {
    use ashpd::desktop::print::{
        PageSetup, PreparePrintOptions, PrintOptions, PrintPages, PrintProxy, Settings,
    };

    let proxy = PrintProxy::new().await.map_err(|error| AppError::PrintDialog(error.to_string()))?;

    // `has_current_page` / `has_selected_pages` tell the dialog which of its
    // range options make sense here; the portal ignores them below version 4.
    let options = PreparePrintOptions::default()
        .set_modal(true)
        .set_has_current_page(true)
        .set_has_selected_pages(!request.selected_positions.is_empty());

    let prepared = proxy
        .prepare_print(
            None,
            &request.title,
            Settings::default(),
            PageSetup::default(),
            options,
        )
        .await
        .map_err(portal_error)?;
    let prepared = match prepared.response() {
        Ok(prepared) => prepared,
        Err(error) => return outcome_of(error),
    };

    // Not paper, but another PDF, and one without limits.
    if prepared.settings.output_uri.is_some() && request.output.require(Need::Everything).is_err() {
        return Err(AppError::NotToAFile);
    }

    // Which pages we hand over. Anything the portal's backend can resolve
    // itself — all pages, or an explicit range — gets the whole document.
    let (keep, what) = match prepared.settings.print_pages {
        Some(PrintPages::Current) => {
            let pages = request.pages_at(&[request.current_position]);
            (pages, Printed::Page(request.current_position + 1))
        }
        Some(PrintPages::Selection) if !request.selected_positions.is_empty() => {
            let positions = std::mem::take(&mut request.selected_positions);
            let pages = request.pages_at(&positions);
            let what = Printed::Selected(pages.len());
            (pages, what)
        }
        _ => (
            Vec::new(),
            match prepared.settings.page_ranges.as_deref() {
                Some(ranges) if !ranges.is_empty() => Printed::Ranges(ranges.to_owned()),
                _ => Printed::Document,
            },
        ),
    };
    if !keep.is_empty() {
        request.output = request.output.only(keep);
    }

    preparing(true);
    let title = request.title.clone();
    let file = crate::background::run(move || spool(&request.output)).await;
    preparing(false);
    let file = file.unwrap_or(Err(AppError::Stopped))?;
    proxy
        .print(
            None,
            &title,
            &file,
            PrintOptions::default().set_token(prepared.token),
        )
        .await
        .map_err(portal_error)?
        .response()
        .map(|()| PrintOutcome::Sent(what))
        .or_else(outcome_of)
}

/// A closed dialog is not a failure; anything else is.
#[cfg(unix)]
fn outcome_of(error: ashpd::Error) -> Result<PrintOutcome, AppError> {
    match error {
        ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled) => {
            Ok(PrintOutcome::Cancelled)
        }
        other => Err(portal_error(other)),
    }
}

#[cfg(unix)]
fn portal_error(error: ashpd::Error) -> AppError {
    AppError::Printing(error.to_string())
}

#[cfg(not(unix))]
pub async fn print(_request: PrintRequest, _preparing: impl Fn(bool)) -> Result<PrintOutcome, AppError> {
    Err(AppError::PrintUnsupported)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    use std::io::Read;
    use std::path::{Path, PathBuf};

    use crate::app::{AppState, Document};

    /// Serializes the tests that touch the temp directory: they count the
    /// spool files left in it, and a spool another test is in the middle of
    /// writing (or its read-back copy) would be miscounted as a leftover.
    static TEMP_DIR: std::sync::Mutex<()> = std::sync::Mutex::new(());

    pub(crate) fn temp_dir_guard() -> std::sync::MutexGuard<'static, ()> {
        // A failed test poisons the lock; the others should still run.
        TEMP_DIR.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn corpus_three_pages() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/three-pages.pdf")
    }

    /// A request over the corpus document with no pending edits, the given
    /// page shown, and the given organizer selection.
    fn request(current: usize, selected: Vec<usize>) -> PrintRequest {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        PrintRequest {
            output: Output::of(&state).unwrap(),
            page_order: vec![0, 1, 2],
            current_position: current,
            selected_positions: selected,
            title: "Print test".to_owned(),
        }
    }

    /// Writes a spooled descriptor back out so the PDF can be reopened: the
    /// spool file is unlinked, so there is no path left to open it by.
    fn page_count_of(mut file: std::fs::File) -> usize {
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        assert!(bytes.starts_with(b"%PDF"), "the spool holds a PDF");
        let target = std::env::temp_dir().join("openpdfreader-print-readback.pdf");
        std::fs::write(&target, &bytes).unwrap();
        let count = Document::open(&target).unwrap().page_count();
        std::fs::remove_file(&target).unwrap();
        count
    }

    fn spool_files_left() -> usize {
        std::fs::read_dir(std::env::temp_dir())
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .starts_with(&format!("openpdfreader-print-{}-", std::process::id()))
                    })
                    .count()
            })
            .unwrap_or(0)
    }

    #[test]
    fn display_positions_map_to_original_pages_and_skip_stale_ones() {
        let mut request = request(0, Vec::new());
        // A reordered, shortened pending view: page 2 was deleted.
        request.page_order = vec![2, 0];

        assert_eq!(request.pages_at(&[0, 1]), vec![2, 0]);
        assert_eq!(request.pages_at(&[1]), vec![0]);
        // Positions past the pending view are dropped rather than panicking:
        // the page set can shrink between the snapshot and the dialog.
        assert_eq!(request.pages_at(&[1, 7]), vec![0]);
        assert!(request.pages_at(&[9]).is_empty());
    }

    #[test]
    fn the_spool_holds_the_whole_document_and_leaves_nothing_behind() {
        let _guard = temp_dir_guard();
        let before = spool_files_left();
        let request = request(0, Vec::new());

        // An empty keep-list means the whole pending view, as the portal's
        // own range handling expects.
        let file = spool(&request.output).unwrap();
        assert_eq!(page_count_of(file), 3);
        assert_eq!(
            spool_files_left(),
            before,
            "the spool is unlinked as soon as it is open"
        );
    }

    #[test]
    fn a_keep_list_spools_only_those_pages() {
        let _guard = temp_dir_guard();
        let mut request = request(1, Vec::new());
        // What the dialog's "Current page" resolves to at position 1.
        let pages = request.pages_at(&[request.current_position]);
        assert_eq!(pages, vec![1]);
        request.output = request.output.only(pages);

        let file = spool(&request.output).unwrap();
        assert_eq!(page_count_of(file), 1);
    }

    #[test]
    fn an_unreadable_source_fails_without_leaving_a_spool() {
        let _guard = temp_dir_guard();
        let before = spool_files_left();
        let mut request = request(0, Vec::new());
        request.output.source = std::env::temp_dir().join("openpdfreader-no-such-source.pdf");

        assert!(matches!(spool(&request.output), Err(AppError::Write(_))));
        assert_eq!(spool_files_left(), before);
    }
}
