//! Top-level application logic: opening documents and rendering pages.
//!
//! The app codes against the `pdf_core` traits; the only place a concrete
//! engine appears is [`Document::open`], where the Poppler backend is chosen.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pdf_core::{
    FontStyle, FreeText, Markup, MarkupKind, OutlineEntry, PageRect, PageText, PdfDocument, RenderedPage,
    Rotation, Stamp, StampPicture, TextEdit, TextLook,
};
use pdf_render::PopplerDocument;

use crate::bookmarks::Bookmarks;
use crate::error::AppError;
use crate::markup_settings::{MarkupSettings, LINE_PALETTE};
use crate::restrictions::Need;
use crate::search_settings::SearchSettings;
use crate::signature_stamps::SignatureStamps;
use crate::stamp_geometry::scaled_stamp;
use crate::text_fonts::TextFonts;
use crate::text_looks::{restyled, Lack, LookChange};
use crate::ocr_languages::OcrLanguages;
use crate::recent::RecentFiles;

/// Logical pixels per point at 100 %: 96 to the inch, 72 points to the inch.
const ACTUAL_SIZE: f64 = 96.0 / 72.0;

/// The view scale (logical pixels per PDF point) of a zoom percentage. With
/// [`percent_of_scale`], the only place that knows what 100 % means.
pub const fn scale_of_percent(percent: f64) -> f64 {
    percent / 100.0 * ACTUAL_SIZE
}

/// The zoom percentage of a view scale, see [`scale_of_percent`].
pub const fn percent_of_scale(scale: f64) -> f64 {
    scale / ACTUAL_SIZE * 100.0
}

/// Limits of the view scale, and the step of one zoom in or out.
pub const MIN_ZOOM: f64 = 0.1;
pub const MAX_ZOOM: f64 = scale_of_percent(600.0);
pub const ZOOM_STEP: f64 = 1.25;

/// How the page scale is chosen. Fit modes recompute on viewport changes;
/// zooming in/out from a fit mode switches to `Manual`.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum ZoomMode {
    #[default]
    FitPage,
    FitWidth,
    Manual(f64),
}

/// The PDF header may legally appear anywhere in the first 1024 bytes —
/// real-world files exploit that tolerance, so we honor it too.
const HEADER_SEARCH_WINDOW: u64 = 1024;
const PDF_MAGIC: &[u8] = b"%PDF-";

/// Vertical gap between pages and horizontal gap within a spread, in
/// logical pixels. The sidebar's thumbnail column mirrors this value as its
/// padding/spacing in `ui/sidebar.slint`; the main canvas takes all its
/// geometry from [`PageLayout`].
pub const PAGE_SPACING: f64 = 10.0;

/// How pages are arranged horizontally.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum SpreadMode {
    #[default]
    Single,
    /// Book-style spread: first page alone, then pairs (2-3, 4-5, …).
    Dual,
}

/// What a press and drag on the page canvas does.
///
/// The active tool **stays selected** until it is changed (Escape returns to
/// the default), the way markup tools work in every editor. Before this the
/// canvas always selected text, so "highlight" meant select-then-press a
/// button rather than pick-a-tool-and-use-it.
///
/// This is view state, not a document edit: it is kept across documents like
/// the zoom and spread modes, and it is deliberately outside the undo history.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Tool {
    /// Drag selects text (Ctrl+C copies it, Ctrl+H highlights it).
    #[default]
    SelectText,
    /// Drag selects text and marks it up when released — as a highlight,
    /// an underline or a strike-through, per the tool's kind setting
    /// (`MarkupSettings::kind`).
    Markup,
    /// Click picks the picture under the pointer, for replacement.
    PickImage,
    /// Drag (or click) places a box to type text into, straight on the page.
    TextBox,
    /// Click (or drag) places the chosen signature picture.
    Stamp,
}

/// An annotation the user can select: one already in the file, or one made
/// this session and not saved yet (named by its place in the pending list —
/// valid until that list changes, which always drops the selection).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotationTarget {
    Existing(pdf_core::AnnotationId),
    PendingMarkup(usize),
    PendingFreeText(usize),
    PendingStamp(usize),
}

/// Where something is for a reader: its page as displayed, and its top left
/// corner there.
struct ReadingPlace {
    position: usize,
    y: f64,
    x: f64,
}

impl ReadingPlace {
    fn total_cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.position
            .cmp(&other.position)
            .then(self.y.total_cmp(&other.y))
            .then(self.x.total_cmp(&other.x))
    }
}

/// The next of several things in order, whose pages are `positions`, going
/// round. With none selected: the first from page `current` on, or the last up
/// to it.
fn step_from(selected: Option<usize>, positions: &[usize], current: usize, forward: bool) -> Option<usize> {
    let count = positions.len();
    if count == 0 {
        return None;
    }
    Some(match selected {
        Some(index) if forward => (index + 1) % count,
        Some(index) => (index + count - 1) % count,
        None if forward => positions.iter().position(|&position| position >= current).unwrap_or(0),
        None => positions.iter().rposition(|&position| position <= current).unwrap_or(count - 1),
    })
}

/// The library picture the stamp tool places. Holds its own pixels, so a
/// stamp already placed does not depend on the library any more.
#[derive(Clone)]
pub struct ActiveStamp {
    pub name: String,
    pub picture: Arc<StampPicture>,
}

/// Width of the box a plain click makes with the text-box tool, in points.
pub const DEFAULT_TEXT_BOX_WIDTH: f64 = 200.0;

/// A drag shorter than this on either axis (points) counts as a click: the
/// box gets the default size instead of a sliver nobody can type in.
const MIN_TEXT_BOX_DRAG: f64 = 12.0;

/// Whether a press and release with the Text tool, in points, is a click and
/// not the drawing of a box.
pub fn is_text_box_click(start: (f64, f64), end: (f64, f64)) -> bool {
    (end.0 - start.0).abs() < MIN_TEXT_BOX_DRAG || (end.1 - start.1).abs() < MIN_TEXT_BOX_DRAG
}

/// The box the text-box tool makes for a press at `start` and a release at
/// `end`, both in the page's **view** space (points, top-left origin, the
/// page as currently displayed, `view_size` large). A real drag gives that
/// rectangle; a click gives a default-width, one-line box whose top-left is
/// the click. Either way it is at least `min_height` tall (one line of the
/// current font) and lies inside the page.
pub fn text_box_view_rect(
    start: (f64, f64),
    end: (f64, f64),
    view_size: (f64, f64),
    min_height: f64,
) -> PageRect {
    let (x, y, width, height) = if is_text_box_click(start, end) {
        (start.0, start.1, DEFAULT_TEXT_BOX_WIDTH, min_height)
    } else {
        let (width, height) = ((end.0 - start.0).abs(), (end.1 - start.1).abs());
        (start.0.min(end.0), start.1.min(end.1), width, height)
    };
    fit_in_view(
        PageRect {
            x,
            y,
            width,
            height: height.max(min_height),
        },
        view_size,
    )
}

/// Moves (and, when larger than the page, shrinks) `rect` to lie inside a
/// view of `view_size`.
pub fn fit_in_view(rect: PageRect, (view_width, view_height): (f64, f64)) -> PageRect {
    let width = rect.width.min(view_width);
    let height = rect.height.min(view_height);
    PageRect {
        x: rect.x.clamp(0.0, view_width - width),
        y: rect.y.clamp(0.0, view_height - height),
        width,
        height,
    }
}

/// `free_text` with its box made tall enough for every line of its text at
/// its font size — growing downwards *as the text reads* (so sideways on
/// the page for a box typed in a turned view) and staying inside the page.
/// A box that is already tall enough is returned unchanged. `page_size` is
/// the unrotated page size.
pub fn fitted_text_box(free_text: FreeText, fonts: &TextFonts, page_size: (f64, f64)) -> FreeText {
    // Work in the view the box was typed in, where lines run left to right.
    let in_view = free_text.rotation.apply_to_rect(free_text.rect, page_size);
    let needed = fonts
        .layout(&free_text.text, &free_text.runs, free_text.font_size, in_view.width)
        .height();
    if needed <= in_view.height {
        return free_text;
    }
    let grown = fit_in_view(
        PageRect {
            height: needed,
            ..in_view
        },
        free_text.rotation.apply_to_size(page_size),
    );
    FreeText {
        rect: view_rect_to_page(grown, page_size, free_text.rotation),
        ..free_text
    }
}

/// Maps a rectangle in a page's rotated view back onto the unrotated page
/// — the inverse of [`Rotation::apply_to_rect`]. `page_size` is the
/// **unrotated** page size.
pub fn view_rect_to_page(rect: PageRect, page_size: (f64, f64), rotation: Rotation) -> PageRect {
    let (ax, ay) = rotation.unapply_to_point((rect.x, rect.y), page_size);
    let (bx, by) =
        rotation.unapply_to_point((rect.x + rect.width, rect.y + rect.height), page_size);
    PageRect {
        x: ax.min(bx),
        y: ay.min(by),
        width: (ax - bx).abs(),
        height: (ay - by).abs(),
    }
}

/// The other page of `page`'s dual-mode row, when it has one.
pub fn dual_partner(page: usize, page_count: usize) -> Option<usize> {
    if page == 0 {
        return None; // the cover stands alone
    }
    let partner = if page % 2 == 1 { page + 1 } else { page - 1 };
    (partner < page_count).then_some(partner)
}

/// Position and size of one page at the current scale, in logical pixels.
/// `x` is relative to the content block (of width `content_width`); the UI
/// centers that block in the viewport and offsets everything by it.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct PagePlacement {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Arrangement of all pages at a given scale: absolute placements including
/// [`PAGE_SPACING`] gaps and margins. Pure math — the continuous-scroll
/// view asks it what is visible where.
#[derive(Default)]
pub struct PageLayout {
    placements: Vec<PagePlacement>,
    total_height: f64,
    content_width: f64,
}

impl PageLayout {
    /// Uniform scale over page sizes in points — the main page column.
    /// Rows hold one page ([`SpreadMode::Single`]) or up to two
    /// ([`SpreadMode::Dual`]); rows center horizontally in the content
    /// block, pages center vertically within their row.
    ///
    /// Every page starts and ends on a whole pixel of the screen, which has
    /// `pixel_ratio` of them per logical one. Its size is rounded up like the
    /// rasterizer rounds it: a picture of the page that is a fraction of a
    /// pixel off is resampled, and its letters come out uneven.
    pub fn compute(
        page_sizes: &[(f64, f64)],
        scale: f64,
        spacing: f64,
        spread: SpreadMode,
        pixel_ratio: f64,
    ) -> Self {
        let device_scale = scale * pixel_ratio;
        let side = |points: f64| (points * device_scale).ceil() / pixel_ratio;
        let snapped = |position: f64| (position * pixel_ratio).round() / pixel_ratio;
        let scaled: Vec<(f64, f64)> = page_sizes
            .iter()
            .map(|&(width, height)| (side(width), side(height)))
            .collect();

        let mut rows: Vec<std::ops::Range<usize>> = Vec::new();
        match spread {
            SpreadMode::Single => rows.extend((0..scaled.len()).map(|i| i..i + 1)),
            SpreadMode::Dual => {
                if !scaled.is_empty() {
                    rows.push(0..1);
                }
                let mut index = 1;
                while index < scaled.len() {
                    let end = (index + 2).min(scaled.len());
                    rows.push(index..end);
                    index = end;
                }
            }
        }

        let row_width = |row: &std::ops::Range<usize>| -> f64 {
            let widths: f64 = scaled[row.clone()].iter().map(|&(w, _)| w).sum();
            widths + spacing * (row.len() as f64 - 1.0)
        };
        let content_width = rows
            .iter()
            .map(row_width)
            .fold(0.0, f64::max)
            + 2.0 * spacing;

        let mut placements = vec![PagePlacement::default(); scaled.len()];
        let mut y = spacing;
        for row in &rows {
            let row_height = scaled[row.clone()]
                .iter()
                .map(|&(_, h)| h)
                .fold(0.0, f64::max);
            let mut x = (content_width - row_width(row)) / 2.0;
            for index in row.clone() {
                let (width, height) = scaled[index];
                placements[index] = PagePlacement {
                    x: snapped(x),
                    y: snapped(y + (row_height - height) / 2.0),
                    width,
                    height,
                };
                x += width + spacing;
            }
            y += row_height + spacing;
        }

        Self {
            placements,
            total_height: y,
            content_width,
        }
    }

    /// Arbitrary per-item heights in logical pixels — used by the thumbnail
    /// column, where every page gets its own scale (fixed thumbnail width)
    /// and the UI does its own horizontal centering (`content_width` = 0).
    pub fn from_heights(item_heights: impl IntoIterator<Item = f64>, spacing: f64) -> Self {
        let mut placements = Vec::new();
        let mut y = spacing;
        for height in item_heights {
            placements.push(PagePlacement {
                x: 0.0,
                y,
                width: 0.0,
                height,
            });
            y += height + spacing;
        }
        Self {
            placements,
            total_height: y,
            content_width: 0.0,
        }
    }

    pub fn len(&self) -> usize {
        self.placements.len()
    }

    pub fn is_empty(&self) -> bool {
        self.placements.is_empty()
    }

    /// Placement of page `index` (zeroed when out of bounds).
    pub fn placement(&self, index: usize) -> PagePlacement {
        self.placements.get(index).copied().unwrap_or_default()
    }

    pub fn placements(&self) -> &[PagePlacement] {
        &self.placements
    }

    /// Top of page `index` (the y a scroll-to-page should land on, minus any
    /// margin the caller wants to keep).
    pub fn offset_of(&self, index: usize) -> f64 {
        self.placement(index).y
    }

    pub fn total_height(&self) -> f64 {
        self.total_height
    }

    /// Width of the content block (widest row plus margins).
    pub fn content_width(&self) -> f64 {
        self.content_width
    }

    /// Pages intersecting the viewport `[top, top + viewport_height)`.
    /// Always a contiguous index range: rows are stacked in page order.
    pub fn visible_range(&self, top: f64, viewport_height: f64) -> std::ops::Range<usize> {
        let bottom = top + viewport_height;
        let start = self
            .placements
            .iter()
            .position(|p| p.y + p.height > top)
            .unwrap_or(self.len());
        let end = self
            .placements
            .iter()
            .rposition(|p| p.y < bottom)
            .map_or(start, |last| last + 1)
            .max(start);
        start..end
    }

    /// The page with the largest part in the viewport `[top, top +
    /// viewport_height)`, the first one if several are equal.
    pub fn most_visible(&self, top: f64, viewport_height: f64) -> usize {
        let mut best = (self.page_at(top), 0.0);
        for index in self.visible_range(top, viewport_height) {
            let page = &self.placements[index];
            let shown = (page.y + page.height).min(top + viewport_height) - page.y.max(top);
            if shown * page.width > best.1 {
                best = (index, shown * page.width);
            }
        }
        best.0
    }

    /// The page containing (or nearest below) vertical position `y` — used to
    /// derive "current page" from the viewport center. Clamped to valid pages.
    pub fn page_at(&self, y: f64) -> usize {
        if self.is_empty() {
            return 0;
        }
        self.placements
            .iter()
            .position(|p| y < p.y + p.height)
            .unwrap_or(self.len() - 1)
    }

    /// The page nearest to point `(x, y)` in content coordinates — unlike
    /// [`Self::page_at`] this tells the two pages of a spread apart, which
    /// selection anchoring needs.
    pub fn page_at_point(&self, x: f64, y: f64) -> usize {
        let mut best = 0;
        let mut best_distance = f64::INFINITY;
        for (index, p) in self.placements.iter().enumerate() {
            let dx = x - x.clamp(p.x, p.x + p.width);
            let dy = y - y.clamp(p.y, p.y + p.height);
            let distance = dx * dx + dy * dy;
            if distance < best_distance {
                best_distance = distance;
                best = index;
            }
        }
        best
    }
}

/// The most pixels a page is rasterized to for the sake of a dense screen,
/// and all that the pages around the one being read get: 32 million, 128 MB.
pub const MAX_PAGE_PIXELS: f64 = 32.0e6;

/// The most pixels any page is rasterized to: 128 million, 512 MB. A larger
/// page is stretched.
pub const MAX_RASTER_PIXELS: f64 = 128.0e6;

/// The scale at which a page of `size` points takes `pixels` pixels.
fn scale_for_pixels(size: (f64, f64), pixels: f64) -> f64 {
    (pixels / (size.0 * size.1).max(1.0)).sqrt()
}

/// The scale (pixels per point) to rasterize the page being read at: `size`
/// points, shown at `scale` on a screen with `pixel_ratio` pixels per logical
/// one. One pixel of the picture for each of the screen, unless that takes
/// more than [`MAX_PAGE_PIXELS`]; then less, down to one per logical pixel,
/// and in any case within [`MAX_RASTER_PIXELS`].
pub fn raster_scale(size: (f64, f64), scale: f64, pixel_ratio: f64) -> f64 {
    let capped = scale_for_pixels(size, MAX_PAGE_PIXELS).max(scale);
    (scale * pixel_ratio).min(capped).min(scale_for_pixels(size, MAX_RASTER_PIXELS))
}

/// Like [`raster_scale`], for the pages around the one being read: never more
/// than [`MAX_PAGE_PIXELS`].
pub fn nearby_raster_scale(size: (f64, f64), scale: f64, pixel_ratio: f64) -> f64 {
    raster_scale(size, scale, pixel_ratio).min(scale_for_pixels(size, MAX_PAGE_PIXELS))
}

/// The scale at which a page `page_width` points wide is exactly `width`
/// logical pixels wide, on whole pixels of the screen. Just under the exact
/// quotient, or rounding could make the rasterizer add a pixel.
pub fn scale_for_width(width: f64, page_width: f64) -> f64 {
    width / page_width * (1.0 - 1e-9)
}

/// Gap between organizer cells (both axes) and around the grid block.
pub const ORGANIZER_SPACING: f64 = 16.0;

/// Room below each cell for the number of its page.
pub const ORGANIZER_NUMBER_HEIGHT: f64 = 22.0;

/// Absolute cell placements for the organizer's thumbnail grid: fixed
/// cell width, row-major, each row as tall as its tallest page, the
/// whole block centered by the UI via a single content offset (the
/// canvas pattern). Pure layout math, unit-tested.
#[derive(Default)]
pub struct GridLayout {
    cells: Vec<PagePlacement>,
    total_height: f64,
    content_width: f64,
    columns: usize,
}

/// Where a key takes the page that has the keyboard in the organizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridStep {
    Left,
    Right,
    Up,
    Down,
    First,
    Last,
}

impl GridLayout {
    /// Lays `sizes` (display-order page sizes in points) out in rows of
    /// as many cells of `cell_width` as fit `available_width`, each on whole
    /// pixels of the screen (see [`PageLayout::compute`]).
    pub fn compute(sizes: &[(f64, f64)], cell_width: f64, available_width: f64, pixel_ratio: f64) -> Self {
        let snapped = |position: f64| (position * pixel_ratio).round() / pixel_ratio;
        let slot = cell_width + ORGANIZER_SPACING;
        let columns = (((available_width - ORGANIZER_SPACING) / slot) as usize).max(1);
        let heights: Vec<f64> = sizes
            .iter()
            .map(|&(width, height)| {
                if width > 0.0 {
                    let scale = scale_for_width(cell_width, width) * pixel_ratio;
                    (height * scale).ceil() / pixel_ratio
                } else {
                    cell_width
                }
            })
            .collect();
        let mut cells = Vec::with_capacity(sizes.len());
        let mut y = ORGANIZER_SPACING;
        for row in heights.chunks(columns.max(1)) {
            let row_height = row.iter().copied().fold(0.0, f64::max);
            for (column, &height) in row.iter().enumerate() {
                cells.push(PagePlacement {
                    x: snapped(ORGANIZER_SPACING + column as f64 * slot),
                    y: snapped(y + (row_height - height) / 2.0),
                    width: cell_width,
                    height,
                });
            }
            y += row_height + ORGANIZER_NUMBER_HEIGHT + ORGANIZER_SPACING;
        }
        Self {
            cells,
            total_height: y,
            content_width: ORGANIZER_SPACING + columns.min(sizes.len().max(1)) as f64 * slot,
            columns,
        }
    }

    pub fn cells(&self) -> &[PagePlacement] {
        &self.cells
    }

    pub fn len(&self) -> usize {
        self.cells.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    pub fn total_height(&self) -> f64 {
        self.total_height
    }

    pub fn content_width(&self) -> f64 {
        self.content_width
    }

    /// The cell a key leads to from `position`; the same one at an edge.
    pub fn step(&self, position: usize, step: GridStep) -> usize {
        let last = self.cells.len().saturating_sub(1);
        let position = position.min(last);
        match step {
            GridStep::Left => position.saturating_sub(1),
            GridStep::Right => (position + 1).min(last),
            GridStep::Up => position.checked_sub(self.columns).unwrap_or(position),
            // A last row that is not full is reached from any column.
            GridStep::Down if position / self.columns.max(1) < last / self.columns.max(1) => {
                (position + self.columns).min(last)
            }
            GridStep::Down => position,
            GridStep::First => 0,
            GridStep::Last => last,
        }
    }

    /// The scroll position that shows cell `position` whole, as near as
    /// possible to `scroll`.
    pub fn scroll_to_show(&self, position: usize, scroll: f64, view_height: f64) -> f64 {
        let Some(cell) = self.cells.get(position) else {
            return scroll;
        };
        let top = cell.y - ORGANIZER_SPACING;
        let bottom = cell.y + cell.height + ORGANIZER_NUMBER_HEIGHT + ORGANIZER_SPACING;
        scroll.max(bottom - view_height).min(top)
    }

    /// Cells intersecting the vertical band `[top, top + height)`. Cells
    /// are row-major, so the result is contiguous.
    pub fn visible_range(&self, top: f64, height: f64) -> std::ops::Range<usize> {
        let bottom = top + height;
        let start = self
            .cells
            .iter()
            .position(|cell| cell.y + cell.height >= top)
            .unwrap_or(self.cells.len());
        let end = self
            .cells
            .iter()
            .rposition(|cell| cell.y <= bottom)
            .map_or(start, |index| index + 1);
        start..end.max(start)
    }

    /// Insertion index for a drop at content coordinates `(x, y)`: the
    /// pointer's row is found by its vertical band, and within it the
    /// drop lands before the first cell whose horizontal midpoint lies
    /// right of the pointer. Below the last row → the end.
    pub fn insert_position(&self, x: f64, y: f64) -> usize {
        let mut index = 0;
        while index < self.cells.len() {
            // Row extent: cells until x resets to the left margin.
            let row_start = index;
            let mut row_end = index + 1;
            while row_end < self.cells.len()
                && self.cells[row_end].x > self.cells[row_end - 1].x
            {
                row_end += 1;
            }
            let row_bottom = self.cells[row_start..row_end]
                .iter()
                .map(|cell| cell.y + cell.height)
                .fold(0.0, f64::max);
            if y <= row_bottom + ORGANIZER_NUMBER_HEIGHT + ORGANIZER_SPACING / 2.0 {
                for cell_index in row_start..row_end {
                    let cell = &self.cells[cell_index];
                    if x < cell.x + cell.width / 2.0 {
                        return cell_index;
                    }
                }
                return row_end;
            }
            index = row_end;
        }
        self.cells.len()
    }

    /// Geometry for the drop-indicator line before `position` as
    /// `(x, y, height)` in content coordinates; for `position == len`
    /// the line sits after the last cell. Between two rows it stays in the
    /// one the pointer (at `x`) is in: after its last cell, or before the
    /// first one of the next.
    pub fn indicator(&self, position: usize, x: f64) -> Option<(f64, f64, f64)> {
        let row_end = position
            .checked_sub(1)
            .and_then(|previous| self.cells.get(previous))
            .filter(|_| self.columns > 1 && position % self.columns == 0)
            .filter(|previous| x >= previous.x + previous.width / 2.0);
        if let (Some(cell), None) = (self.cells.get(position), row_end) {
            return Some((cell.x - ORGANIZER_SPACING / 2.0, cell.y, cell.height));
        }
        let cell = row_end.or(self.cells.last())?;
        Some((
            cell.x + cell.width + ORGANIZER_SPACING / 2.0,
            cell.y,
            cell.height,
        ))
    }
}

/// Hard cap on collected search hits: keeps both the search and the
/// highlight overlay bounded on pathological documents/queries.
pub const MAX_SEARCH_HITS: usize = 1000;

/// One search match: which page and where on it (points, top-left origin).
pub struct SearchHit {
    pub page: usize,
    pub rect: PageRect,
}

/// An active text search over the whole document.
struct Search {
    hits: Vec<SearchHit>,
    /// Index into `hits` of the highlighted result.
    current: usize,
    /// True when the collection stopped at [`MAX_SEARCH_HITS`].
    capped: bool,
}

/// An active text selection, confined to a single page (v1).
pub struct Selection {
    pub page: usize,
    pub text: String,
    /// Rectangles covering the selected glyphs, in points (top-left origin).
    pub rects: Vec<PageRect>,
}

/// The bounding rect of a set of rects (`None` when empty) — the text-edit
/// anchor that picks the occurrence nearest the selection.
pub(crate) fn rect_union(rects: &[PageRect]) -> Option<PageRect> {
    let first = rects.first()?;
    let (mut x0, mut y0) = (first.x, first.y);
    let (mut x1, mut y1) = (first.x + first.width, first.y + first.height);
    for rect in &rects[1..] {
        x0 = x0.min(rect.x);
        y0 = y0.min(rect.y);
        x1 = x1.max(rect.x + rect.width);
        y1 = y1.max(rect.y + rect.height);
    }
    Some(PageRect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}

/// How many undo steps are kept. Snapshots are small (a few vectors of
/// pending edits), but a scanned document's OCR layers are not, so the
/// stack is bounded.
pub const MAX_UNDO_STEPS: usize = 50;

/// A restorable snapshot of everything an edit can change.
///
/// Undo is snapshot-based rather than a command/inverse pair: the pending
/// edits are a handful of plain vectors, so copying them is cheap and
/// *cannot* drift out of sync with the forward operation the way a
/// hand-written inverse would. `current_page` rides along so undoing takes
/// you back to where the change happened.
///
/// Deliberately excluded: bookmarks and the recent-files list, which are
/// persisted app state rather than edits to the document, and the view
/// (zoom, spread, search) which no edit touches.
#[derive(Clone)]
struct EditSnapshot {
    rotations: Vec<Rotation>,
    markups: Vec<Markup>,
    free_texts: Vec<FreeText>,
    stamps: Vec<Stamp>,
    ocr_texts: Vec<PageText>,
    page_order: Vec<usize>,
    form_values: Vec<pdf_core::FormFill>,
    form_edited: bool,
    text_edits: Vec<TextEdit>,
    image_edits: Vec<pdf_core::ImageEdit>,
    deleted_annotations: Vec<pdf_core::AnnotationId>,
    current_page: usize,
}

/// Application state: the open document plus the page being viewed.
/// UI-thread only; the UI reads it through `bindings`.
#[derive(Default)]
pub struct AppState {
    document: Option<Document>,
    /// 0-based *display position* of the page shown (an index into
    /// `page_order`, not an original page index); always < page_count when
    /// a document is open (methods below maintain the invariant).
    current_page: usize,
    /// Kept across documents, like most readers do.
    zoom: ZoomMode,
    /// Single pages or book-style spreads; kept across documents too.
    spread: SpreadMode,
    /// The longest side, in logical pixels, that a page can be shown at.
    longest_side: Option<f64>,
    /// What a canvas drag does; kept across documents like the modes above.
    tool: Tool,
    /// Non-destructive per-page view rotation in quarter turns, indexed by
    /// *original* page. Reset to all-R0 when the document changes ("Save
    /// As…" bakes it into the copy instead).
    rotations: Vec<Rotation>,
    /// Cleared when the document changes.
    search: Option<Search>,
    /// Persisted list of recently opened files.
    recent: RecentFiles,
    /// Persisted per-document page bookmarks.
    bookmarks: Bookmarks,
    /// Persisted OCR language selection (app-level config, kept across
    /// documents like the zoom mode).
    ocr_languages: OcrLanguages,
    /// Persisted settings of the markup tools (the highlight colour). A
    /// tool setting like [`Tool`] itself: kept across documents and outside
    /// the undo history.
    markup_settings: MarkupSettings,
    /// Persisted match options, applied by every search.
    search_settings: SearchSettings,
    /// The user's library of scanned signatures, on disk.
    signature_stamps: SignatureStamps,
    /// Cleared when the document changes or on Escape/click.
    selection: Option<Selection>,
    /// Highlights made this session, not yet written to a file ("Save As…"
    /// consumes them). Cleared when the document changes.
    markups: Vec<Markup>,
    free_texts: Vec<FreeText>,
    /// Signature pictures placed this session, not yet written to a file.
    stamps: Vec<Stamp>,
    /// What the stamp tool places; kept across documents like the tool.
    active_stamp: Option<ActiveStamp>,
    text_fonts: TextFonts,
    /// Recognized-but-unsaved OCR text layers, page indices into the
    /// document's original order ("Save As…" writes them as invisible
    /// text). Cleared when the document changes.
    ocr_texts: Vec<PageText>,
    /// Pending page order: `page_order[j]` is the original index of the
    /// page shown at display position `j`. Identity until the user drags
    /// thumbnails; "Save As…" writes it; reset when the document changes.
    /// The whole view (canvas + sidebar) follows this order — a live
    /// preview of the saved result. Engine calls and persisted bookmarks
    /// use original indices; [`Self::original_page`] and
    /// [`Self::order_position`] map between the two spaces.
    page_order: Vec<usize>,
    /// Organizer-mode multi-selection, as display positions. Cleared
    /// whenever the page set changes outside the organizer's own
    /// operations (those maintain it themselves).
    organizer_selected: BTreeSet<usize>,
    /// Anchor position for Shift-range selection.
    organizer_anchor: Option<usize>,
    /// The page the keys act on in the organizer.
    organizer_cursor: usize,
    edit_serial: i32,
    /// The user chose that the restrictions of documents count for nothing.
    ignore_restrictions: bool,
    /// Path of an encrypted document waiting for a password (the prompt is
    /// up). Independent of the open document; cleared when the prompt
    /// resolves.
    password_pending: Option<PathBuf>,
    /// Form fields (with positions) of the open document, listed once at
    /// open. Empty when the document has no fillable form.
    form_fields: Vec<pdf_core::FormField>,
    /// Current (editable) value of each form field, keyed by name. Starts
    /// as the document's values; the in-canvas widgets update it.
    form_values: Vec<pdf_core::FormFill>,
    /// Whether the user has changed any form value (enables "Save As…").
    form_edited: bool,
    /// Text-run replacements made this session, not yet written to a file
    /// ("Save As…" writes them). Cleared when the document changes; an
    /// edit tied to a deleted page is dropped.
    text_edits: Vec<TextEdit>,
    /// The one that is being tried in the dialog.
    trial_text_edit: Option<TextEdit>,
    /// Raster images of the open document with their placements, listed
    /// once at open so a click can be hit-tested against them.
    images: Vec<pdf_core::PdfImage>,
    /// Index into `images` of the picture the user clicked, if any.
    selected_image: Option<usize>,
    /// Annotations already in the open document (listed once at open, like
    /// the images), and the one the user clicked, if any.
    annotations: Vec<pdf_core::PdfAnnotation>,
    selected_annotation: Option<AnnotationTarget>,
    /// Image swaps staged this session, keyed by image object identity —
    /// re-picking the same image replaces its pending swap.
    image_edits: Vec<pdf_core::ImageEdit>,
    deleted_annotations: Vec<pdf_core::AnnotationId>,
    /// Undo history, oldest first; the last entry is the state *before* the
    /// most recent edit. Cleared when the document changes.
    undo_stack: Vec<EditSnapshot>,
    /// Edits taken back by undo, most recent last — what redo re-applies.
    /// Emptied by any new edit and on document change.
    redo_stack: Vec<EditSnapshot>,
}

/// The initial editable value for a form field, from its read kind.
fn form_value_of(kind: &pdf_core::FormFieldKind) -> pdf_core::FormValue {
    match kind {
        pdf_core::FormFieldKind::Text { value, .. } => pdf_core::FormValue::Text(value.clone()),
        pdf_core::FormFieldKind::Checkbox { checked, .. } => {
            pdf_core::FormValue::Checkbox(*checked)
        }
        pdf_core::FormFieldKind::Choice { value, .. } => pdf_core::FormValue::Choice(value.clone()),
        pdf_core::FormFieldKind::Radio { on_state, selected } => {
            // One radio group value: the selected option's on-state, or Off.
            pdf_core::FormValue::Radio(if *selected {
                on_state.clone()
            } else {
                "Off".to_owned()
            })
        }
    }
}

impl AppState {
    /// State with preloaded persisted lists (see the `load_default`s).
    pub fn new(
        recent: RecentFiles,
        bookmarks: Bookmarks,
        ocr_languages: OcrLanguages,
        markup_settings: MarkupSettings,
        search_settings: SearchSettings,
        signature_stamps: SignatureStamps,
    ) -> Self {
        Self {
            recent,
            bookmarks,
            ocr_languages,
            markup_settings,
            search_settings,
            signature_stamps,
            ..Self::default()
        }
    }

    /// What may be done with the open document.
    pub fn allowed(&self) -> pdf_core::Allowed {
        match &self.document {
            Some(document) if !self.ignore_restrictions => document.allowed(),
            _ => pdf_core::Allowed::EVERYTHING,
        }
    }

    pub fn may(&self, need: Need) -> bool {
        need.met_by(&self.allowed())
    }

    pub fn respects_restrictions(&self) -> bool {
        !self.ignore_restrictions
    }

    pub fn respect_restrictions(&mut self, respect: bool) {
        self.ignore_restrictions = !respect;
    }

    /// See [`Document::unlock`].
    pub fn unlock(&mut self, password: &str) -> Result<bool, AppError> {
        self.document.as_mut().map_or(Ok(false), |document| document.unlock(password))
    }

    /// The OCR language selection (installed packs + chosen spec).
    pub fn ocr_languages(&self) -> &OcrLanguages {
        &self.ocr_languages
    }

    /// The markup tool's settings (its kind, and each kind's colour).
    pub fn markup_settings(&self) -> &MarkupSettings {
        &self.markup_settings
    }

    /// Makes the markup tool produce `kind` from now on; a failed persist
    /// is logged, never blocking (the in-memory change stands).
    pub fn set_markup_kind(&mut self, kind: MarkupKind) {
        if let Err(error) = self.markup_settings.set_kind(kind) {
            eprintln!("could not persist the markup settings: {error}");
        }
    }

    /// Makes the colour at `index` of `kind`'s palette the one new markups
    /// of that kind use; a failed persist is logged, never blocking.
    /// Markups already made keep their colour.
    pub fn set_markup_color_index(&mut self, kind: MarkupKind, index: usize) {
        if let Err(error) = self.markup_settings.set_color_index(kind, index) {
            eprintln!("could not persist the markup settings: {error}");
        }
    }

    /// The library of scanned signatures (app-level, not a document edit).
    pub fn signature_stamps(&self) -> &SignatureStamps {
        &self.signature_stamps
    }

    pub fn signature_stamps_mut(&mut self) -> &mut SignatureStamps {
        &mut self.signature_stamps
    }

    /// The match options searches run with.
    pub fn search_options(&self) -> pdf_core::SearchOptions {
        self.search_settings.options()
    }

    /// Changes the match options of the *next* search (the caller re-runs
    /// the current one); a failed persist is logged, never blocking.
    pub fn set_search_options(&mut self, options: pdf_core::SearchOptions) {
        if let Err(error) = self.search_settings.set_options(options) {
            eprintln!("could not persist the search settings: {error}");
        }
    }

    /// Path of the encrypted document currently awaiting a password.
    pub fn password_pending(&self) -> Option<&Path> {
        self.password_pending.as_deref()
    }

    /// Records (or clears) the encrypted document awaiting a password.
    pub fn set_password_pending(&mut self, path: Option<PathBuf>) {
        self.password_pending = path;
    }

    /// Toggles `code` in the OCR language selection; a failed persist is
    /// logged, never blocking (the in-memory change stands).
    pub fn toggle_ocr_language(&mut self, code: &str) {
        if let Err(error) = self.ocr_languages.toggle(code) {
            eprintln!("could not persist OCR language selection: {error}");
        }
    }

    /// Installs a freshly opened document, resets to its first page and
    /// records it in the recent-files list.
    pub fn set_document(&mut self, document: Document) {
        if let Err(error) = self.recent.add(document.path()) {
            // A failed bookkeeping write must never block opening a file.
            eprintln!("could not persist recent-files list: {error}");
        }
        self.page_order = (0..document.page_count()).collect();
        self.rotations = vec![Rotation::R0; document.page_count()];
        self.document = Some(document);
        self.current_page = 0;
        self.search = None;
        self.selection = None;
        self.markups.clear();
        self.free_texts.clear();
        self.stamps.clear();
        self.ocr_texts.clear();
        self.organizer_selected.clear();
        self.organizer_anchor = None;
        self.form_fields.clear();
        self.form_values.clear();
        self.form_edited = false;
        self.text_edits.clear();
        self.trial_text_edit = None;
        self.images.clear();
        self.selected_image = None;
        self.image_edits.clear();
        self.annotations.clear();
        self.selected_annotation = None;
        self.deleted_annotations.clear();
        self.undo_stack.clear();
        self.redo_stack.clear();
    }

    /// Installs the form fields listed for the open document and seeds the
    /// editable values from their current state (called right after
    /// [`Self::set_document`] when the document has a form).
    pub fn set_form_fields(&mut self, fields: Vec<pdf_core::FormField>) {
        // One value per field name. Radio groups appear as several fields
        // (one per option) sharing a name: keep a single value, and let the
        // *selected* option win over the default-Off first option.
        let mut form_values: Vec<pdf_core::FormFill> = Vec::new();
        for field in &fields {
            let value = form_value_of(&field.kind);
            if let Some(existing) = form_values.iter_mut().find(|fill| fill.name == field.name) {
                let is_selected =
                    matches!(field.kind, pdf_core::FormFieldKind::Radio { selected: true, .. });
                if is_selected {
                    existing.value = value;
                }
            } else {
                form_values.push(pdf_core::FormFill {
                    name: field.name.clone(),
                    value,
                });
            }
        }
        self.form_values = form_values;
        self.form_fields = fields;
        self.form_edited = false;
    }

    /// The document's form fields (with positions), for the in-canvas widgets.
    pub fn form_fields(&self) -> &[pdf_core::FormField] {
        &self.form_fields
    }

    /// The current value of field `name`, if it exists.
    pub fn form_value(&self, name: &str) -> Option<&pdf_core::FormValue> {
        self.form_values
            .iter()
            .find(|fill| fill.name == name)
            .map(|fill| &fill.value)
    }

    /// Records an edit to a form field's value (marks the form dirty).
    pub fn set_form_value(&mut self, name: &str, value: pdf_core::FormValue) {
        if !self.may(Need::FillForms) {
            return;
        }
        if self.form_value(name).is_some_and(|current| *current == value) {
            return; // committing an unchanged field is not an edit
        }
        self.push_undo();
        if let Some(fill) = self.form_values.iter_mut().find(|fill| fill.name == name) {
            fill.value = value;
            self.form_edited = true;
        }
    }

    /// The pending form fills to write ("Save As…"), or empty when the form
    /// is untouched.
    pub fn pending_form_values(&self) -> Vec<pdf_core::FormFill> {
        if self.form_edited {
            self.form_values.clone()
        } else {
            Vec::new()
        }
    }

    /// Whether any form field was edited (one of the pending-edit kinds
    /// [`Self::has_unsaved_edits`] reports). Kept as its own accessor so
    /// tests can pin the flag independently of the others.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn form_edited(&self) -> bool {
        self.form_edited
    }

    /// Recently opened files in display order: pinned first, then the
    /// rest, most recent first.
    pub fn recent_files(&self) -> &[crate::recent::RecentFile] {
        self.recent.entries()
    }

    /// Drops `path` from the recent-files list (used when the file turns
    /// out to no longer exist).
    pub fn remove_recent(&mut self, path: &Path) {
        if let Err(error) = self.recent.remove(path) {
            // A failed bookkeeping write must never block the action.
            eprintln!("could not persist recent-files list: {error}");
        }
    }

    /// Pins `path` to the top of the recent-files list, or unpins it.
    pub fn toggle_recent_pin(&mut self, path: &Path) {
        if let Err(error) = self.recent.toggle_pin(path) {
            eprintln!("could not persist recent-files list: {error}");
        }
    }

    /// Toggles a bookmark on the current page and persists it; returns the
    /// new state, or `None` when no document is open. Stored by *original*
    /// page index: bookmarks outlive the pending order.
    pub fn toggle_current_bookmark(&mut self) -> Option<bool> {
        let document = self.document.as_ref()?;
        let page = self.original_page(self.current_page);
        let path = document.path().to_path_buf();
        match self.bookmarks.toggle(&path, page) {
            Ok(bookmarked) => Some(bookmarked),
            Err(error) => {
                // A failed bookkeeping write must never block the action;
                // the in-memory toggle already happened.
                eprintln!("could not persist bookmarks: {error}");
                Some(self.bookmarks.contains(&path, page))
            }
        }
    }

    /// Removes a bookmark from the current document (no-op when absent).
    pub fn remove_bookmark(&mut self, page: usize) {
        let Some(document) = self.document.as_ref() else {
            return;
        };
        let path = document.path().to_path_buf();
        if let Err(error) = self.bookmarks.remove(&path, page) {
            eprintln!("could not persist bookmarks: {error}");
        }
    }

    pub fn current_page_bookmarked(&self) -> bool {
        self.document.as_ref().is_some_and(|document| {
            self.bookmarks
                .contains(document.path(), self.original_page(self.current_page))
        })
    }

    /// Bookmarked pages of the open document as *display positions*,
    /// ascending (the sidebar shows and jumps in display space). Pages
    /// beyond the document's end (stale entries from an edited file) are
    /// filtered out of the view but kept in storage.
    pub fn document_bookmarks(&self) -> Vec<usize> {
        self.document
            .as_ref()
            .map(|document| {
                let count = document.page_count();
                let mut positions: Vec<usize> = self
                    .bookmarks
                    .pages(document.path())
                    .into_iter()
                    .filter(|&page| page < count)
                    .filter_map(|page| self.order_position(page))
                    .collect();
                positions.sort_unstable();
                positions
            })
            .unwrap_or_default()
    }

    pub fn document(&self) -> Option<&Document> {
        self.document.as_ref()
    }

    pub fn current_page(&self) -> usize {
        self.current_page
    }

    /// Pages of the pending view: the document's, less the deleted ones.
    /// Every display position is below it.
    pub fn page_count(&self) -> usize {
        self.page_order.len()
    }

    /// Sets the current page directly (derived from the scroll position in
    /// continuous mode), clamped to the pending view. No-op without a document.
    pub fn set_current_page(&mut self, index: usize) {
        if self.document.is_some() {
            self.current_page = index.min(self.page_count().saturating_sub(1));
        }
    }

    /// Advances one page. Returns `false` when already on the last page
    /// (or no document is open), so callers can skip re-rendering.
    pub fn go_to_next_page(&mut self) -> bool {
        if self.document.is_some() && self.current_page + 1 < self.page_count() {
            self.current_page += 1;
            true
        } else {
            false
        }
    }

    /// Goes back one page. Returns `false` when already on the first page.
    pub fn go_to_previous_page(&mut self) -> bool {
        if self.document.is_some() && self.current_page > 0 {
            self.current_page -= 1;
            true
        } else {
            false
        }
    }

    pub fn spread_mode(&self) -> SpreadMode {
        self.spread
    }

    pub fn set_spread_mode(&mut self, mode: SpreadMode) {
        self.spread = mode;
    }

    pub fn tool(&self) -> Tool {
        self.tool
    }

    /// Switches the active tool, dropping whatever the previous one owned —
    /// a text selection, or the picked picture — so the canvas never keeps a
    /// highlight-blue overlay the new tool cannot act on. Returns `false`
    /// when that tool was already active.
    pub fn set_tool(&mut self, tool: Tool) -> bool {
        if self.tool == tool {
            return false;
        }
        self.tool = tool;
        self.selection = None;
        self.selected_image = None;
        self.selected_annotation = None;
        true
    }

    /// Pending page order (see the field doc). Identity when untouched.
    pub fn page_order(&self) -> &[usize] {
        &self.page_order
    }

    /// Whether the pending page set or order differs from the document's.
    pub fn pages_edited(&self) -> bool {
        let count = self
            .document
            .as_ref()
            .map_or(self.page_order.len(), Document::page_count);
        self.page_order.len() != count
            || self
                .page_order
                .iter()
                .enumerate()
                .any(|(position, &index)| position != index)
    }

    /// Whether pages are left out of a document that has files attached: they are
    /// of no page, so they stay, and that has to be said.
    pub fn keeps_attachments(&self) -> bool {
        self.pages_deleted() && self.document.as_ref().is_some_and(Document::has_attachments)
    }

    /// Whether the pending view drops pages (not just rearranges them).
    pub fn pages_deleted(&self) -> bool {
        self.document
            .as_ref()
            .is_some_and(|document| self.page_order.len() != document.page_count())
    }

    /// Removes the page at display `position` from the pending view — the
    /// file is untouched; "Save As…" writes the result. The last remaining
    /// page cannot be deleted. Pending state tied to the page (selection,
    /// highlights, search hits) is dropped with it; persisted bookmarks
    /// stay (the row just hides while the page is gone from the view).
    pub fn delete_page(&mut self, position: usize) -> bool {
        if !self.may(Need::Pages) {
            return false;
        }
        if self.page_order.len() <= 1 || position >= self.page_order.len() {
            return false;
        }
        self.push_undo();
        self.delete_page_inner(position)
    }

    /// [`Self::delete_page`] without recording an undo step, for callers
    /// that delete several pages as one user action.
    fn delete_page_inner(&mut self, position: usize) -> bool {
        if self.page_order.len() <= 1 || position >= self.page_order.len() {
            return false;
        }
        let original = self.page_order.remove(position);
        if position < self.current_page {
            self.current_page -= 1;
        }
        if self.current_page >= self.page_order.len() {
            self.current_page = self.page_order.len() - 1;
        }
        self.markups.retain(|markup| markup.page != original);
        self.free_texts.retain(|free_text| free_text.page != original);
        self.stamps.retain(|stamp| stamp.page != original);
        self.selected_annotation = None;
        self.ocr_texts.retain(|layer| layer.page != original);
        self.text_edits.retain(|edit| edit.page != original);
        if self
            .selection
            .as_ref()
            .is_some_and(|selection| selection.page == original)
        {
            self.selection = None;
        }
        if let Some(search) = &mut self.search {
            search.hits.retain(|hit| hit.page != original);
            if search.hits.is_empty() {
                self.search = None;
            } else if search.current >= search.hits.len() {
                search.current = search.hits.len() - 1;
            }
        }
        // Positions shifted: a stale organizer selection would point at
        // the wrong pages (batch ops snapshot it first, then re-select).
        self.organizer_selected.clear();
        self.organizer_anchor = None;
        true
    }

    /// Restores the document's own page set and order (deleted pages come
    /// back, moves are undone; rotation and highlights are separate edits
    /// and stay). Keeps showing the page the user was on.
    pub fn reset_page_edits(&mut self) {
        self.push_undo();
        let Some(document) = &self.document else {
            return;
        };
        let viewed = self.original_page(self.current_page);
        self.page_order = (0..document.page_count()).collect();
        self.current_page = viewed.min(self.page_order.len().saturating_sub(1));
        self.organizer_selected.clear();
        self.organizer_anchor = None;
    }

    /// Moves the page at order position `from` so it sits *before* the
    /// page currently at order position `to` (`to` may equal the page
    /// count: move to the end). Out-of-range positions are a no-op.
    pub fn move_page(&mut self, from: usize, to: usize) {
        if !self.may(Need::Pages) {
            return;
        }
        if from >= self.page_order.len() || to > self.page_order.len() || to == from || to == from + 1 {
            return;
        }
        self.push_undo();
        let page = self.page_order.remove(from);
        // Removing shifted everything after `from` one slot left.
        let target = if to > from { to - 1 } else { to };
        self.page_order.insert(target, page);
        self.organizer_selected.clear();
        self.organizer_anchor = None;
    }

    /// The page order once the pages at display `positions` are one block,
    /// before the page now shown at position `to` (`to` == page count ⇒ the
    /// end; a target inside the block resolves to the next page after it).
    /// Also where the block starts. `None` when nothing would change.
    fn moved_order(&self, positions: &[usize], to: usize) -> Option<(Vec<usize>, usize)> {
        let moving: Vec<usize> = positions
            .iter()
            .filter_map(|&position| self.page_order.get(position).copied())
            .collect();
        let target = self
            .page_order
            .get(to..)
            .and_then(|rest| rest.iter().find(|page| !moving.contains(page)).copied());
        let mut order: Vec<usize> =
            self.page_order.iter().copied().filter(|page| !moving.contains(page)).collect();
        let start = target
            .and_then(|target| order.iter().position(|&page| page == target))
            .unwrap_or(order.len());
        order.splice(start..start, moving);
        (order != self.page_order).then_some((order, start))
    }

    /// Whether [`Self::move_pages`] would change anything.
    pub fn can_move_pages(&self, positions: &[usize], to: usize) -> bool {
        self.moved_order(positions, to).is_some()
    }

    /// Moves the pages at display `positions` as one block (see
    /// [`Self::moved_order`]). The block becomes the organizer selection and
    /// the viewed page is followed to its new position. False, and no undo
    /// step, when nothing changes.
    pub fn move_pages(&mut self, positions: &[usize], to: usize) -> bool {
        if !self.may(Need::Pages) {
            return false;
        }
        let Some((order, start)) = self.moved_order(positions, to) else {
            return false;
        };
        self.push_undo();
        let viewed = self.original_page(self.current_page);
        self.page_order = order;
        self.organizer_selected = (start..start + positions.len()).collect();
        self.organizer_anchor = Some(start);
        self.organizer_cursor = start;
        if let Some(position) = self.order_position(viewed) {
            self.current_page = position;
        }
        true
    }

    /// Moves the organizer selection so that its first page ends up at
    /// display position `first`; what lies past the end goes to the end.
    pub fn move_selection_to(&mut self, first: usize) -> bool {
        let positions: Vec<usize> = self.organizer_selected.iter().copied().collect();
        let to = (0..self.page_order.len())
            .filter(|position| !self.organizer_selected.contains(position))
            .nth(first)
            .unwrap_or(self.page_order.len());
        self.move_pages(&positions, to)
    }

    pub fn organizer_cursor(&self) -> usize {
        self.organizer_cursor.min(self.page_order.len().saturating_sub(1))
    }

    /// The keyboard goes to the page at `position`. With `extend`, the
    /// selection becomes the range from the last page it went to without it.
    pub fn move_organizer_cursor(&mut self, position: usize, extend: bool) {
        self.organizer_cursor = position;
        if extend {
            self.organizer_click(position, false, true);
        } else {
            self.organizer_anchor = Some(position);
        }
    }

    /// Applies a click in the organizer grid: a plain click replaces the
    /// selection, Ctrl toggles the cell, Shift selects the range from
    /// the last anchor (extending instead of replacing when Ctrl is
    /// also held).
    pub fn organizer_click(&mut self, position: usize, ctrl: bool, shift: bool) {
        if position >= self.page_order.len() {
            return;
        }
        self.organizer_cursor = position;
        if shift {
            let anchor = self
                .organizer_anchor
                .unwrap_or(position)
                .min(self.page_order.len() - 1);
            if !ctrl {
                self.organizer_selected.clear();
            }
            self.organizer_selected
                .extend(anchor.min(position)..=anchor.max(position));
        } else if ctrl {
            if !self.organizer_selected.remove(&position) {
                self.organizer_selected.insert(position);
            }
            self.organizer_anchor = Some(position);
        } else {
            self.organizer_selected.clear();
            self.organizer_selected.insert(position);
            self.organizer_anchor = Some(position);
        }
    }

    /// Selected display positions, ascending (= display order).
    pub fn organizer_selection(&self) -> &BTreeSet<usize> {
        &self.organizer_selected
    }

    pub fn organizer_select_all(&mut self) {
        self.organizer_selected = (0..self.page_order.len()).collect();
        self.organizer_anchor = Some(0);
    }

    pub fn clear_organizer_selection(&mut self) {
        self.organizer_selected.clear();
        self.organizer_anchor = None;
    }

    /// Deletes every selected page from the pending view (see
    /// [`Self::delete_page`] for what is dropped alongside). Refused
    /// when the selection covers all pages — a PDF needs at least one.
    /// Returns how many pages were dropped.
    pub fn delete_selected_pages(&mut self) -> usize {
        if !self.may(Need::Pages) {
            return 0;
        }
        if self.organizer_selected.is_empty()
            || self.organizer_selected.len() >= self.page_order.len()
        {
            return 0;
        }
        // Descending, so earlier deletions do not shift later positions.
        let positions: Vec<usize> = self.organizer_selected.iter().rev().copied().collect();
        self.push_undo();
        let mut deleted = 0;
        for position in positions {
            if self.delete_page_inner(position) {
                deleted += 1;
            }
        }
        deleted
    }

    /// Display position of original page `index` under the pending order;
    /// `None` when the page is deleted from the pending view.
    pub fn order_position(&self, index: usize) -> Option<usize> {
        self.page_order
            .iter()
            .position(|&original| original == index)
    }

    /// Original index of the page shown at display position `position`.
    pub fn original_page(&self, position: usize) -> usize {
        self.page_order.get(position).copied().unwrap_or(position)
    }

    /// Rotated page sizes in *display order* — what the canvas and the
    /// thumbnail column lay out. Empty without a document.
    pub fn display_page_sizes(&self) -> Vec<(f64, f64)> {
        let sizes = self.rotated_page_sizes();
        self.page_order
            .iter()
            .filter_map(|&original| sizes.get(original).copied())
            .collect()
    }

    /// The view rotation of *original* page `index` (R0 if out of range).
    pub fn page_rotation(&self, index: usize) -> Rotation {
        self.rotations.get(index).copied().unwrap_or(Rotation::R0)
    }

    /// Whether any page is view-rotated (drives "Save As…" enablement).
    pub fn any_page_rotated(&self) -> bool {
        self.rotations.iter().any(|&rotation| rotation != Rotation::R0)
    }

    /// The non-R0 page rotations as edits for the writer (source indices).
    pub fn page_rotations_edit(&self) -> Vec<pdf_core::PageRotation> {
        self.rotations
            .iter()
            .enumerate()
            .filter(|(_, &rotation)| rotation != Rotation::R0)
            .map(|(page, &rotation)| pdf_core::PageRotation { page, rotation })
            .collect()
    }

    /// Turns each listed *original* page a quarter turn (clockwise or
    /// counter-clockwise). Out-of-range indices are ignored.
    pub fn rotate_pages(&mut self, originals: &[usize], clockwise: bool) {
        if !self.may(Need::Pages) {
            return;
        }
        if originals.is_empty() {
            return;
        }
        self.push_undo();
        for &original in originals {
            if let Some(rotation) = self.rotations.get_mut(original) {
                *rotation = if clockwise {
                    rotation.clockwise()
                } else {
                    rotation.counter_clockwise()
                };
            }
        }
    }

    /// Page sizes in points as displayed — each page's own rotation applied
    /// to the document's sizes, indexed by original page. Empty without a
    /// document.
    pub fn rotated_page_sizes(&self) -> Vec<(f64, f64)> {
        self.document
            .as_ref()
            .map(|document| {
                document
                    .page_sizes()
                    .iter()
                    .enumerate()
                    .map(|(original, &size)| self.page_rotation(original).apply_to_size(size))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Size of original page `index` as displayed (its rotation applied).
    pub fn rotated_page_size(&self, index: usize) -> Result<(f64, f64), AppError> {
        let Some(document) = &self.document else {
            return Err(AppError::Pdf(pdf_core::PdfError::PageOutOfBounds(index)));
        };
        Ok(self.page_rotation(index).apply_to_size(document.page_size(index)?))
    }

    pub fn zoom_mode(&self) -> ZoomMode {
        self.zoom
    }

    pub fn set_zoom_mode(&mut self, mode: ZoomMode) {
        self.zoom = mode;
    }

    /// Zooms in one step from the scale currently on screen (which is what
    /// the user perceives, regardless of the active fit mode).
    pub fn zoom_in(&mut self, current_effective: f64) {
        self.zoom = ZoomMode::Manual((current_effective * ZOOM_STEP).clamp(MIN_ZOOM, MAX_ZOOM));
    }

    pub fn zoom_out(&mut self, current_effective: f64) {
        self.zoom = ZoomMode::Manual((current_effective / ZOOM_STEP).clamp(MIN_ZOOM, MAX_ZOOM));
    }

    /// Replaces the selection with the glyphs between `start` and `end` on
    /// `page` (points, top-left origin). An empty result clears it.
    /// On a scan with a *staged* (unsaved) OCR layer the engine sees no
    /// text yet, so the selection comes from the recognized words instead
    /// — the page is selectable the moment OCR finishes, not only in the
    /// saved copy.
    pub fn update_selection(
        &mut self,
        page: usize,
        start: (f64, f64),
        end: (f64, f64),
    ) -> Result<(), AppError> {
        let Some(document) = &self.document else {
            return Ok(());
        };
        let (text, rects) = if document.is_image_only(page) && self.has_ocr_text_for(page) {
            self.staged_ocr_selection(page, start, end)
        } else {
            document.select_text(page, start, end)?
        };
        self.selection = if text.is_empty() {
            None
        } else {
            Some(Selection { page, text, rects })
        };
        Ok(())
    }

    /// Selection over a staged OCR layer: the words intersecting the
    /// dragged rectangle, in recognition (reading) order. Rectangle
    /// semantics rather than the engine's linear glyph walk — a known
    /// simplification, gone once the layer is saved and Poppler takes
    /// over.
    fn staged_ocr_selection(
        &self,
        page: usize,
        start: (f64, f64),
        end: (f64, f64),
    ) -> (String, Vec<PageRect>) {
        let Some(layer) = self.ocr_texts.iter().find(|layer| layer.page == page) else {
            return (String::new(), Vec::new());
        };
        let (left, right) = (start.0.min(end.0), start.0.max(end.0));
        let (top, bottom) = (start.1.min(end.1), start.1.max(end.1));
        let mut text = String::new();
        let mut rects = Vec::new();
        for word in &layer.words {
            let rect = word.rect;
            let hit = rect.x < right
                && rect.x + rect.width > left
                && rect.y < bottom
                && rect.y + rect.height > top;
            if hit {
                if !text.is_empty() {
                    text.push(' ');
                }
                text.push_str(&word.text);
                rects.push(rect);
            }
        }
        (text, rects)
    }

    pub fn selection(&self) -> Option<&Selection> {
        self.selection.as_ref()
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
    }

    /// Selects the text of the search match in use, so that what is done
    /// with a selection can be done with it, without a mouse.
    pub fn select_current_hit(&mut self) -> Result<(), AppError> {
        let Some((page, rect)) =
            self.search.as_ref().and_then(|search| search.hits.get(search.current)).map(|hit| (hit.page, hit.rect))
        else {
            return Ok(());
        };
        // Along the middle of the line, a little inside the ends, where the
        // letters beside it begin.
        let middle = rect.y + rect.height / 2.0;
        let inside = (rect.width / 4.0).min(0.5);
        self.update_selection(page, (rect.x + inside, middle), (rect.x + rect.width - inside, middle))?;
        if let Some(selection) = &mut self.selection {
            selection.rects = vec![rect];
        }
        Ok(())
    }

    /// Turns the current selection into a pending highlight (consuming the
    /// selection) — the Select tool's Ctrl+H, whatever kind the markup tool
    /// is set to. Returns `false` when there is nothing highlightable.
    pub fn highlight_current_selection(&mut self) -> bool {
        self.mark_current_selection(MarkupKind::Highlight)
    }

    /// Turns the current selection into a pending markup of `kind`, in that
    /// kind's current colour (consuming the selection). Returns `false`
    /// when nothing is selected.
    pub fn mark_current_selection(&mut self, kind: MarkupKind) -> bool {
        if !self.may(Need::Comment) {
            return false;
        }
        // Check before recording: with the Markup tool a plain click (no
        // drag) reaches here on every press, and a no-op must never enter the
        // undo history.
        if self.selection.as_ref().is_none_or(|s| s.rects.is_empty()) {
            return false;
        }
        self.push_undo();
        let Some(selection) = self.selection.take() else {
            return false;
        };
        self.markups.push(Markup {
            page: selection.page,
            rects: selection.rects,
            kind,
            color: self.markup_settings.color(kind),
        });
        true
    }

    /// Whether the document has any unsaved edit — highlights, view
    /// rotation, page reorder/deletion, staged OCR, or filled form fields.
    /// Drives the "Save"/"Save As…" enablement and the close prompt.
    pub fn has_unsaved_edits(&self) -> bool {
        !self.markups.is_empty()
            || !self.free_texts.is_empty()
            || !self.stamps.is_empty()
            || self.any_page_rotated()
            || self.pages_edited()
            || !self.ocr_texts.is_empty()
            || self.form_edited
            || !self.text_edits.is_empty()
            || !self.image_edits.is_empty()
            || !self.deleted_annotations.is_empty()
    }

    /// Remembers the current edit state so the next change can be undone.
    ///
    /// Called at the top of every mutating operation. Operations that build
    /// on others (deleting an organizer selection deletes many pages) push
    /// **once** and then use the non-pushing internals, so one user action
    /// is one undo step.
    fn push_undo(&mut self) {
        self.edit_serial += 1;
        if self.document.is_none() {
            return;
        }
        if self.undo_stack.len() == MAX_UNDO_STEPS {
            self.undo_stack.remove(0);
        }
        let snapshot = self.snapshot();
        self.undo_stack.push(snapshot);
        // A new edit starts a new future: what was undone can no longer be
        // redone on top of it.
        self.redo_stack.clear();
    }

    /// The pending edits as they stand, for the undo/redo history.
    fn snapshot(&self) -> EditSnapshot {
        EditSnapshot {
            rotations: self.rotations.clone(),
            markups: self.markups.clone(),
            free_texts: self.free_texts.clone(),
            stamps: self.stamps.clone(),
            ocr_texts: self.ocr_texts.clone(),
            page_order: self.page_order.clone(),
            form_values: self.form_values.clone(),
            form_edited: self.form_edited,
            text_edits: self.text_edits.clone(),
            image_edits: self.image_edits.clone(),
            deleted_annotations: self.deleted_annotations.clone(),
            current_page: self.current_page,
        }
    }

    /// Whether there is anything to undo (drives the toolbar's enablement).
    /// Changes with every edit, undo and redo: "Undo" on a notice is only
    /// about the edit that raised it.
    pub fn edit_serial(&self) -> i32 {
        self.edit_serial
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    /// Reverts the most recent edit. Returns whether anything changed.
    ///
    /// Transient state that could now point at something that no longer
    /// exists — the text selection and the organizer's multi-selection — is
    /// dropped rather than remapped.
    pub fn undo(&mut self) -> bool {
        let Some(snapshot) = self.undo_stack.pop() else {
            return false;
        };
        self.edit_serial += 1;
        let undone = self.snapshot();
        self.redo_stack.push(undone);
        self.restore(snapshot);
        true
    }

    /// Undoes an edit that could not be made after all, as if it had not been
    /// tried.
    pub fn take_back(&mut self) {
        if let Some(snapshot) = self.undo_stack.pop() {
            let selection = self.selection.take();
            self.restore(snapshot);
            self.selection = selection;
        }
    }

    /// Whether an undone edit can be brought back.
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Re-applies the edit the last [`Self::undo`] took back. Returns
    /// whether anything changed. Any new edit empties this history.
    pub fn redo(&mut self) -> bool {
        let Some(snapshot) = self.redo_stack.pop() else {
            return false;
        };
        self.edit_serial += 1;
        let current = self.snapshot();
        self.undo_stack.push(current);
        self.restore(snapshot);
        true
    }

    /// Makes `snapshot` the pending edits, dropping the transient state
    /// that could now dangle.
    fn restore(&mut self, snapshot: EditSnapshot) {
        self.rotations = snapshot.rotations;
        self.markups = snapshot.markups;
        self.free_texts = snapshot.free_texts;
        self.stamps = snapshot.stamps;
        self.ocr_texts = snapshot.ocr_texts;
        self.page_order = snapshot.page_order;
        self.form_values = snapshot.form_values;
        self.form_edited = snapshot.form_edited;
        self.text_edits = snapshot.text_edits;
        self.image_edits = snapshot.image_edits;
        self.deleted_annotations = snapshot.deleted_annotations;
        // Pending annotations are named by index; the lists just changed.
        self.selected_annotation = None;
        self.current_page = snapshot.current_page.min(self.page_order.len().saturating_sub(1));
        self.selection = None;
        self.organizer_selected.clear();
        self.organizer_anchor = None;
        // Hits may name pages the undo just removed or brought back, and a
        // `Search` does not keep its query to re-run — dropping it is the
        // honest answer (the user re-submits, as after a page deletion).
        self.search = None;
    }

    /// Installs the annotations listed for the open document (called right
    /// after [`Self::set_document`], like the images).
    pub fn set_annotations(&mut self, annotations: Vec<pdf_core::PdfAnnotation>) {
        self.annotations = annotations;
        self.selected_annotation = None;
    }

    /// The same annotations and images as before, where they are now.
    pub fn relist(&mut self, annotations: Vec<pdf_core::PdfAnnotation>, images: Vec<pdf_core::PdfImage>) {
        self.annotations = annotations;
        self.images = images;
    }

    /// The annotations that were in the document when it was opened.
    pub fn annotations(&self) -> &[pdf_core::PdfAnnotation] {
        &self.annotations
    }

    /// Existing annotations marked for removal, not yet written to a file.
    pub fn pending_deleted_annotations(&self) -> &[pdf_core::AnnotationId] {
        &self.deleted_annotations
    }

    /// The annotation the user clicked, if any.
    pub fn selected_annotation(&self) -> Option<AnnotationTarget> {
        self.selected_annotation
    }

    /// The page (original index) and the areas of `target`, in the page's
    /// stored display space — what the selection outline is drawn around.
    /// `None` when the target no longer names anything.
    pub fn annotation_rects(&self, target: AnnotationTarget) -> Option<(usize, Vec<PageRect>)> {
        match target {
            AnnotationTarget::Existing(id) => self
                .annotations
                .iter()
                .find(|annotation| annotation.id == id && !self.deleted_annotations.contains(&id))
                .map(|annotation| (annotation.page, annotation.rects.clone())),
            AnnotationTarget::PendingMarkup(index) => self
                .markups
                .get(index)
                .map(|markup| (markup.page, markup.rects.clone())),
            AnnotationTarget::PendingFreeText(index) => self
                .free_texts
                .get(index)
                .map(|free_text| (free_text.page, vec![free_text.rect])),
            AnnotationTarget::PendingStamp(index) => self
                .stamps
                .get(index)
                .map(|stamp| (stamp.page, vec![stamp.rect])),
        }
    }

    /// Selects the annotation at `point` (page points, top-left, the page's
    /// stored display space) on original page `page` — pending ones and
    /// ones already in the file alike — or clears the selection when none
    /// is there. The **smallest** area hit wins, so a text box sitting on a
    /// highlighted paragraph can still be picked. Returns whether the
    /// selection changed.
    pub fn select_annotation_at(&mut self, page: usize, point: (f64, f64)) -> bool {
        let hit = self.annotation_at(page, point);
        let changed = hit != self.selected_annotation;
        self.selected_annotation = hit;
        changed
    }

    /// Whether the document has any annotation this app can select.
    pub fn has_annotations(&self) -> bool {
        !self.annotations_in_order().is_empty()
    }

    /// Every annotation still there, in reading order: the page as displayed,
    /// then downwards, then across.
    fn annotations_in_order(&self) -> Vec<(ReadingPlace, AnnotationTarget)> {
        let existing = self.annotations.iter().map(|annotation| AnnotationTarget::Existing(annotation.id));
        let mut found: Vec<_> = existing
            .chain((0..self.markups.len()).map(AnnotationTarget::PendingMarkup))
            .chain((0..self.free_texts.len()).map(AnnotationTarget::PendingFreeText))
            .chain((0..self.stamps.len()).map(AnnotationTarget::PendingStamp))
            .filter_map(|target| {
                let (page, rects) = self.annotation_rects(target)?;
                Some((self.reading_place(page, rects.first()?)?, target))
            })
            .collect();
        found.sort_by(|(one, _), (other, _)| one.total_cmp(other));
        found
    }

    /// `None` on a deleted page.
    fn reading_place(&self, page: usize, rect: &PageRect) -> Option<ReadingPlace> {
        let position = self.order_position(page)?;
        let page_size = self.document()?.page_size(page).ok()?;
        let seen = self.page_rotation(page).apply_to_rect(*rect, page_size);
        Some(ReadingPlace { position, y: seen.y, x: seen.x })
    }

    /// Selects the annotation after the selected one (or before it), going
    /// round; without one, the first from the page in view on. Returns its
    /// place among them, from 0, and how many there are.
    pub fn step_annotation(&mut self, forward: bool) -> Option<(usize, usize)> {
        let found = self.annotations_in_order();
        let selected = found.iter().position(|(_, target)| Some(*target) == self.selected_annotation);
        let places: Vec<usize> = found.iter().map(|(place, _)| place.position).collect();
        let index = step_from(selected, &places, self.current_page, forward)?;
        self.selected_annotation = Some(found[index].1);
        Some((index, found.len()))
    }

    /// As [`Self::step_annotation`], for the pictures.
    pub fn step_image(&mut self, forward: bool) -> Option<(usize, usize)> {
        let mut found: Vec<(ReadingPlace, usize)> = self
            .images
            .iter()
            .enumerate()
            .filter_map(|(index, image)| Some((self.reading_place(image.page, &image.rect)?, index)))
            .collect();
        found.sort_by(|(one, _), (other, _)| one.total_cmp(other));
        let selected = found.iter().position(|(_, index)| Some(*index) == self.selected_image);
        let places: Vec<usize> = found.iter().map(|(place, _)| place.position).collect();
        let index = step_from(selected, &places, self.current_page, forward)?;
        self.selected_image = Some(found[index].1);
        Some((index, found.len()))
    }

    /// The link at `point` on original page `page` (the page's stored
    /// display space, like annotations). Links overlap now and then — a
    /// word inside a bigger linked phrase — so the **smallest** area wins,
    /// the one the pointer is most plausibly aimed at.
    pub fn link_at(&self, page: usize, point: (f64, f64)) -> Option<pdf_core::PdfLink> {
        self.document()?
            .links(page)
            .iter()
            .filter(|link| {
                point.0 >= link.rect.x
                    && point.0 <= link.rect.x + link.rect.width
                    && point.1 >= link.rect.y
                    && point.1 <= link.rect.y + link.rect.height
            })
            .min_by(|a, b| {
                (a.rect.width * a.rect.height)
                    .partial_cmp(&(b.rect.width * b.rect.height))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .cloned()
    }

    /// The annotation at `point` on original page `page`, without selecting
    /// it — what a click there would pick (also what the pointer is
    /// hovering, for the cursor).
    pub fn annotation_at(&self, page: usize, point: (f64, f64)) -> Option<AnnotationTarget> {
        let inside = |rect: &PageRect| {
            point.0 >= rect.x
                && point.0 <= rect.x + rect.width
                && point.1 >= rect.y
                && point.1 <= rect.y + rect.height
        };
        let area = |rect: &PageRect| rect.width * rect.height;

        let existing = self
            .annotations
            .iter()
            .filter(|annotation| !self.deleted_annotations.contains(&annotation.id))
            .map(|annotation| {
                (AnnotationTarget::Existing(annotation.id), annotation.page, annotation.rects.as_slice())
            });
        let markups = self.markups.iter().enumerate().map(|(index, markup)| {
            (AnnotationTarget::PendingMarkup(index), markup.page, markup.rects.as_slice())
        });
        let free_texts = self.free_texts.iter().enumerate().map(|(index, free_text)| {
            (
                AnnotationTarget::PendingFreeText(index),
                free_text.page,
                std::slice::from_ref(&free_text.rect),
            )
        });
        let stamps = self.stamps.iter().enumerate().map(|(index, stamp)| {
            (
                AnnotationTarget::PendingStamp(index),
                stamp.page,
                std::slice::from_ref(&stamp.rect),
            )
        });

        existing
            .chain(markups)
            .chain(free_texts)
            .chain(stamps)
            .filter(|(_, on_page, _)| *on_page == page)
            .filter_map(|(target, _, rects)| {
                rects
                    .iter()
                    .filter(|rect| inside(rect))
                    .map(area)
                    .min_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
                    .map(|smallest| (target, smallest))
            })
            .min_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(target, _)| target)
    }

    /// What kind of annotation `target` is, if it still names one.
    pub fn annotation_kind(&self, target: AnnotationTarget) -> Option<pdf_core::AnnotationKind> {
        match target {
            AnnotationTarget::Existing(id) => self
                .annotations
                .iter()
                .find(|annotation| annotation.id == id && !self.deleted_annotations.contains(&id))
                .map(|annotation| annotation.kind),
            AnnotationTarget::PendingMarkup(index) => self
                .markups
                .get(index)
                .map(|markup| pdf_core::AnnotationKind::Markup(markup.kind)),
            AnnotationTarget::PendingFreeText(index) => self
                .free_texts
                .get(index)
                .map(|_| pdf_core::AnnotationKind::FreeText),
            AnnotationTarget::PendingStamp(index) => self
                .stamps
                .get(index)
                .map(|_| pdf_core::AnnotationKind::Stamp),
        }
    }

    /// `target` as a text box that can be written (again): a pending one as
    /// is, one already in the file rebuilt from what was read of it. `None`
    /// when the target is not a text box, when its font is not installed, or
    /// when that font cannot draw all of its text — moving or re-editing rewrites the box, and
    /// rewriting must never silently change what it says.
    pub fn free_text_of(&self, target: AnnotationTarget) -> Option<FreeText> {
        match target {
            AnnotationTarget::PendingFreeText(index) => self.free_texts.get(index).cloned(),
            AnnotationTarget::Existing(id) => {
                let annotation = self.annotations.iter().find(|annotation| {
                    annotation.id == id && !self.deleted_annotations.contains(&id)
                })?;
                let content = annotation.free_text.as_ref()?;
                if !self.text_fonts.can_write(&content.text, &content.runs) {
                    return None;
                }
                Some(FreeText {
                    page: annotation.page,
                    rect: *annotation.rects.first()?,
                    text: content.text.clone(),
                    runs: content.runs.clone(),
                    font_size: content.font_size,
                    rotation: content.rotation,
                })
            }
            AnnotationTarget::PendingMarkup(_) | AnnotationTarget::PendingStamp(_) => None,
        }
    }

    /// Turns `target` into a *pending* annotation of this session and
    /// returns its new name: a pending one is returned unchanged; one
    /// already in the file is marked for removal and re-created as pending
    /// (same place, same content), so every later change is an ordinary
    /// edit of a pending annotation. Records nothing in the undo history —
    /// callers push once for their whole operation.
    fn adopt(&mut self, target: AnnotationTarget) -> Option<AnnotationTarget> {
        let AnnotationTarget::Existing(id) = target else {
            return self.annotation_rects(target).map(|_| target);
        };
        let annotation = self
            .annotations
            .iter()
            .find(|annotation| annotation.id == id && !self.deleted_annotations.contains(&id))?
            .clone();
        let adopted = match annotation.kind {
            pdf_core::AnnotationKind::FreeText => {
                let free_text = self.free_text_of(target)?;
                self.free_texts.push(free_text);
                AnnotationTarget::PendingFreeText(self.free_texts.len() - 1)
            }
            pdf_core::AnnotationKind::Markup(kind) => {
                self.markups.push(Markup {
                    page: annotation.page,
                    rects: annotation.rects,
                    kind,
                    color: self.markup_settings.color(kind),
                });
                AnnotationTarget::PendingMarkup(self.markups.len() - 1)
            }
            // Its picture is not read back from the file.
            pdf_core::AnnotationKind::Stamp => return None,
        };
        self.deleted_annotations.push(id);
        Some(adopted)
    }

    /// Starts moving the selected text box: one undo step covering the whole
    /// drag. Returns the index of the pending box to move with
    /// [`Self::set_free_text_rect`], or `None` when the selection is not a
    /// movable text box.
    pub fn begin_move_selected_text_box(&mut self) -> Option<usize> {
        if !self.may(Need::Comment) {
            return None;
        }
        let target = self.selected_annotation?;
        self.free_text_of(target)?;
        self.push_undo();
        let adopted = self.adopt(target)?;
        self.selected_annotation = Some(adopted);
        match adopted {
            AnnotationTarget::PendingFreeText(index) => Some(index),
            _ => None,
        }
    }

    /// Puts pending text box `index` at `rect` — the steps of a drag begun
    /// with [`Self::begin_move_selected_text_box`], which recorded the undo
    /// step for all of them.
    pub fn set_free_text_rect(&mut self, index: usize, rect: PageRect) {
        if let Some(free_text) = self.free_texts.get_mut(index) {
            free_text.rect = rect;
        }
    }

    /// Starts moving the selected text box or pending stamp: one undo step
    /// for the whole drag. Returns what to move with [`Self::move_pending`],
    /// or `None` when the selection cannot be moved.
    pub fn begin_move_selected(&mut self) -> Option<AnnotationTarget> {
        if !self.may(Need::Comment) {
            return None;
        }
        if let Some(target @ AnnotationTarget::PendingStamp(index)) = self.selected_annotation {
            self.stamps.get(index)?;
            self.push_undo();
            return Some(target);
        }
        self.begin_move_selected_text_box()
            .map(AnnotationTarget::PendingFreeText)
    }

    /// Puts a pending text box or stamp at `rect` — the steps of a drag
    /// begun with [`Self::begin_move_selected`], which recorded the undo.
    pub fn move_pending(&mut self, target: AnnotationTarget, rect: PageRect) {
        match target {
            AnnotationTarget::PendingFreeText(index) => self.set_free_text_rect(index, rect),
            AnnotationTarget::PendingStamp(index) => {
                if let Some(stamp) = self.stamps.get_mut(index) {
                    stamp.rect = rect;
                }
            }
            _ => {}
        }
    }

    /// Signature pictures placed this session, not yet written to a file.
    pub fn pending_stamps(&self) -> &[Stamp] {
        &self.stamps
    }

    /// Records a stamp (one undo step) and selects it, so that it can be
    /// resized or removed right away.
    pub fn add_stamp(&mut self, stamp: Stamp) {
        if !self.may(Need::Comment) {
            return;
        }
        self.push_undo();
        self.stamps.push(stamp);
        self.selected_annotation = Some(AnnotationTarget::PendingStamp(self.stamps.len() - 1));
    }

    /// The topmost pending stamp at `point` on original page `page` — what
    /// the stamp tool grabs instead of placing another one there.
    pub fn stamp_at(&self, page: usize, point: (f64, f64)) -> Option<AnnotationTarget> {
        self.stamps
            .iter()
            .rposition(|stamp| {
                stamp.page == page
                    && (stamp.rect.x..=stamp.rect.x + stamp.rect.width).contains(&point.0)
                    && (stamp.rect.y..=stamp.rect.y + stamp.rect.height).contains(&point.1)
            })
            .map(AnnotationTarget::PendingStamp)
    }

    /// Makes the selected pending stamp `factor` times as large (one undo
    /// step). Returns whether anything changed.
    pub fn resize_selected_stamp(&mut self, factor: f64) -> bool {
        if !self.may(Need::Comment) {
            return false;
        }
        let Some(AnnotationTarget::PendingStamp(index)) = self.selected_annotation else {
            return false;
        };
        let Some(stamp) = self.stamps.get(index) else {
            return false;
        };
        let Some(page_size) = self
            .document
            .as_ref()
            .and_then(|document| document.page_size(stamp.page).ok())
        else {
            return false;
        };
        let resized = scaled_stamp(stamp.rect, factor, page_size);
        if resized == stamp.rect {
            return false;
        }
        self.push_undo();
        self.stamps[index].rect = resized;
        true
    }

    /// What the stamp tool places, if a picture has been chosen.
    pub fn active_stamp(&self) -> Option<&ActiveStamp> {
        self.active_stamp.as_ref()
    }

    pub fn set_active_stamp(&mut self, stamp: Option<ActiveStamp>) {
        self.active_stamp = stamp;
    }

    /// Replaces the text box `target` with `replacement` — the outcome of
    /// re-editing it — or removes it when `None` (its text was emptied).
    /// One undo step. A box already in the file is rewritten: the original
    /// is marked for removal and the new one becomes pending. Returns
    /// whether anything changed (an untouched box is left alone, so merely
    /// opening and closing the editor rewrites nothing).
    pub fn replace_text_box(&mut self, target: AnnotationTarget, replacement: Option<FreeText>) -> bool {
        if !self.may(Need::Comment) {
            return false;
        }
        let Some(current) = self.free_text_of(target) else {
            return false;
        };
        if replacement.as_ref() == Some(&current) {
            return false;
        }
        self.push_undo();
        self.selected_annotation = None;
        match (self.adopt(target), replacement) {
            (Some(AnnotationTarget::PendingFreeText(index)), Some(replacement)) => {
                self.free_texts[index] = replacement;
            }
            (Some(AnnotationTarget::PendingFreeText(index)), None) => {
                self.free_texts.remove(index);
            }
            _ => {}
        }
        true
    }

    /// Gives the selected text box — all of its words — another font size
    /// and/or look (one undo step); one already in the file is rewritten. The
    /// box grows downwards when it needs more lines, and it stays selected.
    /// Returns whether anything changed, with a remark for the user if there
    /// is one; an error is the reason the change was refused.
    pub fn restyle_selected_text_box(
        &mut self,
        font_size: Option<f64>,
        change: &LookChange,
    ) -> Result<(bool, Option<Lack>), Lack> {
        let unchanged = Ok((false, None));
        if !self.may(Need::Comment) {
            return unchanged;
        }
        let Some(target) = self.selected_annotation else {
            return unchanged;
        };
        let Some(current) = self.free_text_of(target) else {
            return unchanged;
        };
        let Some(page_size) = self
            .document
            .as_ref()
            .and_then(|document| document.page_size(current.page).ok())
        else {
            return unchanged;
        };
        let everything = 0..current.text.len();
        let (runs, remark) =
            restyled(&current.text, &current.runs, everything, change, &self.text_fonts)?;
        let restyled = fitted_text_box(
            FreeText {
                runs,
                font_size: font_size.unwrap_or(current.font_size),
                ..current.clone()
            },
            &self.text_fonts,
            page_size,
        );
        if restyled == current {
            return Ok((false, remark));
        }
        self.push_undo();
        let Some(AnnotationTarget::PendingFreeText(index)) = self.adopt(target) else {
            return unchanged;
        };
        self.free_texts[index] = restyled;
        self.selected_annotation = Some(AnnotationTarget::PendingFreeText(index));
        Ok((true, remark))
    }

    /// Gives the selected text markup the colour `color` (one undo step);
    /// one already in the file is rewritten in it. The markup stays
    /// selected. Returns `false` when the selection is not text markup or
    /// already has that colour.
    pub fn recolor_selected_markup(&mut self, color: pdf_core::Rgb) -> bool {
        if !self.may(Need::Comment) {
            return false;
        }
        let Some(target) = self.selected_annotation else {
            return false;
        };
        if !matches!(self.annotation_kind(target), Some(pdf_core::AnnotationKind::Markup(_))) {
            return false;
        }
        if let AnnotationTarget::PendingMarkup(index) = target {
            if self.markups.get(index).is_some_and(|markup| markup.color == color) {
                return false;
            }
        }
        self.push_undo();
        let Some(AnnotationTarget::PendingMarkup(index)) = self.adopt(target) else {
            return false;
        };
        self.markups[index].color = color;
        self.selected_annotation = Some(AnnotationTarget::PendingMarkup(index));
        true
    }

    /// Makes the selected text markup of another kind (one undo step). It
    /// keeps its colour when the new kind offers it, else takes the one that
    /// kind is set to. Returns `false` when nothing changed.
    pub fn change_selected_markup_kind(&mut self, kind: MarkupKind) -> bool {
        if !self.may(Need::Comment) {
            return false;
        }
        let Some(target) = self.selected_annotation else {
            return false;
        };
        match self.annotation_kind(target) {
            Some(pdf_core::AnnotationKind::Markup(current)) if current != kind => {}
            _ => return false,
        }
        self.push_undo();
        let Some(AnnotationTarget::PendingMarkup(index)) = self.adopt(target) else {
            return false;
        };
        let markup = &mut self.markups[index];
        markup.kind = kind;
        if !crate::markup_settings::palette(kind).contains(&markup.color) {
            markup.color = self.markup_settings.color(kind);
        }
        self.selected_annotation = Some(AnnotationTarget::PendingMarkup(index));
        true
    }

    /// The colour of the selected pending markup, if that is what is
    /// selected (one already in the file has no known colour here).
    pub fn selected_markup_color(&self) -> Option<pdf_core::Rgb> {
        match self.selected_annotation? {
            AnnotationTarget::PendingMarkup(index) => self.markups.get(index).map(|markup| markup.color),
            _ => None,
        }
    }

    /// Selects `target` directly (after an operation that renamed it).
    pub fn set_selected_annotation(&mut self, target: Option<AnnotationTarget>) {
        self.selected_annotation = target;
    }

    /// Drops the annotation selection (a new press, Escape, …). Returns
    /// whether there was one.
    pub fn clear_annotation_selection(&mut self) -> bool {
        self.selected_annotation.take().is_some()
    }

    /// Removes the selected annotation (one undo step): a pending one just
    /// leaves its list, one already in the file is marked for removal on
    /// save. Returns `false` when nothing (valid) was selected.
    pub fn delete_selected_annotation(&mut self) -> bool {
        if !self.may(Need::Comment) {
            return false;
        }
        let Some(target) = self.selected_annotation.take() else {
            return false;
        };
        // Validate before recording, so a stale target is not an undo step.
        if self.annotation_rects(target).is_none() {
            return false;
        }
        self.push_undo();
        match target {
            AnnotationTarget::Existing(id) => self.deleted_annotations.push(id),
            AnnotationTarget::PendingMarkup(index) => {
                self.markups.remove(index);
            }
            AnnotationTarget::PendingFreeText(index) => {
                self.free_texts.remove(index);
            }
            AnnotationTarget::PendingStamp(index) => {
                self.stamps.remove(index);
            }
        }
        true
    }

    /// Installs the images listed for the open document (called right after
    /// [`Self::set_document`], like the form fields).
    pub fn set_images(&mut self, images: Vec<pdf_core::PdfImage>) {
        self.images = images;
        self.selected_image = None;
    }

    /// The document's images with their placements.
    pub fn images(&self) -> &[pdf_core::PdfImage] {
        &self.images
    }

    /// The image the user picked, if any.
    pub fn selected_image(&self) -> Option<&pdf_core::PdfImage> {
        self.selected_image.and_then(|index| self.images.get(index))
    }

    /// Picks the image drawn at `point` (unrotated page points, top-left)
    /// on original page `page`, or clears the pick when none is there.
    ///
    /// Images overlap often — a photo inside a framed box, a logo over a
    /// banner — so the **smallest** hit wins, which is the one whose edge
    /// the user was aiming at.
    pub fn select_image_at(&mut self, page: usize, point: (f64, f64)) -> bool {
        let hit = self
            .images
            .iter()
            .enumerate()
            .filter(|(_, image)| {
                image.page == page
                    && point.0 >= image.rect.x
                    && point.0 <= image.rect.x + image.rect.width
                    && point.1 >= image.rect.y
                    && point.1 <= image.rect.y + image.rect.height
            })
            .min_by(|(_, a), (_, b)| {
                let area = |rect: &PageRect| rect.width * rect.height;
                area(&a.rect)
                    .partial_cmp(&area(&b.rect))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(index, _)| index);
        let changed = hit != self.selected_image;
        self.selected_image = hit;
        changed
    }

    /// Drops the image pick (a new text selection, Escape, …).
    pub fn clear_image_selection(&mut self) {
        self.selected_image = None;
    }

    /// Stages a swap for the picked image. Re-picking the same image object
    /// replaces its pending swap rather than queueing a second one.
    pub fn add_image_edit(&mut self, edit: pdf_core::ImageEdit) {
        if !self.may(Need::Change) {
            return;
        }
        self.push_undo();
        self.image_edits.retain(|existing| existing.id != edit.id);
        self.image_edits.push(edit);
    }

    /// Image swaps staged this session.
    pub fn image_edits(&self) -> &[pdf_core::ImageEdit] {
        &self.image_edits
    }

    /// Records a pending text-run replacement. `shift` is how the rest of the
    /// line moves: the marks over it that are not saved yet move too. The
    /// selection that seeded it is consumed by the caller.
    pub fn add_text_edit(&mut self, edit: TextEdit, shift: Option<&pdf_write::LineShift>) {
        if !self.may(Need::Change) {
            return;
        }
        self.push_undo();
        if let Some(shift) = shift {
            for markup in self.markups.iter_mut().filter(|markup| markup.page == edit.page) {
                for rect in &mut markup.rects {
                    *rect = shift.follow_rect(*rect);
                }
            }
        }
        self.text_edits.push(edit);
        // Its hits are where the text was.
        self.search = None;
    }

    /// Makes the open document show the pending text edits: see
    /// [`Document::show_text_edits`].
    pub fn show_text_edits(&mut self) -> Result<bool, AppError> {
        let mut edits = self.pending_text_edits();
        edits.extend(self.trial_text_edit.clone());
        match &mut self.document {
            Some(document) => document.show_text_edits(edits),
            None => Ok(false),
        }
    }

    /// The text edits made this session, in order: each one is about the page as
    /// the ones before left it.
    pub fn pending_text_edits(&self) -> Vec<TextEdit> {
        self.text_edits.clone()
    }

    /// Shows a text edit on the page before it is made, or stops showing it. It is
    /// in no output. Returns whether anything changed.
    pub fn set_trial_text_edit(&mut self, trial: Option<TextEdit>) -> bool {
        let changed = self.trial_text_edit != trial;
        self.trial_text_edit = trial;
        changed
    }

    pub fn has_trial_text_edit(&self) -> bool {
        self.trial_text_edit.is_some()
    }

    /// Highlights made this session, not yet written to a file.
    pub fn pending_markups(&self) -> &[Markup] {
        &self.markups
    }

    /// Text boxes typed this session, not yet written to a file.
    pub fn pending_free_texts(&self) -> &[FreeText] {
        &self.free_texts
    }

    /// Records a pending text box (one undo step).
    pub fn add_free_text(&mut self, free_text: FreeText) {
        if !self.may(Need::Comment) {
            return;
        }
        self.push_undo();
        self.free_texts.push(free_text);
    }

    /// Moves the text-box size along the available sizes; a failed persist
    /// is logged, never blocking. Boxes already made keep their size.
    pub fn step_text_box_size(&mut self, steps: i32) {
        if let Err(error) = self.markup_settings.step_text_size(steps) {
            eprintln!("could not persist the markup settings: {error}");
        }
    }

    /// The fonts text boxes can be written in.
    pub fn text_fonts(&self) -> &TextFonts {
        &self.text_fonts
    }

    /// The look new text boxes start in: the chosen one, as far as its font
    /// is installed and has the style.
    pub fn text_box_look(&self) -> TextLook {
        let settings = &self.markup_settings;
        let font = settings
            .text_font()
            .filter(|font| self.text_fonts.face(Some(font), FontStyle::default()).is_some());
        TextLook {
            font: font.map(str::to_owned),
            style: self.text_fonts.nearest_style(font, settings.text_style()),
            underline: settings.text_underline(),
            color: settings.text_color(),
        }
    }

    /// Picks the look new text boxes start in; a failed persist is logged,
    /// never blocking.
    pub fn set_text_box_look(&mut self, look: TextLook) {
        let settings = &mut self.markup_settings;
        let color = LINE_PALETTE.iter().position(|&color| color == look.color);
        let outcome = settings
            .set_text_font(look.font)
            .and_then(|()| settings.set_text_style(look.style))
            .and_then(|()| settings.set_text_underline(look.underline))
            .and_then(|()| color.map_or(Ok(()), |index| settings.set_text_color_index(index)));
        if let Err(error) = outcome {
            eprintln!("could not persist the markup settings: {error}");
        }
    }

    /// Stores a recognized page's text layer; re-running OCR on the same
    /// page replaces the previous result.
    pub fn add_ocr_text(&mut self, layer: PageText) {
        if !self.may(Need::Change) {
            return;
        }
        self.push_undo();
        self.ocr_texts.retain(|existing| existing.page != layer.page);
        self.ocr_texts.push(layer);
    }

    /// Recognized-but-unsaved OCR text layers.
    pub fn pending_ocr_text(&self) -> &[PageText] {
        &self.ocr_texts
    }

    /// Whether original page `page` already has a recognized layer.
    pub fn has_ocr_text_for(&self, page: usize) -> bool {
        self.ocr_texts.iter().any(|layer| layer.page == page)
    }

    /// Original indices of the pages still needing OCR — image-only, in
    /// the pending view, without a staged layer — in display order: the
    /// batch-OCR work list.
    pub fn ocr_candidates(&self) -> Vec<usize> {
        let Some(document) = &self.document else {
            return Vec::new();
        };
        self.page_order
            .iter()
            .copied()
            .filter(|&original| {
                document.is_image_only(original) && !self.has_ocr_text_for(original)
            })
            .collect()
    }

    /// Searches the whole document under [`Self::search_options`], replacing
    /// any previous search. Returns the number of hits (see [`MAX_SEARCH_HITS`]). The
    /// current hit starts at the first match on or after the current page.
    pub fn run_search(&mut self, query: &str) -> Result<usize, AppError> {
        self.search = None;
        let Some(document) = &self.document else {
            return Ok(0);
        };
        if query.is_empty() {
            return Ok(0);
        }

        let options = self.search_options();
        let mut hits = Vec::new();
        let mut capped = false;
        // Walked in *display order* so next/previous follow what is on
        // screen; `hit.page` stays an original index (engine space).
        'pages: for position in 0..self.page_count() {
            let page = self.original_page(position);
            for rect in document.find_text(page, query, options)? {
                hits.push(SearchHit { page, rect });
                if hits.len() == MAX_SEARCH_HITS {
                    capped = true;
                    break 'pages;
                }
            }
        }

        if hits.is_empty() {
            return Ok(0);
        }
        let count = hits.len();
        let current = hits
            .iter()
            .position(|hit| {
                self.order_position(hit.page)
                    .is_some_and(|position| position >= self.current_page)
            })
            .unwrap_or(0);
        self.search = Some(Search {
            hits,
            current,
            capped,
        });
        Ok(count)
    }

    pub fn clear_search(&mut self) {
        self.search = None;
    }

    /// Re-sorts active search hits into the current display order (called
    /// after a page reorder — hits stay valid, only the next/previous walk
    /// changes). The current hit keeps pointing at the same match.
    pub fn resync_search_order(&mut self) {
        // Position lookup built first: `order_position` borrows `self`.
        // Sized by the *document's* page count — original indices can
        // exceed the (possibly shortened) pending order's length.
        let count = self
            .document
            .as_ref()
            .map_or(self.page_order.len(), Document::page_count);
        let mut position_of = vec![usize::MAX; count];
        for (position, &original) in self.page_order.iter().enumerate() {
            if let Some(slot) = position_of.get_mut(original) {
                *slot = position;
            }
        }
        let Some(search) = &mut self.search else {
            return;
        };
        let current = search.hits.get(search.current).map(|hit| (hit.page, hit.rect));
        search.hits.sort_by_key(|hit| {
            position_of.get(hit.page).copied().unwrap_or(hit.page)
        });
        if let Some((page, rect)) = current {
            if let Some(index) = search
                .hits
                .iter()
                .position(|hit| hit.page == page && hit.rect == rect)
            {
                search.current = index;
            }
        }
    }

    /// All hits of the active search, in page order (empty when none).
    pub fn search_hits(&self) -> &[SearchHit] {
        self.search.as_ref().map_or(&[], |search| &search.hits)
    }

    /// Index into [`Self::search_hits`] of the highlighted result.
    pub fn current_hit_index(&self) -> Option<usize> {
        self.search.as_ref().map(|search| search.current)
    }

    pub fn search_capped(&self) -> bool {
        self.search.as_ref().is_some_and(|search| search.capped)
    }

    /// Advances to the next hit, wrapping around. Returns its index.
    pub fn go_to_next_hit(&mut self) -> Option<usize> {
        let search = self.search.as_mut()?;
        // It was the match before (see `select_current_hit`).
        self.selection = None;
        search.current = (search.current + 1) % search.hits.len();
        Some(search.current)
    }

    /// Goes back one hit, wrapping around. Returns its index.
    pub fn go_to_previous_hit(&mut self) -> Option<usize> {
        let search = self.search.as_mut()?;
        self.selection = None;
        search.current = search
            .current
            .checked_sub(1)
            .unwrap_or(search.hits.len() - 1);
        Some(search.current)
    }

    /// Resolves the active zoom mode to a concrete render scale for the
    /// current page inside a `viewport` (logical pixels). `None` without a
    /// document. Degenerate viewports (0x0 before first layout) clamp to
    /// [`MIN_ZOOM`] instead of producing a zero scale.
    pub fn effective_scale(&self, viewport: (f64, f64)) -> Result<Option<f64>, AppError> {
        let Some(document) = &self.document else {
            return Ok(None);
        };
        // Fit modes fit the current *row* as displayed (each page's own
        // rotation and the page order applied): in dual mode both pages of
        // the spread must be on screen together.
        let current_original = self.original_page(self.current_page);
        let (mut fit_width, mut fit_height) = self
            .page_rotation(current_original)
            .apply_to_size(document.page_size(current_original)?);
        if self.spread == SpreadMode::Dual {
            if let Some(partner) = dual_partner(self.current_page, self.page_count()) {
                let partner_original = self.original_page(partner);
                let (partner_width, partner_height) = self
                    .page_rotation(partner_original)
                    .apply_to_size(document.page_size(partner_original)?);
                fit_width += partner_width;
                fit_height = fit_height.max(partner_height);
            }
        }
        let (viewport_width, viewport_height) = viewport;

        let scale = match self.zoom {
            ZoomMode::Manual(factor) => factor,
            ZoomMode::FitWidth => viewport_width / fit_width,
            ZoomMode::FitPage => {
                (viewport_width / fit_width).min(viewport_height / fit_height)
            }
        };
        let side = document.page_sizes.iter().map(|size| size.0.max(size.1)).fold(1.0, f64::max);
        let most = self.longest_side.map_or(MAX_ZOOM, |longest| longest / side);
        Ok(Some(scale.min(most).clamp(MIN_ZOOM, MAX_ZOOM)))
    }

    /// Sets the longest side, in logical pixels, that the window can draw a
    /// page at. The zoom stops there.
    pub fn set_longest_side(&mut self, longest_side: f64) {
        self.longest_side = Some(longest_side);
    }
}

/// A successfully opened PDF document, engine held behind the `pdf-core` trait.
pub struct Document {
    path: PathBuf,
    pdf: Box<dyn PdfDocument>,
    /// All page sizes in points, collected once at open: continuous-scroll
    /// layout needs them all, and engine calls per relayout would add up.
    page_sizes: Vec<(f64, f64)>,
    /// Outline collected once at open: it is static for the document's
    /// lifetime and the sidebar reads it on every rebuild.
    outline: Vec<OutlineEntry>,
    /// Per-page OCR-candidate flags (raster image, no text layer),
    /// collected once at open — the indicator reads them on every page
    /// change.
    image_only: Vec<bool>,
    /// The password the document was opened with, if it was encrypted. Write
    /// operations need it to decrypt the source before lopdf reads it.
    password: Option<String>,
    /// How the file is protected, `None` if it is not.
    protection: Option<pdf_write::Protection>,
    /// What it allows with the password it was opened with.
    allowed: pdf_core::Allowed,
    /// The permissions password was given afterwards.
    unlocked: bool,
    /// Digital signatures found and validated once at open.
    signatures: Vec<pdf_core::SignatureField>,
    /// Whether the document has fillable form fields (detected at open).
    has_form_fields: bool,
    /// Whether files are attached to the document (detected at open).
    has_attachments: bool,
    /// Links per page, read from the engine the first time a page is
    /// hovered or clicked and kept (the pointer asks on every move).
    links: std::cell::RefCell<std::collections::HashMap<usize, std::rc::Rc<Vec<pdf_core::PdfLink>>>>,
    /// What is being shown, when that is not the file itself.
    edited: Option<EditedCopy>,
}

/// A copy of the file with the pending text edits made, by the same code that
/// saves them: what is on screen is what the saved file will have.
struct EditedCopy {
    copy: pdf_write::Scratch,
    edits: Vec<pdf_core::TextEdit>,
}

/// What a document allows, being protected like that: some things only qpdf tells.
fn allowed_by(pdf: &PopplerDocument, protection: Option<pdf_write::Protection>) -> pdf_core::Allowed {
    let mut allowed = pdf.allowed();
    if let Some(protection) = protection {
        if protection.owner {
            allowed = pdf_core::Allowed::EVERYTHING;
        } else if protection.four_permissions {
            allowed.pages = allowed.change;
            allowed.fill_forms = allowed.comment;
        }
    }
    allowed
}

/// What the file allows, `None` if it can't be read without a password.
pub fn allowed_in(path: &Path) -> Option<pdf_core::Allowed> {
    let protection = pdf_write::protection(path, None).ok()?;
    if protection.is_none() {
        return Some(pdf_core::Allowed::EVERYTHING);
    }
    Some(allowed_by(&PopplerDocument::open(path).ok()?, protection))
}

impl Document {
    /// Opens `path` with the Poppler engine. A cheap `%PDF-` magic check runs
    /// first so obvious non-PDFs get a clearer error than the engine's.
    pub fn open(path: &Path) -> Result<Self, AppError> {
        looks_like_pdf(path)?;
        Self::from_poppler(path, PopplerDocument::open(path)?, None)
    }

    /// Opens an encrypted document with `password`; a wrong password yields
    /// [`pdf_core::PdfError::PasswordRequired`] again (the caller re-prompts).
    pub fn open_with_password(path: &Path, password: &str) -> Result<Self, AppError> {
        looks_like_pdf(path)?;
        Self::from_poppler(
            path,
            PopplerDocument::open_with_password(path, password)?,
            Some(password.to_owned()),
        )
    }

    /// The password the document was opened with (encrypted sources only).
    pub fn password(&self) -> Option<&str> {
        self.password.as_deref()
    }

    /// How the file is protected, with a password to open it or only with limits
    /// on what may be done with it. `None` if it is not.
    pub fn protection(&self) -> Option<pdf_write::Protection> {
        self.protection
    }

    /// What the document allows now.
    pub fn allowed(&self) -> pdf_core::Allowed {
        if self.unlocked { pdf_core::Allowed::EVERYTHING } else { self.allowed }
    }

    /// Whether the permissions password was given after opening it.
    pub fn is_unlocked(&self) -> bool {
        self.unlocked
    }

    /// Lifts the limits, for a new version of a document that was unlocked.
    pub fn keep_unlocked(&mut self) {
        self.unlocked = true;
    }

    /// Lifts the limits if `password` is the one of the permissions, and says
    /// whether it is. The document stays as it is on screen.
    pub fn unlock(&mut self, password: &str) -> Result<bool, AppError> {
        let opened = match PopplerDocument::open_with_password(&self.path, password) {
            Ok(opened) => opened,
            Err(pdf_core::PdfError::PasswordRequired) => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        // The one to open is no use here, and only qpdf always tells them apart.
        self.unlocked = match pdf_write::protection(&self.path, Some(password)) {
            Ok(protection) => protection.is_none_or(|protection| protection.owner),
            Err(error) => {
                eprintln!("could not tell which password it is: {error}");
                pdf_core::Allowed { print_sharp: true, ..opened.allowed() } == pdf_core::Allowed::EVERYTHING
                    && self.allowed != pdf_core::Allowed { print_sharp: false, ..pdf_core::Allowed::EVERYTHING }
            }
        };
        Ok(self.unlocked)
    }

    /// Caches everything the app reads repeatedly (sizes, outline, image-only
    /// flags) from a freshly opened Poppler document.
    fn from_poppler(
        path: &Path,
        pdf: PopplerDocument,
        password: Option<String>,
    ) -> Result<Self, AppError> {
        let page_sizes = (0..pdf.page_count())
            .map(|index| pdf.page_size(index))
            .collect::<Result<Vec<_>, _>>()?;
        let outline = pdf.outline();
        let image_only = (0..pdf.page_count())
            .map(|index| pdf.is_image_only(index))
            .collect::<Result<Vec<_>, _>>()?;
        use pdf_core::SignatureStatus as Status;
        let mut signatures = pdf.signatures();
        if !signatures.is_empty() {
            let coverage = pdf_write::signature_coverage(path, password.as_deref())
                .inspect_err(|error| eprintln!("could not read what the signatures cover: {error}"))
                .unwrap_or_default();
            for signature in &mut signatures {
                let known = signature.field_name.as_ref().and_then(|name| coverage.get(name));
                signature.coverage = known.copied().unwrap_or(pdf_core::SignatureCoverage::Unknown);
                // The engine only says that it could not check it.
                if signature.coverage == pdf_core::SignatureCoverage::Mismatch
                    && !matches!(signature.signature_status, Status::Valid | Status::DigestMismatch | Status::NotFound)
                {
                    signature.signature_status = Status::Invalid;
                }
            }
        }
        let has_form_fields = pdf.has_form_fields();
        let has_attachments = pdf.has_attachments();
        let protection = pdf_write::protection(path, password.as_deref()).unwrap_or_else(|error| {
            eprintln!("could not read how the document is protected: {error}");
            Some(pdf_write::Protection { weak: false, four_permissions: false, owner: false })
        });
        let allowed = allowed_by(&pdf, protection);
        Ok(Self {
            path: path.to_path_buf(),
            pdf: Box::new(pdf),
            page_sizes,
            outline,
            image_only,
            password,
            protection,
            allowed,
            unlocked: false,
            signatures,
            has_form_fields,
            has_attachments,
            links: std::cell::RefCell::new(std::collections::HashMap::new()),
            edited: None,
        })
    }

    /// Shows the file with `edits` made to its text. Nothing else about the
    /// document changes: its path, its password and its signatures are those of
    /// the file. Returns whether there was anything to do; if so, form values
    /// and hidden annotations have to be set again. On failure it shows what it
    /// showed before.
    pub fn show_text_edits(&mut self, edits: Vec<pdf_core::TextEdit>) -> Result<bool, AppError> {
        if edits == self.shown_text_edits() {
            return Ok(false);
        }
        let (pdf, edited) = if edits.is_empty() {
            let pdf = match &self.password {
                Some(password) => PopplerDocument::open_with_password(&self.path, password)?,
                None => PopplerDocument::open(&self.path)?,
            };
            (pdf, None)
        } else {
            let changes = pdf_write::Edits {
                text_edits: edits.clone(),
                source_password: self.password.clone(),
                ..Default::default()
            };
            let copy = pdf_write::scratch_with_edits(&self.path, &changes)?;
            (PopplerDocument::open(copy.path())?, Some(EditedCopy { copy, edits }))
        };
        self.pdf = Box::new(pdf);
        self.edited = edited;
        self.links.borrow_mut().clear();
        Ok(true)
    }

    /// The text edits that are on screen.
    pub fn shown_text_edits(&self) -> &[pdf_core::TextEdit] {
        self.edited.as_ref().map_or(&[], |edited| &edited.edits)
    }

    /// The file that is on screen, and its password: the document or a copy with
    /// its text edits. For reading only; what is written starts from
    /// [`Self::path`].
    pub fn shown_file(&self) -> (PathBuf, Option<&str>) {
        match &self.edited {
            Some(edited) => (edited.copy.path().to_path_buf(), None),
            None => (self.path.clone(), self.password()),
        }
    }

    /// The links on original page `page`; empty when the engine cannot
    /// read them. Cached after the first call for a page.
    pub fn links(&self, page: usize) -> std::rc::Rc<Vec<pdf_core::PdfLink>> {
        if let Some(cached) = self.links.borrow().get(&page) {
            return cached.clone();
        }
        let links = std::rc::Rc::new(self.pdf.links(page).unwrap_or_default());
        self.links.borrow_mut().insert(page, links.clone());
        links
    }

    /// Whether the document has fillable interactive form fields.
    pub fn has_form_fields(&self) -> bool {
        self.has_form_fields
    }

    /// Whether files are attached to the document, and not to one of its pages.
    pub fn has_attachments(&self) -> bool {
        self.has_attachments
    }

    /// Sets a field's value in the rendering engine so a re-render shows it
    /// (live preview). Returns whether a field matched.
    pub fn set_form_field(&self, name: &str, value: &pdf_core::FormValue) -> bool {
        self.pdf.set_form_field(name, value)
    }

    /// Hides or shows an annotation in the rendering engine (the live
    /// preview of a pending deletion). Returns whether one matched.
    pub fn set_annotation_hidden(&self, annotation: &pdf_core::PdfAnnotation, hidden: bool) -> bool {
        self.pdf.set_annotation_hidden(annotation, hidden)
    }

    pub fn page_count(&self) -> usize {
        self.page_sizes.len()
    }

    /// Validated digital signatures found in the document (empty if none).
    pub fn signatures(&self) -> &[pdf_core::SignatureField] {
        &self.signatures
    }

    /// Size of page `index` in PDF points, before scaling.
    pub fn page_size(&self, index: usize) -> Result<(f64, f64), AppError> {
        self.page_sizes
            .get(index)
            .copied()
            .ok_or(AppError::Pdf(pdf_core::PdfError::PageOutOfBounds(index)))
    }

    /// All page sizes in points, in page order.
    pub fn page_sizes(&self) -> &[(f64, f64)] {
        &self.page_sizes
    }

    /// Rasterizes page `index` (0-based) at `scale`, rotated by `rotation`.
    pub fn render_page(
        &self,
        index: usize,
        scale: f64,
        rotation: Rotation,
    ) -> Result<RenderedPage, AppError> {
        Ok(self.pdf.render_page(index, scale, rotation)?)
    }

    /// Whether there is a digital signature that writing the file anew would
    /// spoil: one that was not already.
    pub fn has_signatures_to_lose(&self) -> bool {
        use pdf_core::SignatureStatus as Status;
        self.signatures.iter().any(|signature| {
            !matches!(signature.signature_status, Status::NotFound | Status::Invalid | Status::DigestMismatch)
        })
    }

    /// The picture drawn at `rect` on page `index`, at its stored
    /// resolution (for saving it to disk).
    pub fn extract_image(&self, index: usize, rect: PageRect) -> Result<RenderedPage, AppError> {
        Ok(self.pdf.extract_image(index, rect)?)
    }

    /// Case-insensitive occurrences of `query` on page `index`.
    pub fn find_text(
        &self,
        index: usize,
        query: &str,
        options: pdf_core::SearchOptions,
    ) -> Result<Vec<PageRect>, AppError> {
        Ok(self.pdf.find_text_with(index, query, options)?)
    }

    /// Text + covering rectangles of a glyph selection between two points.
    pub fn select_text(
        &self,
        index: usize,
        start: (f64, f64),
        end: (f64, f64),
    ) -> Result<(String, Vec<PageRect>), AppError> {
        Ok(self.pdf.select_text(index, start, end)?)
    }

    /// The document outline (flat pre-order list; empty when there is none).
    pub fn outline(&self) -> &[OutlineEntry] {
        &self.outline
    }

    /// Whether page `index` is an OCR candidate: a raster image with no
    /// text layer (`false` out of bounds).
    pub fn is_image_only(&self, index: usize) -> bool {
        self.image_only.get(index).copied().unwrap_or(false)
    }

    /// How many pages of the document are OCR candidates.
    pub fn image_only_count(&self) -> usize {
        self.image_only.iter().filter(|&&flag| flag).count()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// File name for window titles; falls back for pathological paths.
    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled".to_owned())
    }
}

/// Verifies `path` is readable and carries the `%PDF-` magic within the first
/// [`HEADER_SEARCH_WINDOW`] bytes.
fn looks_like_pdf(path: &Path) -> Result<(), AppError> {
    let io_error = |source| AppError::Io {
        path: path.to_path_buf(),
        source,
    };

    let file = File::open(path).map_err(io_error)?;
    let mut head = Vec::with_capacity(HEADER_SEARCH_WINDOW as usize);
    file.take(HEADER_SEARCH_WINDOW)
        .read_to_end(&mut head)
        .map_err(io_error)?;

    if head.windows(PDF_MAGIC.len()).any(|w| w == PDF_MAGIC) {
        Ok(())
    } else {
        Err(AppError::NotAPdf {
            path: path.to_path_buf(),
        })
    }
}

/// Where to scroll so that something covering the top of the view does not
/// cover what lies at `top`: the new scroll position, and how much lower the
/// pages must lie when the document cannot scroll that far up.
pub fn clear_of_cover(scroll: f64, top: f64, cover_bottom: f64) -> (f64, f64) {
    let hidden = (cover_bottom - (top - scroll)).max(0.0);
    let up = hidden.min(scroll.max(0.0));
    (scroll - up, hidden - up)
}

/// Where "Replace text" goes in the window, and how far down the pages must move,
/// so that it does not cover the line it is about.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClearPlace {
    pub at_top: bool,
    pub down: f64,
}

/// `line` is where the line starts and ends, and `pages` where the pages show, all
/// from the top of a window of `height`. The dialog, as tall as `dialog`, is at the
/// top now if `at_top`: it only changes sides if it has to.
pub fn clear_place(line: (f64, f64), pages: (f64, f64), height: f64, dialog: f64, at_top: bool) -> ClearPlace {
    /// Between the dialog and the edge of the window, as in `Dialog`.
    const EDGE: f64 = 20.0;
    /// Between the dialog and the line.
    const GAP: f64 = 12.0;
    let below = (EDGE + dialog + GAP).max(pages.0);
    let above = height - EDGE - dialog - GAP;
    let clear = |at_top: bool| if at_top { line.0 >= below } else { line.1 <= above };
    if let Some(at_top) = [at_top, !at_top].into_iter().find(|&at_top| clear(at_top)) {
        return ClearPlace { at_top, down: 0.0 };
    }
    // There is more room under it, where the pages reach the edge; and they can
    // always be lowered, but not raised.
    let lowest = (pages.1 - (line.1 - line.0) - GAP).max(below);
    ClearPlace { at_top: true, down: line.0.clamp(below, lowest) - line.0 }
}

/// Which file a path leads to. One in memory has the number of an open file for a
/// name, which another test may get as soon as it is closed.
#[cfg(all(test, unix))]
pub(crate) fn file_identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|file| (file.dev(), file.ino()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const ORGANIZER_CELL_WIDTH: f64 = 180.0;

    fn temp_file(name: &str, contents: &[u8]) -> PathBuf {
        let path = std::env::temp_dir().join(format!("openpdfreader-test-{name}"));
        let mut file = File::create(&path).unwrap();
        file.write_all(contents).unwrap();
        path
    }

    fn corpus_minimal() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/minimal.pdf")
    }

    /// Organizer selection as an ascending Vec, for assertions.
    fn selected(state: &AppState) -> Vec<usize> {
        state.organizer_selection().iter().copied().collect()
    }

    #[test]
    fn what_covers_the_top_leaves_the_match_in_sight() {
        // Low enough already.
        assert_eq!(clear_of_cover(300.0, 500.0, 60.0), (300.0, 0.0));
        // Scrolling up is enough.
        assert_eq!(clear_of_cover(300.0, 320.0, 60.0), (260.0, 0.0));
        // The top of the document: the pages move down for the rest.
        assert_eq!(clear_of_cover(0.0, 25.0, 60.0), (0.0, 35.0));
        assert_eq!(clear_of_cover(10.0, 25.0, 60.0), (0.0, 35.0));
    }

    #[test]
    fn the_dialog_never_covers_the_line_it_is_about() {
        // A window of 480, with the pages from 116 on.
        for dialog in [250.0, 330.0, 400.0] {
            for top in 116..460 {
                let line = (f64::from(top), f64::from(top) + 14.0);
                for at_top in [true, false] {
                    let place = clear_place(line, (116.0, 480.0), 480.0, dialog, at_top);
                    let (from, to) = if place.at_top { (20.0, 20.0 + dialog) } else { (460.0 - dialog, 460.0) };
                    let line = (line.0 + place.down, line.1 + place.down);
                    assert!(line.1 <= from || line.0 >= to, "{line:?} under {from}..{to}");
                    assert!(line.0 >= 116.0 && line.1 <= 480.0, "{line:?} out of sight");
                }
            }
        }
        // It stays where it is, and so does the page, if that will do.
        let place = clear_place((700.0, 715.0), (116.0, 950.0), 950.0, 300.0, true);
        assert_eq!(place, ClearPlace { at_top: true, down: 0.0 });
        assert!(!clear_place((200.0, 215.0), (116.0, 950.0), 950.0, 300.0, true).at_top);
    }

    #[test]
    fn a_small_movement_with_the_text_tool_is_a_click() {
        assert!(is_text_box_click((50.0, 50.0), (50.0, 50.0)));
        assert!(is_text_box_click((50.0, 50.0), (200.0, 52.0)));
        assert!(!is_text_box_click((50.0, 50.0), (20.0, 90.0)));
    }

    #[test]
    fn a_protected_document_shows_its_text_edits_and_goes_back() {
        if std::process::Command::new("qpdf").arg("--version").output().is_err() {
            eprintln!("skipping: qpdf is not installed");
            return;
        }
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/encrypted.pdf");
        let mut document = Document::open_with_password(&path, "secret").unwrap();
        let edit = pdf_core::TextEdit {
            original: "Hello".to_owned(),
            replacement: "Goodbye".to_owned(),
            ..Default::default()
        };
        let review = pdf_write::review_text_edit(&path, Some("secret"), &[], &edit);
        assert_eq!(review.verdict, pdf_write::TextEditability::Ok);
        let found = |document: &Document, text: &str| {
            document.find_text(0, text, Default::default()).unwrap().len()
        };
        let hellos = found(&document, "Hello");
        assert!(document.show_text_edits(vec![edit]).unwrap());
        assert_eq!((found(&document, "Goodbye"), found(&document, "Hello")), (1, hellos - 1));
        // Nobody else can read the copy, and it is still the same document.
        let (copy, password) = document.shown_file();
        assert!(password.is_none() && document.password() == Some("secret") && document.path() == path);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let folder = std::fs::metadata(copy.parent().unwrap()).unwrap();
            assert_eq!(folder.permissions().mode() & 0o077, 0);
        }
        #[cfg(unix)]
        let identity = file_identity(&copy);
        assert!(document.show_text_edits(Vec::new()).unwrap());
        assert_eq!(found(&document, "Hello"), hellos);
        #[cfg(unix)]
        assert!(identity.is_some() && file_identity(&copy) != identity);
    }

    #[test]
    fn accepts_pdf_magic_at_start() {
        let path = temp_file("magic-at-start.pdf", b"%PDF-1.7\n");
        assert!(looks_like_pdf(&path).is_ok());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn accepts_pdf_magic_after_junk_prefix() {
        let mut contents = vec![b'x'; 500];
        contents.extend_from_slice(b"%PDF-1.4\n");
        let path = temp_file("magic-offset.pdf", &contents);
        assert!(looks_like_pdf(&path).is_ok());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_file_without_pdf_magic() {
        let path = temp_file("not-a-pdf.pdf", b"just some text");
        assert!(matches!(
            looks_like_pdf(&path),
            Err(AppError::NotAPdf { .. })
        ));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_magic_beyond_search_window() {
        let mut contents = vec![b' '; HEADER_SEARCH_WINDOW as usize];
        contents.extend_from_slice(b"%PDF-1.4\n");
        let path = temp_file("magic-too-deep.pdf", &contents);
        assert!(matches!(
            looks_like_pdf(&path),
            Err(AppError::NotAPdf { .. })
        ));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn reports_io_error_for_missing_file() {
        let path = std::env::temp_dir().join("openpdfreader-test-does-not-exist.pdf");
        assert!(matches!(Document::open(&path), Err(AppError::Io { .. })));
    }

    #[test]
    fn opens_and_renders_corpus_document() {
        let document = Document::open(&corpus_minimal()).unwrap();
        assert_eq!(document.file_name(), "minimal.pdf");
        assert_eq!(document.page_count(), 1);

        let page = document.render_page(0, 1.0, Rotation::R0).unwrap();
        assert_eq!((page.width, page.height), (200, 100));
    }

    #[test]
    fn encrypted_document_needs_the_password_through_the_app_wrapper() {
        let encrypted =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/encrypted.pdf");
        // Plain open reports the recoverable password case…
        assert!(matches!(
            Document::open(&encrypted),
            Err(AppError::Pdf(pdf_core::PdfError::PasswordRequired))
        ));
        // …a wrong password too…
        assert!(matches!(
            Document::open_with_password(&encrypted, "nope"),
            Err(AppError::Pdf(pdf_core::PdfError::PasswordRequired))
        ));
        // …and the right one opens it (encrypted.pdf is text.pdf).
        let document = Document::open_with_password(&encrypted, "secret").unwrap();
        assert_eq!(document.page_count(), 2);
    }

    #[test]
    fn password_pending_path_is_stored_and_cleared() {
        let mut state = AppState::default();
        assert!(state.password_pending().is_none());
        let path = PathBuf::from("/tmp/openpdfreader-secret.pdf");
        state.set_password_pending(Some(path.clone()));
        assert_eq!(state.password_pending(), Some(path.as_path()));
        state.set_password_pending(None);
        assert!(state.password_pending().is_none());
    }

    #[test]
    fn caches_outline_at_open() {
        // Extraction details are pinned in pdf-render's tests; here only the
        // wrapper's caching and the no-outline case matter.
        let with_outline = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus/outline.pdf");
        let document = Document::open(&with_outline).unwrap();
        assert_eq!(document.outline().len(), 3);
        assert_eq!(document.outline()[2].depth, 1);
        assert_eq!(document.outline()[2].page, Some(2));

        assert!(Document::open(&corpus_minimal())
            .unwrap()
            .outline()
            .is_empty());
    }

    fn corpus_three_pages() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/three-pages.pdf")
    }

    #[test]
    fn highlighting_consumes_the_selection_and_document_change_clears_pending() {
        let corpus_text =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/text.pdf");
        let mut state = AppState::default();
        assert!(!state.highlight_current_selection()); // nothing selected

        state.set_document(Document::open(&corpus_text).unwrap());
        state
            .update_selection(0, (0.0, 0.0), (200.0, 100.0))
            .unwrap();
        assert!(state.selection().is_some());

        assert!(state.highlight_current_selection());
        assert!(state.selection().is_none(), "selection is consumed");
        assert_eq!(state.pending_markups().len(), 1);
        assert_eq!(state.pending_markups()[0].page, 0);
        assert!(!state.pending_markups()[0].rects.is_empty());

        // Re-highlighting without a new selection does nothing.
        assert!(!state.highlight_current_selection());
        assert_eq!(state.pending_markups().len(), 1);

        // Pending highlights belong to the document they were made on.
        state.set_document(Document::open(&corpus_text).unwrap());
        assert!(state.pending_markups().is_empty());
    }

    #[test]
    fn bookmarks_toggle_on_current_page_and_hide_out_of_range_pages() {
        let mut state = AppState::default(); // in-memory bookmarks
        assert_eq!(state.toggle_current_bookmark(), None); // no document

        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        state.set_current_page(1);
        assert_eq!(state.toggle_current_bookmark(), Some(true));
        assert!(state.current_page_bookmarked());
        assert_eq!(state.document_bookmarks(), vec![1]);

        state.remove_bookmark(1);
        assert!(!state.current_page_bookmarked());
        assert!(state.document_bookmarks().is_empty());

        // A stale bookmark beyond the document's end (e.g. the file shrank
        // since it was saved) stays in storage but never reaches the view.
        let path = state.document().unwrap().path().to_path_buf();
        state.bookmarks.toggle(&path, 99).unwrap();
        assert!(state.document_bookmarks().is_empty());
    }

    #[test]
    fn navigation_walks_pages_and_clamps_at_both_ends() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        assert_eq!(state.current_page(), 0);

        // Can't go before the first page.
        assert!(!state.go_to_previous_page());
        assert_eq!(state.current_page(), 0);

        // Walk forward to the last page, then clamp.
        assert!(state.go_to_next_page());
        assert!(state.go_to_next_page());
        assert_eq!(state.current_page(), 2);
        assert!(!state.go_to_next_page());
        assert_eq!(state.current_page(), 2);

        // And back.
        assert!(state.go_to_previous_page());
        assert_eq!(state.current_page(), 1);
    }

    #[test]
    fn navigation_without_document_is_a_no_op() {
        let mut state = AppState::default();
        assert!(!state.go_to_next_page());
        assert!(!state.go_to_previous_page());
        assert_eq!(state.current_page(), 0);
    }

    /// minimal.pdf is 200x100pt, so fit scales are easy to compute by hand.
    fn state_with_minimal() -> AppState {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_minimal()).unwrap());
        state
    }

    #[test]
    fn fit_page_uses_the_tighter_dimension() {
        let state = state_with_minimal(); // default mode is FitPage
        // Width would allow 2.0, height only 1.0 → 1.0 wins.
        let scale = state.effective_scale((400.0, 100.0)).unwrap().unwrap();
        assert!((scale - 1.0).abs() < 1e-9);
    }

    #[test]
    fn fit_width_ignores_height() {
        let mut state = state_with_minimal();
        state.set_zoom_mode(ZoomMode::FitWidth);
        let scale = state.effective_scale((400.0, 100.0)).unwrap().unwrap();
        assert!((scale - 2.0).abs() < 1e-9);
    }

    #[test]
    fn manual_zoom_ignores_viewport_and_clamps() {
        let mut state = state_with_minimal();
        state.set_zoom_mode(ZoomMode::Manual(3.0));
        let scale = state.effective_scale((10.0, 10.0)).unwrap().unwrap();
        assert!((scale - 3.0).abs() < 1e-9);

        state.set_zoom_mode(ZoomMode::Manual(100.0));
        let scale = state.effective_scale((10.0, 10.0)).unwrap().unwrap();
        assert!((scale - MAX_ZOOM).abs() < 1e-9);
    }

    #[test]
    fn degenerate_viewport_clamps_to_min_zoom() {
        let mut state = state_with_minimal();
        let scale = state.effective_scale((0.0, 0.0)).unwrap().unwrap();
        assert!((scale - MIN_ZOOM).abs() < 1e-9);

        // What the window can draw is a limit too, whatever the zoom.
        state.set_longest_side(500.0);
        state.set_zoom_mode(ZoomMode::Manual(3.0));
        let scale = state.effective_scale((400.0, 100.0)).unwrap().unwrap();
        let sizes = &state.document().unwrap().page_sizes;
        let side = sizes.iter().map(|size| size.0.max(size.1)).fold(0.0, f64::max);
        assert!((scale * side - 500.0).abs() < 1e-9);
    }

    #[test]
    fn move_page_uses_insertion_semantics_in_both_directions() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        assert_eq!(state.page_order(), [0, 1, 2]);
        assert!(!state.pages_edited());

        // Forward: page 0 inserted before position 2 lands at position 1.
        state.move_page(0, 2);
        assert_eq!(state.page_order(), [1, 0, 2]);
        assert!(state.pages_edited());
        assert_eq!(state.order_position(0), Some(1));
        assert_eq!(state.order_position(1), Some(0));

        // Backward: last page to the front.
        state.move_page(2, 0);
        assert_eq!(state.page_order(), [2, 1, 0]);

        // To the very end (`to` == len), and the identity no-ops.
        state.move_page(0, 3);
        assert_eq!(state.page_order(), [1, 0, 2]);
        state.move_page(1, 1);
        state.move_page(1, 2); // inserting right after itself changes nothing
        assert_eq!(state.page_order(), [1, 0, 2]);

        // Out of range is a no-op.
        state.move_page(7, 0);
        state.move_page(0, 7);
        assert_eq!(state.page_order(), [1, 0, 2]);

        // A new document resets to identity.
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        assert_eq!(state.page_order(), [0, 1, 2]);
        assert!(!state.pages_edited());
    }

    #[test]
    fn grid_layout_wraps_rows_and_places_cells() {
        // Four equal pages, width for exactly two columns per row.
        let sizes = vec![(100.0, 100.0); 4];
        let slot = ORGANIZER_CELL_WIDTH + ORGANIZER_SPACING;
        let layout = GridLayout::compute(&sizes, ORGANIZER_CELL_WIDTH, ORGANIZER_SPACING + 2.0 * slot, 1.0);
        assert_eq!(layout.len(), 4);
        let cells = layout.cells();
        // Row-major: cells 0,1 on the first row; 2,3 on the second.
        assert_eq!(cells[0].x, ORGANIZER_SPACING);
        assert_eq!(cells[1].x, ORGANIZER_SPACING + slot);
        assert_eq!(cells[2].x, ORGANIZER_SPACING);
        assert!(cells[2].y > cells[0].y, "second row sits below the first");
        assert_eq!(cells[0].y, cells[1].y, "same row shares the top");
        assert!(layout.total_height() > cells[2].y);

        // A too-narrow area still yields at least one column.
        let single = GridLayout::compute(&sizes, ORGANIZER_CELL_WIDTH, 10.0, 1.0);
        assert_eq!(single.cells()[1].x, single.cells()[0].x);
        assert!(single.cells()[1].y > single.cells()[0].y);
    }

    #[test]
    fn grid_layout_insert_position_and_indicator() {
        let sizes = vec![(100.0, 100.0); 4];
        let slot = ORGANIZER_CELL_WIDTH + ORGANIZER_SPACING;
        let layout = GridLayout::compute(&sizes, ORGANIZER_CELL_WIDTH, ORGANIZER_SPACING + 2.0 * slot, 1.0);
        let cells = layout.cells();

        // Pointer over the left half of cell 0 → insert before it (0).
        assert_eq!(layout.insert_position(cells[0].x + 1.0, cells[0].y + 5.0), 0);
        // Over the right half of cell 0 → insert before cell 1 (1).
        assert_eq!(
            layout.insert_position(cells[0].x + ORGANIZER_CELL_WIDTH - 1.0, cells[0].y + 5.0),
            1
        );
        // Past the right edge of the first row → end of that row (2).
        assert_eq!(layout.insert_position(cells[1].x + slot, cells[1].y + 5.0), 2);
        // Below everything → the very end.
        assert_eq!(
            layout.insert_position(cells[0].x, layout.total_height() + 50.0),
            4
        );

        // The indicator for a valid gap sits just left of that cell.
        let (ix, _, ih) = layout.indicator(1, cells[1].x).unwrap();
        assert!(ix < cells[1].x && ix > cells[0].x + cells[0].width);
        assert_eq!(ih, cells[1].height);
        // The end indicator sits past the last cell.
        let (end_x, _, _) = layout.indicator(4, 0.0).unwrap();
        assert!(end_x > cells[3].x + cells[3].width);
    }

    #[test]
    fn the_drop_line_stays_in_the_row_of_the_pointer() {
        let sizes = vec![(100.0, 100.0); 4];
        let slot = ORGANIZER_CELL_WIDTH + ORGANIZER_SPACING;
        let layout = GridLayout::compute(&sizes, ORGANIZER_CELL_WIDTH, ORGANIZER_SPACING + 2.0 * slot, 1.0);
        let cells = layout.cells();
        // The same gap, seen from the end of the first row and from the
        // start of the second.
        let (x, y, _) = layout.indicator(2, cells[1].x + ORGANIZER_CELL_WIDTH).unwrap();
        assert!(x > cells[1].x && y == cells[1].y);
        let (x, y, _) = layout.indicator(2, cells[2].x).unwrap();
        assert!(x < cells[2].x && y == cells[2].y);
    }

    #[test]
    fn keys_walk_the_grid() {
        // Two columns, five pages: the last row has only one.
        let sizes = vec![(100.0, 100.0); 5];
        let slot = 130.0 + ORGANIZER_SPACING;
        let layout = GridLayout::compute(&sizes, 130.0, ORGANIZER_SPACING + 2.0 * slot, 1.0);
        assert_eq!(layout.step(0, GridStep::Right), 1);
        assert_eq!(layout.step(1, GridStep::Right), 2);
        assert_eq!(layout.step(0, GridStep::Left), 0);
        assert_eq!(layout.step(1, GridStep::Down), 3);
        assert_eq!(layout.step(3, GridStep::Down), 4);
        assert_eq!(layout.step(4, GridStep::Down), 4);
        assert_eq!(layout.step(4, GridStep::Up), 2);
        assert_eq!(layout.step(1, GridStep::Up), 1);
        assert_eq!(layout.step(2, GridStep::First), 0);
        assert_eq!(layout.step(2, GridStep::Last), 4);

        // Only as far as it takes.
        assert_eq!(layout.scroll_to_show(0, 0.0, 200.0), 0.0);
        let down = layout.scroll_to_show(4, 0.0, 200.0);
        assert_eq!(down, layout.total_height() - 200.0);
        assert_eq!(layout.scroll_to_show(0, down, 200.0), 0.0);
    }

    #[test]
    fn the_keyboard_selects_pages_in_the_organizer() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        // Moving alone selects nothing; a range starts where it was.
        state.move_organizer_cursor(1, false);
        assert!(selected(&state).is_empty());
        state.move_organizer_cursor(2, true);
        assert_eq!(selected(&state), [1, 2]);
        assert_eq!(state.organizer_cursor(), 2);
        state.move_organizer_cursor(0, true);
        assert_eq!(selected(&state), [0, 1]);
    }

    #[test]
    fn move_to_puts_the_first_page_where_asked() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        state.organizer_click(0, false, false);
        assert!(state.move_selection_to(1));
        assert_eq!(state.page_order(), [1, 0, 2]);
        assert_eq!(selected(&state), [1]);
        // Two pages apart become one block.
        state.organizer_click(0, false, false);
        state.organizer_click(2, true, false);
        assert!(state.move_selection_to(1));
        assert_eq!(state.page_order(), [0, 1, 2]);
        assert_eq!(selected(&state), [1, 2]);
        // Already there: nothing to undo.
        let serial = state.edit_serial();
        assert!(!state.move_selection_to(1));
        assert!(!state.can_move_pages(&[1], 2));
        assert_eq!(state.edit_serial(), serial);
    }

    #[test]
    fn organizer_click_plain_ctrl_and_shift_selection() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());

        // Plain click selects one, replacing any previous selection.
        state.organizer_click(1, false, false);
        assert_eq!(selected(&state), [1]);
        state.organizer_click(2, false, false);
        assert_eq!(selected(&state), [2]);

        // Ctrl toggles individual cells and moves the anchor to each.
        state.organizer_click(0, true, false);
        assert_eq!(selected(&state), [0, 2]);
        state.organizer_click(2, true, false);
        assert_eq!(selected(&state), [0]);

        // Shift extends from the last anchor (the ctrl-click at 2) to 0.
        state.organizer_click(0, false, true);
        assert_eq!(selected(&state), [0, 1, 2]);

        // Ctrl+Shift extends without clearing the existing selection.
        state.organizer_click(1, false, false); // anchor = 1
        state.organizer_click(0, true, false); // {0, 1}, anchor = 0
        state.organizer_click(2, true, true); // extend 0..=2 onto {0,1}
        assert_eq!(selected(&state), [0, 1, 2]);

        // Plain click collapses back to one.
        state.organizer_click(1, false, false);
        assert_eq!(selected(&state), [1]);

        // Select-all and clear.
        state.organizer_select_all();
        assert_eq!(selected(&state), [0, 1, 2]);
        state.clear_organizer_selection();
        assert!(state.organizer_selection().is_empty());
    }

    #[test]
    fn move_pages_moves_the_block_and_reselects_it() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());

        // Move pages at positions 0 and 1 to the end.
        state.move_pages(&[0, 1], 3);
        assert_eq!(state.page_order(), [2, 0, 1]);
        // The moved block is the new selection at its landing positions.
        assert_eq!(selected(&state), [1, 2]);

        // Non-contiguous block collapses together before the target.
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        state.move_pages(&[0, 2], 1);
        // 0 and 2 pulled out, reinserted before original page 1.
        assert_eq!(state.page_order(), [0, 2, 1]);
        assert_eq!(selected(&state), [0, 1]);

        // Empty / out-of-range positions are a no-op.
        state.move_pages(&[], 0);
        assert_eq!(state.page_order(), [0, 2, 1]);
    }

    #[test]
    fn delete_selected_pages_drops_the_selection_but_never_all() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());

        state.organizer_click(0, false, false);
        state.organizer_click(2, true, false); // {0, 2}
        assert_eq!(state.delete_selected_pages(), 2);
        assert_eq!(state.page_order(), [1]);
        // Selection cleared after a page-set change.
        assert!(state.organizer_selection().is_empty());

        // Selecting every page refuses to delete (a PDF needs one page).
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        state.organizer_select_all();
        assert_eq!(state.delete_selected_pages(), 0);
        assert_eq!(state.page_order(), [0, 1, 2]);

        // Nothing selected deletes nothing.
        state.clear_organizer_selection();
        assert_eq!(state.delete_selected_pages(), 0);
    }

    #[test]
    fn reordered_view_maps_display_positions_to_original_pages() {
        // three-pages.pdf: (200x100), (300x150), (400x200) points.
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        state.move_page(0, 3); // order [1, 2, 0]

        assert_eq!(state.original_page(0), 1);
        assert_eq!(state.original_page(2), 0);
        assert_eq!(state.order_position(0), Some(2));
        assert_eq!(
            state.display_page_sizes(),
            vec![(300.0, 150.0), (400.0, 200.0), (200.0, 100.0)]
        );

        // Fit scales follow the page *displayed* at the current position.
        state.set_current_page(2); // shows original page 0 (200pt wide)
        state.set_zoom_mode(ZoomMode::FitWidth);
        let scale = state.effective_scale((400.0, 1000.0)).unwrap().unwrap();
        assert!((scale - 2.0).abs() < 1e-9, "400 / 200 = 2");
    }

    #[test]
    fn bookmarks_stay_on_their_page_across_reorders() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        state.move_page(0, 3); // order [1, 2, 0]

        // Bookmarking position 2 stores the original page behind it (0).
        state.set_current_page(2);
        assert_eq!(state.toggle_current_bookmark(), Some(true));
        assert_eq!(state.document_bookmarks(), vec![2], "shown as a position");

        // Moving that page to the front moves the bookmark row with it.
        state.move_page(2, 0); // back to identity
        assert_eq!(state.document_bookmarks(), vec![0]);
        state.set_current_page(0);
        assert!(state.current_page_bookmarked());
    }

    #[test]
    fn search_walks_display_order_and_resyncs_after_reorder() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_text()).unwrap());

        // Reordered before searching: hits come back in display order.
        state.move_page(0, 2); // order [1, 0]
        assert_eq!(state.run_search("world").unwrap(), 2);
        let pages: Vec<usize> = state.search_hits().iter().map(|hit| hit.page).collect();
        assert_eq!(pages, [1, 0], "display order, original page indices");

        // Reordering with an active search re-sorts the walk and keeps the
        // current hit pointing at the same match.
        assert_eq!(state.go_to_next_hit(), Some(1)); // now on the page-0 hit
        state.move_page(0, 2); // back to identity
        state.resync_search_order();
        let pages: Vec<usize> = state.search_hits().iter().map(|hit| hit.page).collect();
        assert_eq!(pages, [0, 1]);
        assert_eq!(state.current_hit_index(), Some(0), "same match, new index");
    }

    #[test]
    fn delete_page_edits_the_pending_view_and_reset_restores_it() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        state.set_current_page(2);

        // Deleting before the current page keeps the same page in view.
        assert!(state.delete_page(0));
        assert_eq!(state.page_order(), [1, 2]);
        assert!(state.pages_edited());
        assert!(state.pages_deleted());
        assert_eq!(state.current_page(), 1, "still showing original page 2");
        assert_eq!(state.order_position(0), None, "deleted page has no slot");

        // Deleting the shown last position clamps the current page.
        assert!(state.delete_page(1));
        assert_eq!(state.page_order(), [1]);
        assert_eq!(state.current_page(), 0);

        // The last remaining page cannot be deleted; bad positions no-op.
        assert!(!state.delete_page(0));
        assert!(!state.delete_page(9));

        // Reset brings the document's own page set back.
        state.reset_page_edits();
        assert_eq!(state.page_order(), [0, 1, 2]);
        assert!(!state.pages_edited());
        assert_eq!(state.current_page(), 1, "keeps showing the viewed page");
    }

    #[test]
    fn delete_page_drops_dependent_pending_state() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_text()).unwrap());

        // A selection + pending highlight + search hits on page 0.
        state
            .update_selection(0, (0.0, 0.0), (200.0, 100.0))
            .unwrap();
        assert!(state.highlight_current_selection());
        state
            .update_selection(0, (0.0, 0.0), (200.0, 100.0))
            .unwrap();
        assert_eq!(state.run_search("world").unwrap(), 2);

        assert!(state.delete_page(0));
        assert!(state.pending_markups().is_empty());
        assert!(state.selection().is_none());
        let pages: Vec<usize> = state.search_hits().iter().map(|hit| hit.page).collect();
        assert_eq!(pages, [1], "only the surviving page's hit remains");

        // Deleting the page with the last hits drops the search whole —
        // covered via reset + a fresh search confined to one page.
        state.reset_page_edits();
        assert_eq!(state.run_search("peace").unwrap(), 1); // page 1 only
        assert!(state.delete_page(1));
        assert!(state.search_hits().is_empty());
        assert_eq!(state.current_hit_index(), None);
    }

    #[test]
    fn ocr_text_stages_per_page_and_follows_page_lifecycle() {
        fn layer(page: usize, text: &str) -> PageText {
            PageText {
                page,
                words: vec![pdf_core::OcrWord {
                    text: text.to_owned(),
                    rect: PageRect { x: 0.0, y: 0.0, width: 10.0, height: 5.0 },
                }],
            }
        }

        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());

        state.add_ocr_text(layer(0, "first"));
        state.add_ocr_text(layer(1, "second"));
        assert!(state.has_ocr_text_for(0));
        assert_eq!(state.pending_ocr_text().len(), 2);

        // Re-running OCR on a page replaces its layer, not duplicates it.
        state.add_ocr_text(layer(0, "better"));
        assert_eq!(state.pending_ocr_text().len(), 2);
        assert_eq!(
            state
                .pending_ocr_text()
                .iter()
                .find(|layer| layer.page == 0)
                .unwrap()
                .words[0]
                .text,
            "better"
        );

        // Deleting a page drops its staged layer with it.
        state.delete_page(0);
        assert!(!state.has_ocr_text_for(0));
        assert_eq!(state.pending_ocr_text().len(), 1);

        // A new document clears the staging area.
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        assert!(state.pending_ocr_text().is_empty());
    }

    #[test]
    fn has_unsaved_edits_tracks_every_pending_edit_kind() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        assert!(!state.has_unsaved_edits(), "a freshly opened doc is clean");

        // Rotation marks it dirty; a new document clears everything.
        state.rotate_pages(&[0], true);
        assert!(state.has_unsaved_edits());
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        assert!(!state.has_unsaved_edits());

        // A page reorder is an unsaved edit too.
        state.move_page(0, 2);
        assert!(state.has_unsaved_edits());

        // …and so is a filled form field.
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        state.set_form_fields(vec![pdf_core::FormField {
            name: "f".to_owned(),
            label: "f".to_owned(),
            kind: pdf_core::FormFieldKind::Text {
                value: "a".to_owned(),
                multiline: false,
            },
            page: 0,
            rect: PageRect { x: 0.0, y: 0.0, width: 10.0, height: 10.0 },
        }]);
        assert!(!state.has_unsaved_edits(), "seeding fields is not an edit");
        state.set_form_value("f", pdf_core::FormValue::Text("b".to_owned()));
        assert!(state.has_unsaved_edits());

        // …and so is a staged image swap.
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        assert!(!state.has_unsaved_edits());
        state.add_image_edit(pdf_core::ImageEdit {
            id: pdf_core::ImageId { number: 7, generation: 0 },
            replacement: PathBuf::from("/tmp/new.png"),
        });
        assert!(state.has_unsaved_edits());
        assert_eq!(state.image_edits().len(), 1);
        // Re-picking the same picture replaces its pending swap.
        state.add_image_edit(pdf_core::ImageEdit {
            id: pdf_core::ImageId { number: 7, generation: 0 },
            replacement: PathBuf::from("/tmp/other.png"),
        });
        assert_eq!(state.image_edits().len(), 1);
        assert!(state.undo());

        // …and so is a pending text-run replacement.
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        assert!(!state.has_unsaved_edits());
        state.add_text_edit(TextEdit {
            page: 0,
            original: "Hello".to_owned(),
            replacement: "Bye".to_owned(),
            ..TextEdit::default()
        }, None);
        assert!(state.has_unsaved_edits());
        assert_eq!(state.pending_text_edits().len(), 1);
        // Deleting the edited page drops the edit with it.
        state.delete_page(0);
        assert!(state.pending_text_edits().is_empty());
    }

    #[test]
    fn rotation_steps_in_quarter_turns_and_resets_on_document_change() {
        let mut state = state_with_minimal();
        assert_eq!(state.page_rotation(0), Rotation::R0);
        assert!(!state.any_page_rotated());

        state.rotate_pages(&[0], true);
        assert_eq!(state.page_rotation(0), Rotation::R90);
        assert!(state.any_page_rotated());
        state.rotate_pages(&[0], false);
        state.rotate_pages(&[0], false);
        assert_eq!(state.page_rotation(0), Rotation::R270);

        // A new document always opens unrotated (a saved rotation is baked
        // into the file and shows up natively instead).
        state.set_document(Document::open(&corpus_minimal()).unwrap());
        assert_eq!(state.page_rotation(0), Rotation::R0);
        assert!(!state.any_page_rotated());
    }

    #[test]
    fn per_page_rotation_is_independent_and_reported_as_edits() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());

        // Rotate page 0 clockwise and page 2 counter-clockwise; page 1 stays.
        state.rotate_pages(&[0], true);
        state.rotate_pages(&[2], false);
        assert_eq!(state.page_rotation(0), Rotation::R90);
        assert_eq!(state.page_rotation(1), Rotation::R0);
        assert_eq!(state.page_rotation(2), Rotation::R270);

        // Edits carry only the rotated pages, keyed by original index.
        let edits = state.page_rotations_edit();
        assert_eq!(edits.len(), 2);
        assert_eq!(edits[0], pdf_core::PageRotation { page: 0, rotation: Rotation::R90 });
        assert_eq!(edits[1], pdf_core::PageRotation { page: 2, rotation: Rotation::R270 });

        // A rotated page's display size swaps axes; others do not.
        // three-pages.pdf: (200x100), (300x150), (400x200).
        let sizes = state.rotated_page_sizes();
        assert_eq!(sizes[0], (100.0, 200.0));
        assert_eq!(sizes[1], (300.0, 150.0));
        assert_eq!(sizes[2], (200.0, 400.0));
    }

    #[test]
    fn rotated_page_sizes_swap_axes_and_drive_fit_scales() {
        let mut state = state_with_minimal(); // 200x100pt
        state.rotate_pages(&[0], true);
        assert_eq!(state.rotated_page_sizes(), vec![(100.0, 200.0)]);
        assert_eq!(state.rotated_page_size(0).unwrap(), (100.0, 200.0));

        // Fit width now works against the rotated width of 100pt.
        state.set_zoom_mode(ZoomMode::FitWidth);
        let scale = state.effective_scale((400.0, 1000.0)).unwrap().unwrap();
        assert!((scale - 4.0).abs() < 1e-9, "400 / 100 = 4");

        // A half turn restores the original fit.
        state.rotate_pages(&[0], true);
        let scale = state.effective_scale((400.0, 1000.0)).unwrap().unwrap();
        assert!((scale - 2.0).abs() < 1e-9, "400 / 200 = 2");
    }

    #[test]
    fn zooming_from_a_fit_mode_switches_to_manual() {
        let mut state = state_with_minimal();
        assert_eq!(state.zoom_mode(), ZoomMode::FitPage);

        state.zoom_in(1.0);
        assert_eq!(state.zoom_mode(), ZoomMode::Manual(ZOOM_STEP));

        state.zoom_out(ZOOM_STEP);
        assert_eq!(state.zoom_mode(), ZoomMode::Manual(1.0));
    }

    #[test]
    fn zoom_steps_clamp_at_both_limits() {
        let mut state = state_with_minimal();
        state.zoom_in(MAX_ZOOM);
        assert_eq!(state.zoom_mode(), ZoomMode::Manual(MAX_ZOOM));

        state.zoom_out(MIN_ZOOM);
        assert_eq!(state.zoom_mode(), ZoomMode::Manual(MIN_ZOOM));
    }

    /// Corpus sizes at scale 1.0 with spacing 10:
    /// page 0: y 10..110, page 1: y 120..270, page 2: y 280..480, total 490.
    fn three_page_layout() -> PageLayout {
        PageLayout::compute(
            &[(200.0, 100.0), (300.0, 150.0), (400.0, 200.0)],
            1.0,
            10.0,
            SpreadMode::Single,
            1.0,
        )
    }

    #[test]
    fn layout_stacks_pages_with_spacing() {
        let layout = three_page_layout();
        assert_eq!(layout.len(), 3);
        assert_eq!(layout.offset_of(0), 10.0);
        assert_eq!(layout.offset_of(1), 120.0);
        assert_eq!(layout.offset_of(2), 280.0);
        assert_eq!(layout.total_height(), 490.0);
    }

    #[test]
    fn layout_scale_multiplies_heights_not_spacing() {
        let layout = PageLayout::compute(
            &[(200.0, 100.0), (300.0, 150.0)],
            2.0,
            10.0,
            SpreadMode::Single,
            1.0,
        );
        assert_eq!(layout.offset_of(1), 10.0 + 200.0 + 10.0);
    }

    #[test]
    fn single_layout_centers_pages_in_the_content_block() {
        let layout = three_page_layout();
        // Widest page (400) + margins.
        assert_eq!(layout.content_width(), 420.0);
        // Page 0 (width 200) centered: x = (420 - 200) / 2.
        assert_eq!(layout.placement(0).x, 110.0);
        assert_eq!(layout.placement(2).x, 10.0);
    }

    /// Dual layout of the corpus sizes: row 0 = [page 0], row 1 = [1, 2].
    /// Row 1 width = 300 + 10 + 400 = 710 → content 730. Row 1 top = 120,
    /// height 200; page 1 (150 tall) centers to y = 145.
    fn dual_layout() -> PageLayout {
        PageLayout::compute(
            &[(200.0, 100.0), (300.0, 150.0), (400.0, 200.0)],
            1.0,
            10.0,
            SpreadMode::Dual,
            1.0,
        )
    }

    #[test]
    fn dual_layout_pairs_pages_after_a_lone_cover() {
        let layout = dual_layout();
        assert_eq!(layout.content_width(), 730.0);
        assert_eq!(layout.total_height(), 330.0);

        // Cover alone, centered.
        assert_eq!(layout.placement(0).x, 265.0);
        assert_eq!(layout.placement(0).y, 10.0);

        // Pages 1 and 2 share the second row, side by side.
        let left = layout.placement(1);
        let right = layout.placement(2);
        assert_eq!(left.x, 10.0);
        assert_eq!(right.x, 320.0);
        assert_eq!(right.y, 120.0);
        // The shorter page centers vertically within the row.
        assert_eq!(left.y, 145.0);
    }

    #[test]
    fn dual_layout_visible_range_and_page_at_point() {
        let layout = dual_layout();
        // A band over the second row sees both its pages.
        assert_eq!(layout.visible_range(150.0, 100.0), 1..3);
        // Point hit-testing tells the spread's pages apart...
        assert_eq!(layout.page_at_point(50.0, 200.0), 1);
        assert_eq!(layout.page_at_point(400.0, 200.0), 2);
        // ...including in the gap between them (nearest wins).
        assert_eq!(layout.page_at_point(314.0, 200.0), 1);
        assert_eq!(layout.page_at_point(319.0, 200.0), 2);
    }

    #[test]
    fn dual_fit_modes_fit_the_whole_spread() {
        // three-pages.pdf: (200x100), (300x150), (400x200) points.
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        state.set_spread_mode(SpreadMode::Dual);
        state.set_current_page(1); // row = pages 1 (300x150) + 2 (400x200)

        state.set_zoom_mode(ZoomMode::FitWidth);
        let scale = state.effective_scale((1400.0, 100.0)).unwrap().unwrap();
        assert!((scale - 2.0).abs() < 1e-9, "1400 / (300 + 400) = 2");

        state.set_zoom_mode(ZoomMode::FitPage);
        let scale = state.effective_scale((1400.0, 100.0)).unwrap().unwrap();
        assert!((scale - 0.5).abs() < 1e-9, "height binds: 100 / 200");

        // The lone cover fits like in single mode.
        state.set_current_page(0);
        state.set_zoom_mode(ZoomMode::FitWidth);
        let scale = state.effective_scale((400.0, 100.0)).unwrap().unwrap();
        assert!((scale - 2.0).abs() < 1e-9, "400 / 200");
    }

    #[test]
    fn dual_partner_pairs_book_style() {
        assert_eq!(dual_partner(0, 5), None); // cover
        assert_eq!(dual_partner(1, 5), Some(2));
        assert_eq!(dual_partner(2, 5), Some(1));
        assert_eq!(dual_partner(3, 5), Some(4));
        // Last odd page of an even-count document stands alone.
        assert_eq!(dual_partner(3, 4), None);
    }

    #[test]
    fn layout_from_heights_takes_pixels_verbatim() {
        let layout = PageLayout::from_heights([50.0, 80.0], 10.0);
        assert_eq!(layout.offset_of(0), 10.0);
        assert_eq!(layout.offset_of(1), 70.0);
        assert_eq!(layout.total_height(), 160.0);
    }

    #[test]
    fn visible_range_covers_partially_visible_pages() {
        let layout = three_page_layout();
        // Viewport 0..150 cuts into page 1.
        assert_eq!(layout.visible_range(0.0, 150.0), 0..2);
        // Viewport 115..135 sits inside the gap + top of page 1.
        assert_eq!(layout.visible_range(115.0, 20.0), 1..2);
        // Whole document.
        assert_eq!(layout.visible_range(0.0, 490.0), 0..3);
        // Scrolled past the end renders nothing.
        assert_eq!(layout.visible_range(500.0, 100.0), 3..3);
    }

    #[test]
    fn visible_range_on_empty_layout_is_empty() {
        let layout = PageLayout::default();
        assert_eq!(layout.visible_range(0.0, 500.0), 0..0);
    }

    #[test]
    fn page_at_maps_positions_and_gaps() {
        let layout = three_page_layout();
        assert_eq!(layout.page_at(50.0), 0);
        // Inside the gap between pages 0 and 1 → the page below.
        assert_eq!(layout.page_at(115.0), 1);
        assert_eq!(layout.page_at(300.0), 2);
        // Beyond the end clamps to the last page.
        assert_eq!(layout.page_at(1000.0), 2);
    }

    #[test]
    fn set_current_page_clamps_to_document() {
        let mut state = AppState::default();
        state.set_current_page(5); // no document → no-op
        assert_eq!(state.current_page(), 0);

        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        state.set_current_page(2);
        assert_eq!(state.current_page(), 2);
        state.set_current_page(99);
        assert_eq!(state.current_page(), 2);
    }

    #[test]
    fn document_caches_image_only_flags_at_open() {
        let corpus_scan =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/scan.pdf");
        let document = Document::open(&corpus_scan).unwrap();
        assert!(document.is_image_only(0));
        assert!(!document.is_image_only(1));
        assert!(!document.is_image_only(2));
        assert!(!document.is_image_only(99), "out of bounds is just false");
        assert_eq!(document.image_only_count(), 1);

        assert_eq!(
            Document::open(&corpus_minimal()).unwrap().image_only_count(),
            0
        );
    }

    #[test]
    fn ocr_candidates_track_staging_and_page_edits() {
        let corpus_scan =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/scan.pdf");
        let mut state = AppState::default();
        assert!(state.ocr_candidates().is_empty(), "no document, no work");

        state.set_document(Document::open(&corpus_scan).unwrap());
        assert_eq!(state.ocr_candidates(), [0], "only the scan page");

        // Staging a layer removes the page from the work list…
        state.add_ocr_text(PageText {
            page: 0,
            words: Vec::new(),
        });
        assert!(state.ocr_candidates().is_empty());

        // …and deleting it does too (a dropped page is never saved).
        state.set_document(Document::open(&corpus_scan).unwrap());
        state.delete_page(0);
        assert!(state.ocr_candidates().is_empty());
    }

    #[test]
    fn document_caches_all_page_sizes() {
        let document = Document::open(&corpus_three_pages()).unwrap();
        assert_eq!(
            document.page_sizes(),
            &[(200.0, 100.0), (300.0, 150.0), (400.0, 200.0)]
        );
        assert!(document.page_size(3).is_err());
    }

    fn corpus_text() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/text.pdf")
    }

    #[test]
    fn search_collects_hits_in_page_order_and_navigates_with_wrap() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_text()).unwrap());

        // "world" appears once on each page.
        assert_eq!(state.run_search("world").unwrap(), 2);
        let pages: Vec<usize> = state.search_hits().iter().map(|hit| hit.page).collect();
        assert_eq!(pages, [0, 1]);
        assert_eq!(state.current_hit_index(), Some(0));
        assert!(!state.search_capped());

        assert_eq!(state.go_to_next_hit(), Some(1));
        assert_eq!(state.go_to_next_hit(), Some(0), "wraps forward");
        assert_eq!(state.go_to_previous_hit(), Some(1), "wraps backward");
    }

    #[test]
    fn search_starts_at_the_current_page() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_text()).unwrap());
        state.set_current_page(1);

        assert_eq!(state.run_search("world").unwrap(), 2);
        // First hit at/after page 1 is the page-1 hit.
        assert_eq!(state.current_hit_index(), Some(1));
    }

    #[test]
    fn a_search_runs_with_the_chosen_match_options() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_text()).unwrap());

        // "Hello world" / "hello again".
        assert_eq!(state.run_search("hello").unwrap(), 2);
        state.set_search_options(pdf_core::SearchOptions {
            match_case: true,
            ..Default::default()
        });
        assert_eq!(state.run_search("hello").unwrap(), 1);
    }

    #[test]
    fn search_without_matches_or_query_leaves_no_active_search() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_text()).unwrap());

        assert_eq!(state.run_search("zebra").unwrap(), 0);
        assert!(state.search_hits().is_empty());
        assert_eq!(state.current_hit_index(), None);
        assert_eq!(state.go_to_next_hit(), None);

        assert_eq!(state.run_search("").unwrap(), 0);
        assert!(state.search_hits().is_empty());
    }

    #[test]
    fn staged_ocr_text_is_selectable_before_saving() {
        let corpus_scan =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/scan.pdf");
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_scan).unwrap());

        // The scan page alone selects nothing: no text layer yet.
        state
            .update_selection(0, (0.0, 0.0), (200.0, 100.0))
            .unwrap();
        assert!(state.selection().is_none());

        // Stage recognized words; the drag rectangle now picks them up.
        state.add_ocr_text(PageText {
            page: 0,
            words: vec![
                pdf_core::OcrWord {
                    text: "Hello".to_owned(),
                    rect: PageRect { x: 20.0, y: 30.0, width: 50.0, height: 12.0 },
                },
                pdf_core::OcrWord {
                    text: "escaneo".to_owned(),
                    rect: PageRect { x: 80.0, y: 30.0, width: 60.0, height: 12.0 },
                },
            ],
        });
        state
            .update_selection(0, (15.0, 28.0), (75.0, 45.0))
            .unwrap();
        let selection = state.selection().unwrap();
        assert_eq!(selection.text, "Hello", "only the first word intersects");
        assert_eq!(selection.rects.len(), 1);

        state
            .update_selection(0, (0.0, 0.0), (200.0, 100.0))
            .unwrap();
        assert_eq!(state.selection().unwrap().text, "Hello escaneo");

        // The staged selection highlights like any other.
        assert!(state.highlight_current_selection());
        assert_eq!(state.pending_markups().len(), 1);

        // Missing everything still clears the selection.
        state
            .update_selection(0, (0.0, 80.0), (200.0, 95.0))
            .unwrap();
        assert!(state.selection().is_none());

        // Pages without staged text keep the engine path (p2 has text).
        state
            .update_selection(1, (0.0, 0.0), (200.0, 100.0))
            .unwrap();
        assert!(state.selection().is_some());
    }

    #[test]
    fn selection_captures_text_and_clears_when_empty() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_text()).unwrap());

        state
            .update_selection(0, (0.0, 0.0), (200.0, 100.0))
            .unwrap();
        let selection = state.selection().unwrap();
        assert_eq!(selection.page, 0);
        assert!(selection.text.contains("Hello world"));
        assert!(!selection.rects.is_empty());

        // Dragging over an empty area drops the selection.
        state
            .update_selection(0, (150.0, 80.0), (199.0, 99.0))
            .unwrap();
        assert!(state.selection().is_none());

        state
            .update_selection(0, (0.0, 0.0), (200.0, 100.0))
            .unwrap();
        state.clear_selection();
        assert!(state.selection().is_none());
    }

    #[test]
    fn opening_a_document_clears_the_selection() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_text()).unwrap());
        state
            .update_selection(0, (0.0, 0.0), (200.0, 100.0))
            .unwrap();
        assert!(state.selection().is_some());

        state.set_document(Document::open(&corpus_minimal()).unwrap());
        assert!(state.selection().is_none());
    }

    #[test]
    fn opening_a_document_clears_the_search() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_text()).unwrap());
        assert_eq!(state.run_search("hello").unwrap(), 2);

        state.set_document(Document::open(&corpus_minimal()).unwrap());
        assert!(state.search_hits().is_empty());
    }

    #[test]
    fn effective_scale_without_document_is_none() {
        let state = AppState::default();
        assert!(state.effective_scale((400.0, 400.0)).unwrap().is_none());
    }

    #[test]
    fn opening_a_new_document_resets_to_first_page() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        state.go_to_next_page();
        assert_eq!(state.current_page(), 1);

        state.set_document(Document::open(&corpus_minimal()).unwrap());
        assert_eq!(state.current_page(), 0);
    }

    #[test]
    fn undo_reverts_one_edit_at_a_time() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        assert!(!state.can_undo(), "a freshly opened document has no history");

        state.rotate_pages(&[0], true);
        state.move_page(0, 2);
        assert!(state.has_unsaved_edits());

        // Newest first: the move goes, the rotation stays.
        assert!(state.undo());
        assert_eq!(state.page_order(), [0, 1, 2]);
        assert_eq!(state.page_rotation(0), Rotation::R90);

        assert!(state.undo());
        assert_eq!(state.page_rotation(0), Rotation::R0);
        assert!(!state.has_unsaved_edits(), "back to the opened state");
        assert!(!state.can_undo());
        assert!(!state.undo(), "undoing an empty history is a no-op");
    }

    #[test]
    fn a_multi_page_delete_is_a_single_undo_step() {
        // Deleting an organizer selection removes several pages, but it is
        // one user action and must come back in one Ctrl+Z.
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        state.organizer_click(0, false, false);
        state.organizer_click(1, true, false);
        assert_eq!(state.delete_selected_pages(), 2);
        assert_eq!(state.page_order(), [2]);

        assert!(state.undo());
        assert_eq!(state.page_order(), [0, 1, 2]);
        assert!(!state.can_undo(), "two deletions, one step");
    }

    #[test]
    fn undo_covers_every_kind_of_pending_edit() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());

        state.add_text_edit(TextEdit {
            page: 0,
            original: "a".to_owned(),
            replacement: "b".to_owned(),
            ..TextEdit::default()
        }, None);
        state.add_ocr_text(PageText {
            page: 1,
            words: Vec::new(),
        });
        state.set_form_fields(vec![pdf_core::FormField {
            name: "f".to_owned(),
            label: "f".to_owned(),
            kind: pdf_core::FormFieldKind::Text {
                value: "a".to_owned(),
                multiline: false,
            },
            page: 0,
            rect: PageRect { x: 0.0, y: 0.0, width: 10.0, height: 10.0 },
        }]);
        state.set_form_value("f", pdf_core::FormValue::Text("b".to_owned()));
        assert!(state.form_edited());

        assert!(state.undo()); // the form value
        assert!(!state.form_edited());
        assert!(state.undo()); // the OCR layer
        assert!(state.pending_ocr_text().is_empty());
        assert!(state.undo()); // the text edit
        assert!(state.pending_text_edits().is_empty());
        assert!(!state.has_unsaved_edits());
    }

    #[test]
    fn committing_an_unchanged_form_field_is_not_an_undo_step() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        state.set_form_fields(vec![pdf_core::FormField {
            name: "f".to_owned(),
            label: "f".to_owned(),
            kind: pdf_core::FormFieldKind::Text {
                value: "a".to_owned(),
                multiline: false,
            },
            page: 0,
            rect: PageRect { x: 0.0, y: 0.0, width: 10.0, height: 10.0 },
        }]);
        // The in-canvas widgets commit on blur, whether or not anything was
        // typed — that must not fill the history with no-ops.
        state.set_form_value("f", pdf_core::FormValue::Text("a".to_owned()));
        assert!(!state.can_undo());
        state.rotate_pages(&[], true); // empty selection: also a no-op
        assert!(!state.can_undo());
    }

    #[test]
    fn opening_a_document_clears_the_history() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        state.rotate_pages(&[0], true);
        assert!(state.can_undo());
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        assert!(!state.can_undo(), "the other document's edits are not undoable");
    }

    #[test]
    fn the_undo_history_is_bounded() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        for _ in 0..(MAX_UNDO_STEPS + 10) {
            state.rotate_pages(&[0], true);
        }
        assert_eq!(state.undo_stack.len(), MAX_UNDO_STEPS);
        // The oldest steps were dropped, so undoing everything available
        // cannot get back to R0 — it stops wherever the window begins.
        while state.undo() {}
        assert!(!state.can_undo());
    }


    #[test]
    fn clicking_picks_the_smallest_image_under_the_pointer() {
        // Pictures overlap often (a photo inside a framed box), so the
        // tightest hit is the one the user was aiming at.
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        let image = |number, x, y, width, height| pdf_core::PdfImage {
            id: pdf_core::ImageId { number, generation: 0 },
            page: 0,
            rect: PageRect { x, y, width, height },
            width: 10,
            height: 10,
            pages_used: 1,
        };
        state.set_images(vec![
            image(1, 0.0, 0.0, 100.0, 100.0), // the big backdrop
            image(2, 10.0, 10.0, 20.0, 20.0), // a small photo on top of it
        ]);

        assert!(state.select_image_at(0, (15.0, 15.0)));
        assert_eq!(state.selected_image().unwrap().id.number, 2, "smallest wins");

        // Outside the small one but inside the backdrop.
        assert!(state.select_image_at(0, (80.0, 80.0)));
        assert_eq!(state.selected_image().unwrap().id.number, 1);

        // Off every picture, and on another page, clear the pick.
        assert!(state.select_image_at(0, (150.0, 150.0)));
        assert!(state.selected_image().is_none());
        state.select_image_at(0, (15.0, 15.0));
        assert!(state.select_image_at(1, (15.0, 15.0)));
        assert!(state.selected_image().is_none(), "images are per page");
    }

    #[test]
    fn opening_a_document_drops_images_and_their_edits() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        state.set_images(vec![pdf_core::PdfImage {
            id: pdf_core::ImageId { number: 1, generation: 0 },
            page: 0,
            rect: PageRect { x: 0.0, y: 0.0, width: 10.0, height: 10.0 },
            width: 4,
            height: 4,
            pages_used: 1,
        }]);
        state.select_image_at(0, (5.0, 5.0));
        state.add_image_edit(pdf_core::ImageEdit {
            id: pdf_core::ImageId { number: 1, generation: 0 },
            replacement: PathBuf::from("/tmp/x.png"),
        });

        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        assert!(state.images().is_empty());
        assert!(state.selected_image().is_none());
        assert!(state.image_edits().is_empty());
        assert!(!state.has_unsaved_edits());
    }

    #[test]
    fn switching_tool_drops_what_the_previous_one_owned() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_text()).unwrap());
        assert_eq!(state.tool(), Tool::SelectText, "the default reads text");

        state.set_images(vec![pdf_core::PdfImage {
            id: pdf_core::ImageId { number: 1, generation: 0 },
            page: 0,
            rect: PageRect { x: 0.0, y: 0.0, width: 100.0, height: 100.0 },
            width: 4,
            height: 4,
            pages_used: 1,
        }]);
        state
            .update_selection(0, (0.0, 0.0), (200.0, 100.0))
            .unwrap();
        state.select_image_at(0, (5.0, 5.0));
        assert!(state.selection().is_some());
        assert!(state.selected_image().is_some());

        // Picking another tool leaves nothing behind that it cannot act on.
        assert!(state.set_tool(Tool::PickImage));
        assert_eq!(state.tool(), Tool::PickImage);
        assert!(state.selection().is_none());
        assert!(state.selected_image().is_none());

        // Re-selecting the active tool is a no-op, so it never clears a
        // fresh pick just because the button was pressed again.
        state.select_image_at(0, (5.0, 5.0));
        assert!(!state.set_tool(Tool::PickImage));
        assert!(state.selected_image().is_some());
    }

    #[test]
    fn the_tool_survives_opening_another_document() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_text()).unwrap());
        state.set_tool(Tool::Markup);
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        assert_eq!(
            state.tool(),
            Tool::Markup,
            "the tool is view state, kept across documents like the zoom mode"
        );
    }

    #[test]
    fn a_highlight_with_no_selection_is_not_an_undo_step() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_text()).unwrap());

        // The Markup tool reaches this on *every* release, including a
        // plain click that selected nothing.
        assert!(!state.highlight_current_selection());
        assert!(!state.can_undo(), "a no-op must not enter the history");

        state
            .update_selection(0, (0.0, 0.0), (200.0, 100.0))
            .unwrap();
        assert!(state.highlight_current_selection());
        assert!(state.can_undo());
        assert_eq!(state.pending_markups().len(), 1);
    }

    #[test]
    fn a_markup_takes_the_kind_and_colour_chosen_at_the_time() {
        use crate::markup_settings::{HIGHLIGHT_PALETTE, LINE_PALETTE};

        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_text()).unwrap());
        let select_all = |state: &mut AppState| {
            state
                .update_selection(0, (0.0, 0.0), (200.0, 100.0))
                .unwrap();
        };

        select_all(&mut state);
        assert!(state.highlight_current_selection());
        assert_eq!(state.pending_markups()[0].color, HIGHLIGHT_PALETTE[0]);

        // Picking a colour is a tool setting: not an edit, not an undo step,
        // and it leaves markups already made alone.
        state.set_markup_color_index(MarkupKind::Highlight, 2);
        assert_eq!(state.pending_markups()[0].color, HIGHLIGHT_PALETTE[0]);

        select_all(&mut state);
        assert!(state.highlight_current_selection());
        assert_eq!(state.pending_markups()[1].color, HIGHLIGHT_PALETTE[2]);

        // The markup tool makes whatever kind it is set to, in that kind's
        // own colour — the highlight's pick does not carry over.
        state.set_markup_kind(MarkupKind::StrikeOut);
        select_all(&mut state);
        let kind = state.markup_settings().kind();
        assert!(state.mark_current_selection(kind));
        assert_eq!(state.pending_markups()[2].kind, MarkupKind::StrikeOut);
        assert_eq!(state.pending_markups()[2].color, LINE_PALETTE[0]);
        // Ctrl+H stays a highlight whatever the tool is set to.
        select_all(&mut state);
        assert!(state.highlight_current_selection());
        assert_eq!(state.pending_markups()[3].kind, MarkupKind::Highlight);

        // Undo takes back markups but not the settings, which also outlive
        // the document.
        assert!(state.undo());
        assert!(state.undo());
        assert_eq!(state.pending_markups().len(), 2);
        assert_eq!(state.markup_settings().kind(), MarkupKind::StrikeOut);
        assert_eq!(state.markup_settings().color_index(MarkupKind::Highlight), 2);
        state.set_document(Document::open(&corpus_text()).unwrap());
        assert_eq!(state.markup_settings().kind(), MarkupKind::StrikeOut);
    }

    #[test]
    fn redo_brings_back_what_undo_took_and_a_new_edit_forgets_it() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_text()).unwrap());
        let mark = |state: &mut AppState| {
            state
                .update_selection(0, (0.0, 0.0), (200.0, 100.0))
                .unwrap();
            assert!(state.highlight_current_selection());
        };
        assert!(!state.can_redo());
        assert!(!state.redo());

        mark(&mut state);
        mark(&mut state);
        assert!(state.undo());
        assert!(state.undo());
        assert!(state.pending_markups().is_empty());
        assert!(!state.can_undo());

        // Redo walks forward again, one step at a time, and each redone
        // step can be undone once more.
        assert!(state.redo());
        assert_eq!(state.pending_markups().len(), 1);
        assert!(state.redo());
        assert_eq!(state.pending_markups().len(), 2);
        assert!(!state.can_redo());
        assert!(state.undo());
        assert_eq!(state.pending_markups().len(), 1);
        assert!(state.can_redo());

        // A fresh edit after an undo abandons the undone future.
        mark(&mut state);
        assert!(!state.can_redo());
        assert_eq!(state.pending_markups().len(), 2);

        // And the history belongs to its document.
        assert!(state.undo());
        assert!(state.can_redo());
        state.set_document(Document::open(&corpus_text()).unwrap());
        assert!(!state.can_redo() && !state.can_undo());
    }

    #[test]
    fn a_drag_makes_that_box_and_a_click_a_default_one_inside_the_page() {
        let view = (200.0, 100.0);
        let line = 18.4;

        // A real drag, in either direction, is the rectangle dragged.
        let dragged = PageRect { x: 20.0, y: 30.0, width: 100.0, height: 40.0 };
        assert_eq!(text_box_view_rect((20.0, 30.0), (120.0, 70.0), view, line), dragged);
        assert_eq!(text_box_view_rect((120.0, 70.0), (20.0, 30.0), view, line), dragged);
        // ...but never shorter than one line of text.
        let shallow = text_box_view_rect((20.0, 30.0), (120.0, 43.0), view, line);
        assert_eq!((shallow.width, shallow.height), (100.0, line));

        // A click: default width, one line, top-left at the click...
        let clicked = text_box_view_rect((10.0, 10.0), (11.0, 10.5), (600.0, 800.0), line);
        assert_eq!(clicked, PageRect { x: 10.0, y: 10.0, width: DEFAULT_TEXT_BOX_WIDTH, height: line });
        // ...shifted back onto the page near the right/bottom edges, and
        // narrowed on a page smaller than the default width.
        let cornered = text_box_view_rect((590.0, 795.0), (590.0, 795.0), (600.0, 800.0), line);
        assert_eq!((cornered.x, cornered.y), (400.0, 800.0 - line));
        let narrow = text_box_view_rect((50.0, 95.0), (50.0, 95.0), (120.0, 100.0), line);
        assert_eq!((narrow.x, narrow.width, narrow.y), (0.0, 120.0, 100.0 - line));
    }

    #[test]
    fn a_view_rect_maps_back_onto_the_unrotated_page() {
        let page = (200.0, 100.0);
        let on_page = PageRect { x: 20.0, y: 5.0, width: 30.0, height: 10.0 };
        for rotation in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
            let in_view = rotation.apply_to_rect(on_page, page);
            let back = view_rect_to_page(in_view, page, rotation);
            for (actual, expected) in [
                (back.x, on_page.x),
                (back.y, on_page.y),
                (back.width, on_page.width),
                (back.height, on_page.height),
            ] {
                assert!((actual - expected).abs() < 1e-9, "{rotation:?}: {back:?}");
            }
        }
    }

    #[test]
    fn text_boxes_are_pending_edits_that_undo_and_die_with_their_page() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        let on_page = |page| FreeText {
            page,
            rect: PageRect { x: 10.0, y: 10.0, width: 80.0, height: 20.0 },
            text: "hola".to_owned(),
            runs: one_look("hola", pdf_core::Rgb::new(0, 0, 0)),
            font_size: 12.0,
            rotation: Rotation::R0,
        };
        assert!(!state.has_unsaved_edits());

        state.add_free_text(on_page(0));
        state.add_free_text(on_page(2));
        assert!(state.has_unsaved_edits());
        assert_eq!(state.pending_free_texts().len(), 2);

        // One box, one undo step; redo brings it back.
        assert!(state.undo());
        assert_eq!(state.pending_free_texts().len(), 1);
        assert!(state.redo());
        assert_eq!(state.pending_free_texts().len(), 2);

        // Deleting a page takes its box along (keyed by original page).
        state.delete_page(0);
        assert_eq!(state.pending_free_texts().len(), 1);
        assert_eq!(state.pending_free_texts()[0].page, 2);

        // And they belong to the document they were typed on.
        state.set_document(Document::open(&corpus_three_pages()).unwrap());
        assert!(state.pending_free_texts().is_empty());
    }

    #[test]
    fn annotations_are_picked_smallest_first_and_deleted_as_one_undo_step() {
        use pdf_core::{AnnotationId, AnnotationKind, PdfAnnotation};

        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_text()).unwrap());
        let rect = |x: f64, y: f64, width: f64, height: f64| PageRect { x, y, width, height };
        let existing = AnnotationId { number: 7, generation: 0 };
        // In the file: a highlight over two lines.
        state.set_annotations(vec![PdfAnnotation {
            id: existing,
            page: 0,
            kind: AnnotationKind::Markup(MarkupKind::Highlight),
            rects: vec![rect(10.0, 10.0, 100.0, 12.0), rect(10.0, 24.0, 60.0, 12.0)],
            native_rect: [0.0; 4],
            free_text: None,
        }]);
        // Pending: a small text box sitting on the highlight's first line.
        state.add_free_text(FreeText {
            page: 0,
            rect: rect(20.0, 11.0, 30.0, 10.0),
            text: "x".to_owned(),
            runs: one_look("x", pdf_core::Rgb::new(0, 0, 0)),
            font_size: 8.0,
            rotation: Rotation::R0,
        });

        // Where both overlap, the smaller one wins; elsewhere on the
        // highlight — either line — the highlight; off both, nothing.
        assert!(state.select_annotation_at(0, (25.0, 15.0)));
        assert_eq!(state.selected_annotation(), Some(AnnotationTarget::PendingFreeText(0)));
        assert!(state.select_annotation_at(0, (90.0, 15.0)));
        assert_eq!(state.selected_annotation(), Some(AnnotationTarget::Existing(existing)));
        assert!(!state.select_annotation_at(0, (30.0, 30.0)), "same one: no change");
        assert_eq!(state.annotation_rects(AnnotationTarget::Existing(existing)).unwrap().1.len(), 2);
        // The gap between the second line's end and the first line's: no hit.
        assert!(state.select_annotation_at(0, (90.0, 30.0)));
        assert_eq!(state.selected_annotation(), None);
        assert!(!state.select_annotation_at(1, (25.0, 15.0)), "annotations are per page");

        // Deleting the one in the file marks it for removal: it stops being
        // selectable and the document has something to save.
        state.select_annotation_at(0, (90.0, 15.0));
        assert!(state.delete_selected_annotation());
        assert_eq!(state.pending_deleted_annotations(), [existing]);
        assert_eq!(state.selected_annotation(), None);
        assert!(!state.select_annotation_at(0, (90.0, 15.0)));
        assert!(!state.delete_selected_annotation(), "nothing selected");

        // Deleting the pending box just drops it.
        state.select_annotation_at(0, (25.0, 15.0));
        assert!(state.delete_selected_annotation());
        assert!(state.pending_free_texts().is_empty());

        // Each deletion is one undo step, newest first.
        assert!(state.undo());
        assert_eq!(state.pending_free_texts().len(), 1);
        assert_eq!(state.pending_deleted_annotations(), [existing]);
        assert!(state.undo());
        assert!(state.pending_deleted_annotations().is_empty());
        assert!(state.select_annotation_at(0, (90.0, 15.0)), "selectable again");
        assert!(state.redo());
        assert_eq!(state.pending_deleted_annotations(), [existing]);
        assert_eq!(state.selected_annotation(), None, "undo/redo drop the selection");

        // A new document starts clean.
        state.set_document(Document::open(&corpus_text()).unwrap());
        assert!(state.annotations().is_empty());
        assert!(state.pending_deleted_annotations().is_empty());
    }

    fn one_look(text: &str, color: pdf_core::Rgb) -> Vec<pdf_core::TextRun> {
        vec![pdf_core::TextRun { len: text.len(), look: TextLook { color, ..TextLook::default() } }]
    }

    /// Whether the change was made.
    fn restyle(state: &mut AppState, size: Option<f64>, change: LookChange) -> bool {
        state.restyle_selected_text_box(size, &change).is_ok_and(|(changed, _)| changed)
    }

    /// A document with one highlight and one text box already "in the
    /// file", for the move / re-edit / recolour tests.
    fn state_with_existing_annotations() -> (AppState, pdf_core::AnnotationId, pdf_core::AnnotationId) {
        use pdf_core::{AnnotationId, AnnotationKind, FreeTextContent, PdfAnnotation};

        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_text()).unwrap());
        let highlight = AnnotationId { number: 7, generation: 0 };
        let text_box = AnnotationId { number: 9, generation: 0 };
        state.set_annotations(vec![
            PdfAnnotation {
                id: highlight,
                page: 0,
                kind: AnnotationKind::Markup(MarkupKind::Highlight),
                rects: vec![PageRect { x: 10.0, y: 10.0, width: 100.0, height: 12.0 }],
                native_rect: [0.0; 4],
                free_text: None,
            },
            PdfAnnotation {
                id: text_box,
                page: 0,
                kind: AnnotationKind::FreeText,
                rects: vec![PageRect { x: 100.0, y: 60.0, width: 80.0, height: 20.0 }],
                native_rect: [0.0; 4],
                free_text: Some(FreeTextContent {
                    text: "hola".to_owned(),
                    runs: one_look("hola", pdf_core::Rgb::new(200, 0, 0)),
                    font_size: 10.0,
                    rotation: Rotation::R0,
                }),
            },
        ]);
        (state, highlight, text_box)
    }

    #[test]
    fn a_stamp_is_placed_moved_resized_and_removed_one_undo_step_each() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_text()).unwrap());
        let rect = PageRect { x: 20.0, y: 20.0, width: 40.0, height: 20.0 };
        let stamp = Stamp {
            page: 0,
            rect,
            picture: Arc::new(StampPicture { width: 2, height: 1, pixels: vec![0; 8] }),
            rotation: Rotation::R0,
        };
        state.add_stamp(stamp.clone());
        assert!(state.has_unsaved_edits());
        let target = AnnotationTarget::PendingStamp(0);
        assert_eq!(state.selected_annotation(), Some(target), "ready to be adjusted");

        // A drag: many steps, one undo.
        assert_eq!(state.begin_move_selected(), Some(target));
        for x in [30.0, 50.0, 90.0] {
            state.move_pending(target, PageRect { x, ..rect });
        }
        assert_eq!(state.stamp_at(0, (95.0, 25.0)), Some(target));
        assert_eq!(state.stamp_at(0, (25.0, 25.0)), None);
        assert_eq!(state.stamp_at(1, (95.0, 25.0)), None);

        assert!(state.resize_selected_stamp(1.5));
        assert_eq!(state.pending_stamps()[0].rect.width, 60.0);
        state.undo();
        assert_eq!(state.pending_stamps()[0].rect, PageRect { x: 90.0, ..rect });
        state.undo();
        assert_eq!(state.pending_stamps()[0].rect, rect);
        assert!(!state.resize_selected_stamp(1.5), "undo dropped the selection");

        state.select_annotation_at(0, (25.0, 25.0));
        assert!(state.delete_selected_annotation());
        assert!(state.pending_stamps().is_empty());
        state.undo();
        assert_eq!(state.pending_stamps(), [stamp]);

        // A stamp leaves with its page.
        state.delete_page(0);
        assert!(state.pending_stamps().is_empty());
    }

    #[test]
    fn a_stamp_already_in_the_file_can_be_removed_but_not_moved() {
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_text()).unwrap());
        let id = pdf_core::AnnotationId { number: 9, generation: 0 };
        state.set_annotations(vec![pdf_core::PdfAnnotation {
            id,
            page: 0,
            kind: pdf_core::AnnotationKind::Stamp,
            rects: vec![PageRect { x: 20.0, y: 20.0, width: 40.0, height: 20.0 }],
            native_rect: [20.0, 60.0, 60.0, 80.0],
            free_text: None,
        }]);
        state.select_annotation_at(0, (25.0, 25.0));
        assert!(state.begin_move_selected().is_none());
        assert!(!state.resize_selected_stamp(2.0));
        assert!(!state.can_undo(), "refusals are not undo steps");
        assert!(state.delete_selected_annotation());
        assert_eq!(state.pending_deleted_annotations(), [id]);
    }

    #[test]
    fn moving_a_text_box_from_the_file_rewrites_it_as_one_undo_step() {
        let (mut state, _, text_box) = state_with_existing_annotations();
        assert!(state.begin_move_selected_text_box().is_none(), "nothing selected");

        assert!(state.select_annotation_at(0, (120.0, 70.0)));
        let index = state.begin_move_selected_text_box().unwrap();
        // The original is marked for removal, a pending copy takes over —
        // same words, size and colour — and stays selected.
        assert_eq!(state.pending_deleted_annotations(), [text_box]);
        assert_eq!(state.selected_annotation(), Some(AnnotationTarget::PendingFreeText(index)));
        let copy = &state.pending_free_texts()[index];
        assert_eq!((copy.text.as_str(), copy.font_size), ("hola", 10.0));

        // A drag is many steps...
        for x in [90.0, 60.0, 30.0] {
            state.set_free_text_rect(index, PageRect { x, y: 20.0, width: 80.0, height: 20.0 });
        }
        assert_eq!(state.pending_free_texts()[index].rect.x, 30.0);
        // ...and it can be picked where it now is, not where it was.
        assert!(state.select_annotation_at(0, (120.0, 70.0)));
        assert_eq!(state.selected_annotation(), None);
        assert!(state.select_annotation_at(0, (40.0, 30.0)));

        // ...but one undo: back in the file, where it was.
        assert!(state.undo());
        assert!(state.pending_free_texts().is_empty());
        assert!(state.pending_deleted_annotations().is_empty());
        assert!(!state.can_undo());

        // Moving a pending box moves it in place (nothing to rewrite).
        state.select_annotation_at(0, (120.0, 70.0));
        let first = state.begin_move_selected_text_box().unwrap();
        let again = state.begin_move_selected_text_box().unwrap();
        assert_eq!(first, again);
        assert_eq!(state.pending_free_texts().len(), 1);

        // Markup is anchored to its text: it is never movable.
        state.select_annotation_at(0, (50.0, 15.0));
        assert!(state.begin_move_selected_text_box().is_none());
    }

    #[test]
    fn re_editing_a_text_box_replaces_it_or_removes_it_and_untouched_is_a_no_op() {
        let (mut state, _, text_box) = state_with_existing_annotations();
        let target = AnnotationTarget::Existing(text_box);
        let current = state.free_text_of(target).unwrap();
        assert_eq!(current.text, "hola");

        // Opening and closing the editor without a change rewrites nothing.
        assert!(!state.replace_text_box(target, Some(current.clone())));
        assert!(!state.has_unsaved_edits());

        // New words: the file's box is retired, the new one is pending.
        let reworded = FreeText {
            text: "adiós".to_owned(),
            runs: one_look("adiós", pdf_core::Rgb::new(200, 0, 0)),
            ..current.clone()
        };
        assert!(state.replace_text_box(target, Some(reworded)));
        assert_eq!(state.pending_deleted_annotations(), [text_box]);
        assert_eq!(state.pending_free_texts()[0].text, "adiós");
        assert!(state.free_text_of(target).is_none(), "the original is gone");

        // Emptying a (now pending) box removes it; undo walks both back.
        assert!(state.replace_text_box(AnnotationTarget::PendingFreeText(0), None));
        assert!(state.pending_free_texts().is_empty());
        assert!(state.undo());
        assert_eq!(state.pending_free_texts()[0].text, "adiós");
        assert!(state.undo());
        assert!(!state.has_unsaved_edits());

        // Markup has no text to edit.
        assert!(!state.replace_text_box(AnnotationTarget::PendingMarkup(0), None));
    }

    #[test]
    fn a_text_box_the_writer_cannot_reproduce_is_not_movable_or_editable() {
        let (mut state, _, text_box) = state_with_existing_annotations();
        let mut annotations = state.annotations().to_vec();
        annotations[1].free_text.as_mut().unwrap().text = "Ωmega".to_owned();
        state.set_annotations(annotations);

        let target = AnnotationTarget::Existing(text_box);
        assert!(state.free_text_of(target).is_none());
        state.select_annotation_at(0, (120.0, 70.0));
        assert!(state.begin_move_selected_text_box().is_none());
        assert!(!state.can_undo(), "a refused move is not an undo step");
        // It can still be deleted.
        assert!(state.delete_selected_annotation());
    }

    #[test]
    fn a_mark_can_change_kind_and_keeps_a_colour_its_kind_offers() {
        let (mut state, highlight, _) = state_with_existing_annotations();
        assert!(!state.change_selected_markup_kind(MarkupKind::Underline), "nothing selected");

        state.select_annotation_at(0, (50.0, 15.0));
        assert!(!state.change_selected_markup_kind(MarkupKind::Highlight), "it is one already");
        assert!(!state.can_undo());

        assert!(state.change_selected_markup_kind(MarkupKind::Underline));
        assert_eq!(state.pending_deleted_annotations(), [highlight]);
        let underline = state.pending_markups()[0].clone();
        assert_eq!(underline.kind, MarkupKind::Underline);
        assert_eq!(underline.color, state.markup_settings().color(MarkupKind::Underline));
        assert_eq!(state.selected_annotation(), Some(AnnotationTarget::PendingMarkup(0)));

        // Both line kinds share a palette: the colour stays.
        assert!(state.change_selected_markup_kind(MarkupKind::StrikeOut));
        assert_eq!(state.pending_markups()[0].color, underline.color);
        assert!(state.undo());
        assert_eq!(state.pending_markups()[0].kind, MarkupKind::Underline);
    }

    #[test]
    fn recolouring_markup_keeps_it_selected_and_rewrites_one_from_the_file() {
        use crate::markup_settings::HIGHLIGHT_PALETTE;

        let (mut state, highlight, _) = state_with_existing_annotations();
        assert!(!state.recolor_selected_markup(HIGHLIGHT_PALETTE[1]), "nothing selected");

        state.select_annotation_at(0, (50.0, 15.0));
        assert!(state.recolor_selected_markup(HIGHLIGHT_PALETTE[1]));
        assert_eq!(state.pending_deleted_annotations(), [highlight]);
        assert_eq!(state.pending_markups().len(), 1);
        assert_eq!(state.pending_markups()[0].color, HIGHLIGHT_PALETTE[1]);
        assert_eq!(state.pending_markups()[0].kind, MarkupKind::Highlight);
        assert_eq!(state.selected_annotation(), Some(AnnotationTarget::PendingMarkup(0)));
        assert_eq!(state.selected_markup_color(), Some(HIGHLIGHT_PALETTE[1]));

        // Again, now on the pending copy: changed in place, and the same
        // colour twice is not an edit.
        assert!(state.recolor_selected_markup(HIGHLIGHT_PALETTE[3]));
        assert!(!state.recolor_selected_markup(HIGHLIGHT_PALETTE[3]));
        assert_eq!(state.pending_markups().len(), 1);
        assert!(state.undo());
        assert_eq!(state.pending_markups()[0].color, HIGHLIGHT_PALETTE[1]);
        assert!(state.undo());
        assert!(!state.has_unsaved_edits());

        // A text box is not recoloured this way.
        state.select_annotation_at(0, (120.0, 70.0));
        assert!(!state.recolor_selected_markup(HIGHLIGHT_PALETTE[1]));
    }

    #[test]
    fn restyling_a_text_box_keeps_it_selected_and_grows_it_to_fit() {
        let (mut state, _, text_box) = state_with_existing_annotations();
        assert!(!restyle(&mut state, Some(14.0), LookChange::default()), "nothing selected");

        // The box from the file: 80x20pt, "hola" at 10pt.
        state.select_annotation_at(0, (120.0, 70.0));
        let red = pdf_core::Rgb::new(200, 0, 0);
        assert!(!restyle(&mut state, Some(10.0), LookChange { color: Some(red), ..LookChange::default() }), "same look: no edit");
        assert!(!state.can_undo());

        // Bigger text: rewritten as a pending box, still selected, and tall
        // enough for a 24pt line (28.8 leading + padding).
        assert!(restyle(&mut state, Some(24.0), LookChange::default()));
        assert_eq!(state.pending_deleted_annotations(), [text_box]);
        assert_eq!(state.selected_annotation(), Some(AnnotationTarget::PendingFreeText(0)));
        let restyled = state.pending_free_texts()[0].clone();
        assert_eq!(restyled.font_size, 24.0);
        assert_eq!(restyled.runs[0].look.color, red);
        assert!(restyled.rect.height >= 28.8, "{:?}", restyled.rect);
        assert_eq!((restyled.rect.x, restyled.rect.width), (100.0, 80.0));
        // It grew inside the 100pt-high page.
        assert!(restyled.rect.y + restyled.rect.height <= 100.0 + 1e-9);

        // Colour alone, on the now-pending box: changed in place.
        let blue = pdf_core::Rgb::new(0, 0, 200);
        assert!(restyle(&mut state, None, LookChange { color: Some(blue), ..LookChange::default() }));
        assert_eq!(state.pending_free_texts().len(), 1);
        assert_eq!(state.pending_free_texts()[0].runs[0].look.color, blue);
        assert_eq!(state.pending_free_texts()[0].font_size, 24.0);

        // Smaller again never shrinks the box the user sized.
        assert!(restyle(&mut state, Some(8.0), LookChange::default()));
        assert_eq!(state.pending_free_texts()[0].rect, restyled.rect);

        // Three edits, three undo steps, back to the untouched file.
        assert!(state.undo() && state.undo() && state.undo());
        assert!(!state.has_unsaved_edits());

        // Markup has no font size.
        state.select_annotation_at(0, (50.0, 15.0));
        assert!(!restyle(&mut state, Some(14.0), LookChange::default()));
    }

    #[test]
    fn a_text_box_changes_font_only_to_one_that_can_draw_it() {
        let (mut state, _, _) = state_with_existing_annotations();
        let families: Vec<String> =
            state.text_fonts().installed().iter().map(|font| font.family.clone()).collect();
        let draws = |state: &AppState, family: &str, text: &str| {
            state.text_fonts().face(Some(family), FontStyle::default()).is_some_and(|face| face.supports(text))
        };
        let Some(greek) = families.iter().find(|family| draws(&state, family, "hola Ω")) else {
            eprintln!("skipped: no suitable font installed");
            return;
        };
        state.select_annotation_at(0, (120.0, 70.0));
        assert!(restyle(&mut state, None, LookChange { font: Some(Some(greek.clone())), ..LookChange::default() }));
        assert_eq!(state.pending_free_texts()[0].runs[0].look.font.as_ref(), Some(greek));

        // Words Helvetica lacks: going back to it is refused, not lossy.
        let target = AnnotationTarget::PendingFreeText(0);
        let reworded = state.pending_free_texts()[0].clone();
        let mut runs = reworded.runs.clone();
        runs[0].len = "Ω".len();
        let reworded = FreeText { text: "Ω".to_owned(), runs, ..reworded };
        assert!(state.replace_text_box(target, Some(reworded)));
        state.set_selected_annotation(Some(target));
        assert!(!restyle(&mut state, None, LookChange { font: Some(None), ..LookChange::default() }));
        assert!(!restyle(&mut state, None, LookChange { font: Some(Some("No Such Family 42".to_owned())), ..LookChange::default() }));
        assert_eq!(state.pending_free_texts()[0].runs[0].look.font.as_ref(), Some(greek));
    }

    #[test]
    fn a_text_box_turns_bold_and_italic_and_back() {
        let (mut state, _, _) = state_with_existing_annotations();
        state.select_annotation_at(0, (120.0, 70.0));
        let bold = FontStyle { bold: true, italic: false };
        assert!(restyle(&mut state, None, LookChange { bold: Some(true), ..LookChange::default() }));
        assert!(!restyle(&mut state, None, LookChange { bold: Some(true), ..LookChange::default() }));
        assert_eq!(state.pending_free_texts()[0].runs[0].look.style, bold);
        // Other changes keep it.
        assert!(restyle(&mut state, Some(20.0), LookChange::default()));
        assert_eq!(state.pending_free_texts()[0].runs[0].look.style, bold);
        assert!(state.undo() && state.undo());
        assert!(!state.has_unsaved_edits());
    }

    #[test]
    fn a_fitted_box_grows_along_its_own_reading_direction() {
        let page = (200.0, 100.0);
        let text = "Hello Hello Hello Hello".to_owned();
        let make = |rect: PageRect, rotation: Rotation| FreeText {
            page: 0,
            rect,
            text: text.clone(),
            runs: one_look(&text, pdf_core::Rgb::new(0, 0, 0)),
            font_size: 10.0,
            rotation,
        };
        // Upright, 60pt wide: two lines need 28pt — taller, same width.
        let upright = fitted_text_box(make(PageRect { x: 10.0, y: 10.0, width: 60.0, height: 14.0 }, Rotation::R0), &TextFonts::default(), page);
        assert_eq!((upright.rect.x, upright.rect.y, upright.rect.width), (10.0, 10.0, 60.0));
        assert!((upright.rect.height - 28.0).abs() < 1e-9, "{:?}", upright.rect);
        // Typed in a quarter-turned view: its lines run along the stored
        // rect's *height*, so it is the stored *width* that grows.
        let sideways = fitted_text_box(make(PageRect { x: 10.0, y: 10.0, width: 14.0, height: 60.0 }, Rotation::R90), &TextFonts::default(), page);
        assert!((sideways.rect.width - 28.0).abs() < 1e-9, "{:?}", sideways.rect);
        assert_eq!(sideways.rect.height, 60.0);
        // Already big enough: untouched.
        let roomy = make(PageRect { x: 10.0, y: 10.0, width: 150.0, height: 40.0 }, Rotation::R0);
        assert_eq!(fitted_text_box(roomy.clone(), &TextFonts::default(), page), roomy);
    }

    #[test]
    fn the_smallest_link_under_the_point_wins_and_pages_are_independent() {
        use pdf_core::LinkTarget;

        let mut state = AppState::default();
        state.set_document(Document::open(&corpus_links()).unwrap());
        let target = |x: f64, y: f64| state.link_at(0, (x, y)).map(|link| link.target);

        // Inside the URI link of page 1 (top-left (130,10), 60x20).
        assert_eq!(target(150.0, 20.0), Some(LinkTarget::Uri("https://example.org/a?b=1".to_owned())));
        // The edges count; just outside does not.
        assert!(target(130.0, 10.0).is_some());
        assert!(target(190.0, 30.0).is_some());
        assert!(target(190.1, 20.0).is_none());
        // Between links, and on a page that has none.
        assert!(target(65.0, 20.0).is_none());
        assert!(state.link_at(1, (150.0, 20.0)).is_none());
        assert!(state.link_at(99, (150.0, 20.0)).is_none());
        // Asking twice reads the engine once (the cache hands out the same list).
        let document = state.document().unwrap();
        assert!(std::rc::Rc::ptr_eq(&document.links(0), &document.links(0)));
    }

    fn corpus_links() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/links.pdf")
    }

    #[test]
    fn deleted_pages_are_gone_from_navigation_and_search() {
        let mut state = AppState::default();
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/text.pdf");
        state.set_document(Document::open(&path).unwrap());
        assert_eq!(state.page_count(), 2);
        assert_eq!(state.run_search("world").unwrap(), 2);

        // Only the second page is left.
        assert!(state.delete_page(0));
        assert_eq!(state.page_count(), 1);
        assert_eq!(state.run_search("world").unwrap(), 1, "each page is searched once");
        assert!(!state.go_to_next_page(), "there is no next page");
        state.set_current_page(1);
        assert_eq!(state.current_page(), 0);

        assert!(state.undo());
        assert_eq!(state.page_count(), 2);
        assert!(state.go_to_next_page());
        assert!(state.redo());
        assert_eq!((state.page_count(), state.current_page()), (1, 0));
        state.reset_page_edits();
        assert_eq!(state.page_count(), 2);
    }

    #[test]
    fn fitting_a_spread_ignores_deleted_pages() {
        let mut state = AppState::default();
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/three-pages.pdf");
        state.set_document(Document::open(&path).unwrap());
        state.set_spread_mode(SpreadMode::Dual);
        state.set_zoom_mode(ZoomMode::FitWidth);
        assert!(state.delete_page(0));
        state.set_current_page(1);
        // The 400pt page has no partner any more.
        let scale = state.effective_scale((800.0, 800.0)).unwrap().unwrap();
        assert!((scale - 2.0).abs() < 1e-9, "{scale}");
    }

    #[test]
    fn pages_lie_on_whole_screen_pixels() {
        for pixel_ratio in [1.0, 1.25, 1.5, 2.0] {
            let scale = 0.933;
            let sizes = [(612.0, 792.0), (595.28, 841.89), (400.0, 300.5)];
            for spread in [SpreadMode::Single, SpreadMode::Dual] {
                let layout = PageLayout::compute(&sizes, scale, 10.0, spread, pixel_ratio);
                for (placement, size) in layout.placements().iter().zip(sizes) {
                    for side in [placement.x, placement.y, placement.width, placement.height] {
                        let pixels = side * pixel_ratio;
                        assert!((pixels - pixels.round()).abs() < 1e-6, "{placement:?} at {pixel_ratio}");
                    }
                    // What the rasterizer makes of the page at that scale.
                    let raster = (size.0 * (scale * pixel_ratio)).ceil();
                    assert!((placement.width * pixel_ratio - raster).abs() < 1e-6);
                }
            }
        }
    }

    #[test]
    fn zoom_percentages_and_scales_convert_both_ways() {
        // An inch of the page takes 96 logical pixels at 100 %.
        assert!((scale_of_percent(100.0) * 72.0 - 96.0).abs() < 1e-9);
        assert!((percent_of_scale(1.0) - 75.0).abs() < 1e-9);
        assert!((percent_of_scale(MAX_ZOOM) - 600.0).abs() < 1e-9);
        for percent in 1..=600 {
            let back = percent_of_scale(scale_of_percent(f64::from(percent)));
            assert!((back - f64::from(percent)).abs() < 1e-9, "{percent} % came back as {back}");
        }
        for scale in [MIN_ZOOM, 0.5, 0.93, 1.0, 1.25, 4.0, MAX_ZOOM] {
            assert!((scale_of_percent(percent_of_scale(scale)) - scale).abs() < 1e-12);
        }
    }

    #[test]
    fn pages_are_rasterized_for_the_screen_up_to_a_limit() {
        let letter = (612.0, 792.0);
        assert_eq!(raster_scale(letter, 1.0, 1.25), 1.25);
        assert_eq!(raster_scale(letter, 3.0, 2.0), 6.0);
        // 612x792 at 8 x 2 would take 124 million pixels.
        let limited = raster_scale(letter, 8.0, 2.0);
        assert!((limited * limited * 612.0 * 792.0 - MAX_PAGE_PIXELS).abs() < 1.0);
        // A large plan is past that limit without any help from the screen:
        // it keeps one pixel per logical one, up to the limit for any page.
        let a0 = (2384.0, 3370.0);
        let pixels = |scale: f64| scale * scale * a0.0 * a0.1;
        assert_eq!(raster_scale(a0, 3.0, 1.25), 3.0);
        for (scale, pixel_ratio) in [(4.0, 1.0), (4.0, 1.25), (MAX_ZOOM, 1.0), (MAX_ZOOM, 2.0)] {
            let capped = raster_scale(a0, scale, pixel_ratio);
            assert!((pixels(capped) - MAX_RASTER_PIXELS).abs() < 1.0);
        }
        // A screen with fewer pixels than logical ones asks for fewer.
        assert_eq!(raster_scale(a0, 4.0, 0.5), 2.0);

        // The pages around it make do with the lower limit, and ordinary
        // pages look the same wherever they are.
        assert!((pixels(nearby_raster_scale(a0, 3.0, 1.25)) - MAX_PAGE_PIXELS).abs() < 1.0);
        assert_eq!(nearby_raster_scale(a0, 1.0, 1.25), 1.25);
        assert_eq!(nearby_raster_scale(letter, 4.0, 1.5), raster_scale(letter, 4.0, 1.5));
    }

    #[test]
    fn the_most_visible_page_is_the_one_with_the_largest_part_on_screen() {
        let layout = PageLayout::compute(&[(100.0, 200.0); 3], 1.0, 10.0, SpreadMode::Single, 1.0);
        let second = layout.offset_of(1);
        assert_eq!(layout.most_visible(0.0, 150.0), 0);
        assert_eq!(layout.most_visible(second - 100.0, 150.0), 0, "90 of the first, 50 of the second");
        assert_eq!(layout.most_visible(second - 40.0, 150.0), 1);
        assert_eq!(layout.most_visible(layout.total_height() - 50.0, 150.0), 2);
        // Between two pages, with neither in view.
        assert_eq!(layout.most_visible(second - 5.0, 1.0), 1);
    }

    #[test]
    fn a_page_scaled_to_a_width_takes_exactly_that_many_pixels() {
        for page_width in [612.0, 595.28, 841.89, 453.543, 362.835] {
            for pixel_ratio in [1.0, 1.25, 1.5, 2.0] {
                let scale = scale_for_width(120.0, page_width) * pixel_ratio;
                assert_eq!((page_width * scale).ceil(), 120.0 * pixel_ratio);
            }
        }
    }
}
