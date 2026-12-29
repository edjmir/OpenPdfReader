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
//! pending edits are baked into a temp PDF with [`pdf_write::save_with_edits`]
//! — the same writer "Save As…" uses — so **what prints is what is on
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

use std::path::PathBuf;

use crate::error::AppError;

/// Everything the print job needs, snapshotted before the dialog opens (no
/// application state may be borrowed across an await).
pub struct PrintRequest {
    /// The document to print from; edits are applied to a copy of it.
    pub source: PathBuf,
    /// Pending edits, exactly as "Save" would write them. `page_order` is
    /// overwritten when the dialog asks for a subset.
    pub edits: pdf_write::Edits,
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
    /// Handed to the printer; `what` names the range, for the status bar.
    Sent { what: String },
    /// The user closed the dialog.
    Cancelled,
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

/// Bakes the pending edits into a temp PDF and returns it opened for reading.
///
/// The file is **unlinked as soon as it is open**: the portal only ever sees
/// the descriptor, so the bytes stay reachable for as long as the job needs
/// them while nothing is left behind on disk — not even if the process dies
/// mid-print. It lives in the system temp directory, never beside the user's
/// document.
fn spool(request: &PrintRequest) -> Result<std::fs::File, AppError> {
    // Unique per job: two prints can be in flight at once.
    static JOB: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let job = JOB.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let target = std::env::temp_dir().join(format!(
        "openpdfreader-print-{}-{job}.pdf",
        std::process::id()
    ));

    pdf_write::save_with_edits(&request.source, &target, &request.edits).map_err(|source| {
        AppError::Print {
            reason: format!("could not prepare the pages: {source}"),
        }
    })?;

    let file = std::fs::File::open(&target).map_err(|source| {
        // The written file is unreadable: clean it up, since the unlink
        // below is what normally takes care of that.
        let _ = std::fs::remove_file(&target);
        AppError::Print {
            reason: format!("could not open the prepared pages: {source}"),
        }
    })?;
    let _ = std::fs::remove_file(&target);
    Ok(file)
}

/// Runs the whole print conversation. `preparing` is told what is going on
/// while the pages are written, and an empty text when they are. Errors carry
/// a message meant for the user.
#[cfg(unix)]
pub async fn print(mut request: PrintRequest, preparing: impl Fn(&str)) -> Result<PrintOutcome, AppError> {
    use ashpd::desktop::print::{
        PageSetup, PreparePrintOptions, PrintOptions, PrintPages, PrintProxy, Settings,
    };

    let proxy = PrintProxy::new().await.map_err(|source| AppError::Print {
        reason: format!(
            "the system print dialog is unavailable ({source}). \
             It comes from xdg-desktop-portal — install or start it, or use \
             \"Save As…\" and print the copy from another application"
        ),
    })?;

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

    // Which pages we hand over. Anything the portal's backend can resolve
    // itself — all pages, or an explicit range — gets the whole document.
    let (keep, what) = match prepared.settings.print_pages {
        Some(PrintPages::Current) => {
            let pages = request.pages_at(&[request.current_position]);
            (pages, format!("page {}", request.current_position + 1))
        }
        Some(PrintPages::Selection) if !request.selected_positions.is_empty() => {
            let positions = std::mem::take(&mut request.selected_positions);
            let pages = request.pages_at(&positions);
            let what = format!("{} selected page(s)", pages.len());
            (pages, what)
        }
        _ => (
            Vec::new(),
            match prepared.settings.page_ranges.as_deref() {
                Some(ranges) if !ranges.is_empty() => format!("pages {ranges}"),
                _ => "the document".to_owned(),
            },
        ),
    };
    if !keep.is_empty() {
        request.edits.page_order = keep;
    }

    preparing("Preparing the pages to print…");
    let title = request.title.clone();
    let file = crate::background::run(move || spool(&request)).await;
    preparing("");
    let file = file.unwrap_or_else(|| {
        Err(AppError::Print { reason: "could not prepare the pages".to_owned() })
    })?;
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
        .map(|()| PrintOutcome::Sent { what })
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
    AppError::Print {
        reason: error.to_string(),
    }
}

#[cfg(not(unix))]
pub async fn print(_request: PrintRequest, _preparing: impl Fn(&str)) -> Result<PrintOutcome, AppError> {
    Err(AppError::Print {
        reason: "the system print dialog comes from the XDG desktop portal, \
                 which this platform does not provide yet"
            .to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::Read;
    use std::path::Path;

    use crate::app::Document;

    /// Serializes the tests that touch the temp directory: they count the
    /// spool files left in it, and a spool another test is in the middle of
    /// writing (or its read-back copy) would be miscounted as a leftover.
    static TEMP_DIR: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn temp_dir_guard() -> std::sync::MutexGuard<'static, ()> {
        // A failed test poisons the lock; the others should still run.
        TEMP_DIR.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn corpus_three_pages() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/three-pages.pdf")
    }

    /// A request over the corpus document with no pending edits, the given
    /// page shown, and the given organizer selection.
    fn request(current: usize, selected: Vec<usize>) -> PrintRequest {
        PrintRequest {
            source: corpus_three_pages(),
            edits: pdf_write::Edits {
                markups: Vec::new(),
                free_texts: Vec::new(),
                stamps: Vec::new(),
                deleted_annotations: Vec::new(),
                rotations: Vec::new(),
                page_order: Vec::new(),
                merge_with: Vec::new(),
                ocr_text: Vec::new(),
                source_password: None,
                form_values: Vec::new(),
                text_edits: Vec::new(),
                image_edits: Vec::new(),
            },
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
                            .starts_with("openpdfreader-print-")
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
        let file = spool(&request).unwrap();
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
        request.edits.page_order = request.pages_at(&[request.current_position]);
        assert_eq!(request.edits.page_order, vec![1]);

        let file = spool(&request).unwrap();
        assert_eq!(page_count_of(file), 1);
    }

    #[test]
    fn an_unreadable_source_fails_without_leaving_a_spool() {
        let _guard = temp_dir_guard();
        let before = spool_files_left();
        let mut request = request(0, Vec::new());
        request.source = std::env::temp_dir().join("openpdfreader-no-such-source.pdf");

        assert!(matches!(spool(&request), Err(AppError::Print { .. })));
        assert_eq!(spool_files_left(), before);
    }
}
