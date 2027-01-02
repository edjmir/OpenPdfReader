//! Damaged files must end in an error or in a document, never in a crash or a
//! hang. Those that only hang Poppler are not tried here (#51).

#[path = "../../../tests/support/damage.rs"]
mod damage;

use std::path::Path;

use pdf_core::{PdfDocument, Rotation};
use pdf_render::PopplerDocument;

/// All that is read from a file when it is opened, and its first pages drawn.
/// Returns whether it opened.
fn read_and_draw(path: &Path) -> bool {
    let Ok(document) = PopplerDocument::open(path) else { return false };
    let _ = document.outline();
    let _ = document.signatures();
    let _ = document.has_form_fields();
    for page in 0..document.page_count().min(3) {
        let _ = document.is_image_only(page);
        let _ = document.links(page);
        let _ = document.find_text(page, "hello");
        let Ok((width, height)) = document.page_size(page) else { continue };
        let _ = document.select_text(page, (0.0, 0.0), (width, height));
        let _ = document.render_page(page, (600.0 / width.max(height)).min(1.0), Rotation::R0);
    }
    true
}

#[test]
fn every_broken_file_ends_well() {
    damage::every_broken_file("every_broken_file_ends_well", read_and_draw);
}

#[test]
fn files_changed_at_random_end_well() {
    damage::mutations("files_changed_at_random_end_well", 400, read_and_draw);
}
