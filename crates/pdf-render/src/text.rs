//! Text search, selection and text-layer detection on Poppler pages.

use std::borrow::Cow;

use pdf_core::{PageRect, SearchOptions};
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

/// Whether the page carries at least one raster image but no extractable
/// text — the OCR-candidate signal (see `PdfDocument::is_image_only`).
/// Whitespace-only text counts as no text: some scanners emit stray
/// blank glyphs.
pub fn is_image_only(page: &poppler::Page) -> bool {
    let has_text = page.text().is_some_and(|text| !text.trim().is_empty());
    !has_text && !page.image_mapping().is_empty()
}

/// Precision multiplier for selection regions: poppler returns integer
/// rectangles at the given scale, so query at 4x and divide back to get
/// quarter-point precision.
const REGION_PRECISION: f64 = 4.0;

/// Glyph-level selection between two points in top-left page coordinates
/// (the convention poppler-glib's selection APIs use, unlike `find_text`).
pub fn select_on_page(
    page: &poppler::Page,
    start: (f64, f64),
    end: (f64, f64),
) -> (String, Vec<PageRect>) {
    let mut selection = poppler::Rectangle::new();
    selection.set_x1(start.0);
    selection.set_y1(start.1);
    selection.set_x2(end.0);
    selection.set_y2(end.1);

    let text = page
        .selected_text(poppler::SelectionStyle::Glyph, &mut selection)
        .map(|text| text.to_string())
        .unwrap_or_default();

    let rects = page
        .selected_region(
            REGION_PRECISION,
            poppler::SelectionStyle::Glyph,
            &mut selection,
        )
        .map(|region| {
            (0..region.num_rectangles())
                .map(|i| {
                    let rect = region.rectangle(i);
                    PageRect {
                        x: f64::from(rect.x()) / REGION_PRECISION,
                        y: f64::from(rect.y()) / REGION_PRECISION,
                        width: f64::from(rect.width()) / REGION_PRECISION,
                        height: f64::from(rect.height()) / REGION_PRECISION,
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    (text, rects)
}

/// `query` without its accents, when that leaves plain ASCII. Poppler
/// silently drops its ignore-diacritics option for a non-ASCII query, so
/// "página" would never find "pagina"; other scripts are left as typed.
fn without_accents(query: &str) -> Cow<'_, str> {
    let folded: String = query.nfd().filter(|&c| !is_combining_mark(c)).collect();
    if folded.is_ascii() {
        Cow::Owned(folded)
    } else {
        Cow::Borrowed(query)
    }
}

/// Searches for `query` on `page` under `options`, converting Poppler's
/// PDF-style rectangles (origin bottom-left) into top-left-origin
/// [`PageRect`]s as promised by the `pdf-core` trait.
pub fn find_on_page(page: &poppler::Page, query: &str, options: SearchOptions) -> Vec<PageRect> {
    let mut flags = poppler::FindFlags::DEFAULT;
    flags.set(poppler::FindFlags::CASE_SENSITIVE, options.match_case);
    flags.set(poppler::FindFlags::WHOLE_WORDS_ONLY, options.whole_words);
    flags.set(poppler::FindFlags::IGNORE_DIACRITICS, options.ignore_accents);
    let query = if options.ignore_accents {
        without_accents(query)
    } else {
        Cow::Borrowed(query)
    };
    let (_, page_height) = page.size();
    page.find_text_with_options(&query, flags)
        .iter()
        .map(|rect| {
            let (x1, y1, x2, y2) = (rect.x1(), rect.y1(), rect.x2(), rect.y2());
            PageRect {
                x: x1,
                // Flip: Poppler's y grows upward from the page bottom.
                y: page_height - y2.max(y1),
                width: (x2 - x1).abs(),
                height: (y2 - y1).abs(),
            }
        })
        .collect()
}
