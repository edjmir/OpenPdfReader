//! Slint ↔ Rust bridge: wires UI callbacks to application logic.
//! No PDF logic here — this module translates between the two worlds and
//! keeps the *view cache*: which pages are rendered at which scale.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use slint::{
    ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode,
    VecModel,
};

use std::path::Path;

use pdf_core::{FormFill, Rotation, TextAlignment, TextLook, TextRun};
use pdf_write::{TextEditability, UnsafeEdit};

use crate::app::{
    fit_in_view, is_text_box_click, ActiveStamp, AnnotationTarget, text_box_view_rect, view_rect_to_page, AppState, Document, GridLayout, GridStep,
    PageLayout, SpreadMode, Tool, ZoomMode, clear_of_cover,
    ORGANIZER_NUMBER_HEIGHT, ORGANIZER_SPACING, PAGE_SPACING, nearby_raster_scale, percent_of_scale, raster_scale, scale_for_width, scale_of_percent,
};
use crate::desktop::{Desktop, ExternalTarget, FilePick};
use crate::error::{AppError, OpenFailure};
use crate::export;
use crate::interface_settings::{LanguageChoice, InterfaceSettings, PageSize, SidePanel, ThemeChoice};
use crate::markup_settings::{color_name, palette, LINE_PALETTE, MARKUP_KINDS};
use crate::signature_stamps;
use crate::text_draft::{word_around, TextDraft};
use crate::outputs::Output;
use crate::print::{PrintOutcome, Printed};
use crate::restrictions::Need;
use crate::text_fonts::{TextFonts, BUILT_IN_FONT_NAME};
use crate::text_looks::{cleaned, font_name, restyled, CommonLook, Lack, LookChange};
use crate::resize_handles::{handle_at, handles, resized_stamp, resized_text_box, Handle};
use crate::stamp_geometry::{default_stamp_size, stamp_view_rect};
use crate::multiply::Ink;
use crate::render_worker::{Picture, RenderOutcome, RenderRequest, RenderTarget, RenderWorker};
use crate::{
    AppWindow, MenuKeys, FormWidget, FreeTextBox, TextPiece, TextSpan, GridCell, ImagePreview, OcrLanguage, MarkupRect, OutlineRow, PagePatch, PageSlot, RecentEntry,
    LossStep, SearchHighlight, SelectionRect, SignatureRow, SignedStep, StampRow,
    CopyKind, PaletteColor, ResizeHandle, StampProblem, Texts,
};

use crate::texts::{ocr_reason, reason, texts};

mod page_items;

use page_items::{stop_arranging, wire_page_items, Arranging};

/// What the app has to say. A notice goes away by itself; an error stays until
/// it is closed, and should say what to do.
trait Notices {
    fn notify(&self, text: impl Into<slint::SharedString>);
    fn notify_error(&self, text: impl Into<slint::SharedString>);
}

impl Notices for AppWindow {
    fn notify(&self, text: impl Into<slint::SharedString>) {
        self.invoke_show_notice(text.into());
    }
    fn notify_error(&self, text: impl Into<slint::SharedString>) {
        self.invoke_show_error(text.into());
    }
}

/// Shared application state. UI-thread only (Poppler objects are
/// thread-affine), hence `Rc<RefCell>` rather than anything `Send`.
pub type SharedAppState = Rc<RefCell<AppState>>;

/// Pages kept rendered on each side of the visible range; anything further
/// out is evicted so memory stays bounded on large documents.
const RENDER_MARGIN: usize = 2;

/// The longest side, in pixels of the screen, that the software renderer can
/// draw: it counts in 16 bits. (The one that uses the graphics card has no
/// such limit.)
const SOFTWARE_LONGEST_SIDE: f64 = 32_000.0;

/// As [`RENDER_MARGIN`], for thumbnails: they are cheap, so keep a wider band.
const THUMB_RENDER_MARGIN: usize = 8;

/// Thumbnail width in logical pixels; each page gets its own scale so all
/// thumbnails share this width. Must fit the narrowest side panel (`app.slint`).
const THUMBNAIL_WIDTH: f64 = 140.0;

/// Room under a thumbnail for its number.
const THUMBNAIL_LABEL: f64 = 26.0;

/// Relative scale change below which a resize does not trigger re-rendering
/// (avoids redundant Poppler work during continuous window resizing).
const SCALE_EPSILON: f64 = 0.002;

/// Vertical distance of one arrow-key scroll step, in logical pixels.
const SCROLL_STEP: f64 = 60.0;

/// OCR rasterization resolution — the classic Tesseract sweet spot.
const OCR_DPI: f64 = 300.0;

/// Scroll settle time before rendering newly visible pages. While flinging,
/// only placeholders show and the scroll never blocks on Poppler (the
/// Evince-style experience); pages materialize this long after the scroll
/// pauses. The page indicator still updates live — it is just arithmetic.
const SCROLL_RENDER_DEBOUNCE: Duration = Duration::from_millis(120);

/// Poll interval for batch-OCR worker results — recognition takes on the
/// order of a second per page, so this granularity costs nothing.
const BATCH_OCR_POLL: Duration = Duration::from_millis(100);

/// What the batch-OCR worker reports per page: the original page index
/// and the recognition outcome.
type BatchOcrResult = (usize, Result<Vec<pdf_core::OcrWord>, pdf_ocr::OcrError>);

/// A running batch-OCR job. Poppler is thread-affine but the recognizer
/// is not, so the UI thread rasterizes one page at a time and hands the
/// pixels to a short-lived worker thread; results come back through the
/// channel and a poll timer collects them (state and cache are `Rc`s the
/// worker cannot touch). Dropping this struct cancels the job: the timer
/// dies with it, the receiver closes, and the worker's send just fails.
struct BatchOcr {
    /// Original page indices still to dispatch, in display order.
    queue: VecDeque<usize>,
    total: usize,
    done: usize,
    /// Words staged so far, for the final status message.
    words: usize,
    /// Pages that yielded nothing: vanished mid-batch, or without readable
    /// text, or failed.
    skipped: usize,
    /// How many of those failed, and why the last one did.
    failed: usize,
    problem: slint::SharedString,
    /// Language spec snapshot — toggles mid-run apply to the next batch.
    spec: String,
    sender: mpsc::Sender<BatchOcrResult>,
    receiver: mpsc::Receiver<BatchOcrResult>,
    poll: Timer,
}

/// What a slot shows: the page (original index) and how it is turned.
type SlotKey = (usize, Rotation);

/// Bookkeeping for one lazily-rendered view (page column, thumbnails,
/// organizer grid) whose pages are rasterized by the [`RenderWorker`].
///
/// A slot is in exactly one of three states besides blank: *rendered* (the
/// owning `*_rendered` set — it shows the right pixels), *pending* (asked
/// for, not delivered yet) and/or *stale* (still showing the image of a
/// previous layout, stretched, until the fresh one arrives — far better
/// than flashing white for the seconds a heavy page takes).
#[derive(Default)]
struct RenderTracker {
    /// Bumped on every relayout; outcomes of an older one are dropped.
    generation: u64,
    pending: HashSet<usize>,
    stale: HashSet<usize>,
    /// What each slot of the current layout shows, and at which scale.
    keys: Vec<SlotKey>,
    scale: f64,
    /// Where pages of one layout are drawn at different resolutions (see
    /// [`Self::adjust`]): the one each pending slot was asked at, and the
    /// one of each picture on screen.
    asked: HashMap<usize, f64>,
    shown: HashMap<usize, f64>,
}

impl RenderTracker {
    /// Starts a new layout of `keys` at `scale`. A page that already had a
    /// picture keeps it **wherever it now sits** — deleting or moving a page
    /// shifts every slot after it, and those pages must not be rasterized
    /// again just because their slot number changed. The picture is still
    /// *rendered* when the scale is unchanged, otherwise *stale*. Returns,
    /// per new slot, the old slot whose image it takes over (if any).
    fn relayout(
        &mut self,
        keys: Vec<SlotKey>,
        scale: f64,
        rendered: &mut HashSet<usize>,
    ) -> Vec<Option<usize>> {
        let same_scale = scale == self.scale;
        // Where each page with a picture used to be. A page occupies one
        // slot per layout, so a key names at most one old slot.
        let previous: HashMap<SlotKey, usize> = self
            .keys
            .iter()
            .enumerate()
            .filter(|(slot, _)| rendered.contains(slot) || self.stale.contains(slot))
            .map(|(slot, &key)| (key, slot))
            .collect();

        let mut kept_rendered = HashSet::new();
        let mut stale = HashSet::new();
        let sources: Vec<Option<usize>> = keys
            .iter()
            .enumerate()
            .map(|(slot, key)| {
                let &old = previous.get(key)?;
                if rendered.contains(&old) && same_scale {
                    kept_rendered.insert(slot);
                } else {
                    stale.insert(slot);
                }
                Some(old)
            })
            .collect();
        *rendered = kept_rendered;
        self.stale = stale;
        self.pending.clear();
        self.asked.clear();
        self.shown = sources
            .iter()
            .enumerate()
            .filter_map(|(slot, old)| Some((slot, *self.shown.get(old.as_ref()?)?)))
            .collect();
        self.generation += 1;
        self.keys = keys;
        self.scale = scale;
        sources
    }

    /// Forgets everything: the next layout starts from blank slots (a new
    /// document — same slot numbers, different pages).
    fn reset(&mut self, rendered: &mut HashSet<usize>) {
        self.relayout(Vec::new(), 0.0, rendered);
    }

    /// The requests made so far are not coming, or come from what the document
    /// was: they have to be made again.
    fn ask_again(&mut self) {
        self.pending.clear();
        self.generation += 1;
    }

    /// Decides what to do for a view showing `visible`, keeping `keep`
    /// (visible ± margin) alive. Returns the slots to request now — nearest
    /// the middle of the viewport first, already marked pending — and the
    /// slots to blank because they scrolled out of `keep`.
    fn plan(
        &mut self,
        rendered: &mut HashSet<usize>,
        visible: &std::ops::Range<usize>,
        keep: &std::ops::Range<usize>,
    ) -> (Vec<usize>, Vec<usize>) {
        self.pending.retain(|slot| keep.contains(slot));

        let middle = (visible.start + visible.end) / 2;
        let mut wanted: Vec<usize> = keep
            .clone()
            .filter(|slot| !rendered.contains(slot) && !self.pending.contains(slot))
            .collect();
        wanted.sort_by_key(|slot| slot.abs_diff(middle));
        self.pending.extend(wanted.iter().copied());

        let evicted: Vec<usize> = rendered
            .iter()
            .chain(self.stale.iter())
            .copied()
            .filter(|slot| !keep.contains(slot))
            .collect();
        for slot in &evicted {
            rendered.remove(slot);
            self.stale.remove(slot);
            self.shown.remove(slot);
        }
        (wanted, evicted)
    }

    /// Before [`Self::plan`], says at which scale each slot is wanted now:
    /// pictures of another one become stand-ins, and requests for another
    /// one are forgotten.
    fn adjust(&mut self, rendered: &mut HashSet<usize>, scales: &HashMap<usize, f64>) {
        for (slot, scale) in scales {
            if self.pending.contains(slot) && self.asked.get(slot) != Some(scale) {
                self.pending.remove(slot);
            }
            if self.shown.get(slot) != Some(scale) && rendered.remove(slot) {
                self.stale.insert(*slot);
            }
        }
        self.asked = scales.clone();
    }

    /// Whether an outcome for `slot` of layout `generation`, drawn at
    /// `scale`, is still wanted; consumes the pending mark.
    fn accept(&mut self, generation: u64, slot: usize, scale: f64) -> bool {
        if generation != self.generation || self.asked.get(&slot).is_some_and(|asked| *asked != scale) {
            return false;
        }
        if !self.pending.remove(&slot) {
            return false;
        }
        self.shown.insert(slot, scale);
        true
    }
}

/// A box being dragged out with the text-box tool.
struct TextBoxDrag {
    /// The page the press landed on (original index) and where it sits.
    page: usize,
    position: usize,
    /// Press and current pointer, in that page's view space (points).
    start: (f64, f64),
    end: (f64, f64),
    /// The press finished another box.
    closing: bool,
}

/// The text box being typed into, before it becomes a pending edit.
struct TextBoxDraft {
    /// Original page index.
    page: usize,
    /// The box in the page's view space **as turned by `rotation`** — the
    /// view the user is typing in.
    rect: pdf_core::PageRect,
    rotation: Rotation,
    /// The words, their looks and the caret.
    content: TextDraft,
    /// What an input method is composing at the caret; not text yet.
    composing: String,
    font_size: f64,
    /// The text box this re-edits (its words were loaded into the typing
    /// box); `None` for a new one.
    replaces: Option<AnnotationTarget>,
}

/// The link the pointer is held over.
#[derive(Clone, PartialEq)]
struct HoveredLink {
    /// The page it is on (original index).
    page: usize,
    link: pdf_core::PdfLink,
}

/// Where the view was before a link took it somewhere: the page at the top
/// of the viewport and how far into it, in that page's view-space points —
/// independent of the zoom and layout at the time, so it survives both.
#[derive(Clone, Copy)]
struct ViewAnchor {
    /// Original page index.
    page: usize,
    offset: f64,
}

/// A destination preview: (page, region x, region y, scale ×100, rotation).
type PreviewKey = (usize, i32, i32, i32, Rotation);

/// How long the pointer must rest on a link before its preview appears:
/// long enough not to flash while the pointer crosses a line of links,
/// short enough to feel immediate.
const LINK_PREVIEW_DELAY: Duration = Duration::from_millis(350);
/// Previews kept for instant re-showing (a citation hovered twice).
const MAX_CACHED_PREVIEWS: usize = 24;
/// Space left above a destination point when a link jumps there, in pixels.
const LINK_JUMP_MARGIN: f64 = 48.0;
/// Places remembered by Back.
const MAX_LINK_HISTORY: usize = 50;
/// How far (pixels) the pointer may travel between press and release and
/// still be a click rather than a drag.
const CLICK_SLOP: f64 = 4.0;

/// A text box or stamp being dragged to a new place, or by one of its
/// handles to a new size.
struct TextBoxMove {
    /// The page it is on: original index and display position.
    page: usize,
    position: usize,
    /// The page rotation the gesture is worked out in: the current view, or
    /// for resizing a text box the one its text reads upright in.
    frame: Rotation,
    /// Where the press landed and where the box was then, both in that
    /// frame.
    start: (f64, f64),
    origin: pdf_core::PageRect,
    /// The handle being pulled, seen in that frame; `None` moves the box.
    handle: Option<Handle>,
    /// The pending annotation being moved — `None` until the pointer has travelled
    /// far enough to call it a drag (a click must not rewrite anything).
    moving: Option<AnnotationTarget>,
}

/// How far (points) the pointer must travel before a press on a text box
/// becomes a move rather than a click.
const MOVE_THRESHOLD: f64 = 3.0;

/// Everything the continuous-scroll view derives from the app state.
struct ViewCache {
    /// OS side-effect backend (dialogs, clipboard, external open, print).
    desktop: Rc<dyn Desktop>,
    /// Rasterizes pages off the UI thread (see `render_worker.rs`).
    worker: RenderWorker,
    /// Whether pages are drawn without the graphics card.
    software_renderer: bool,
    canvas_jobs: RenderTracker,
    thumb_jobs: RenderTracker,
    grid_jobs: RenderTracker,
    layout: PageLayout,
    scale: f64,
    /// Screen pixels per logical one, as the layout was made for.
    pixel_ratio: f64,
    rendered: HashSet<usize>,
    slots: Rc<VecModel<PageSlot>>,
    // Thumbnail column (zoom-independent; rebuilt only on document change).
    thumb_layout: PageLayout,
    thumb_rendered: HashSet<usize>,
    thumbs: Rc<VecModel<PageSlot>>,
    // Debounce timers for scroll-triggered rendering (see
    // SCROLL_RENDER_DEBOUNCE). Restarted on every scroll event.
    render_timer: Timer,
    thumb_render_timer: Timer,
    // Where the current selection drag started, in viewport coordinates.
    selection_anchor: Option<(f64, f64)>,
    // Text-box tool: the box being dragged out, and the one being typed in.
    text_box_drag: Option<TextBoxDrag>,
    text_box_editing: Option<TextBoxDraft>,
    // Select tool: the text box being dragged to a new place.
    text_box_move: Option<TextBoxMove>,
    /// A stamp being placed (press and current pointer, like a text box).
    stamp_drag: Option<TextBoxDrag>,
    /// Each placed picture as a UI image, found by identity.
    stamp_images: Vec<(Arc<pdf_core::StampPicture>, Image)>,
    /// What the arrows are moving.
    arranging: Option<Arranging>,
    // Links (Select tool): what the pointer rests on, where it was, the
    // timer that turns resting into a preview, the preview being rendered
    // (the serial tells a stale outcome from the current one), previews
    // already rendered, and the Back / Forward stacks.
    link_hover: Option<HoveredLink>,
    link_hover_at: (f64, f64),
    link_preview_timer: Timer,
    link_preview_serial: u64,
    link_preview_pending: Option<(PreviewKey, String)>,
    link_previews: HashMap<PreviewKey, Image>,
    link_back: Vec<ViewAnchor>,
    link_forward: Vec<ViewAnchor>,
    // Active thumbnail-reorder drag: (dragged slot, insertion position).
    thumb_drag: Option<(usize, usize)>,
    // Running batch-OCR job, if any (None = idle; dropping it cancels).
    batch_ocr: Option<BatchOcr>,
    /// Documents whose scanned pages have been announced.
    ocr_offered: HashSet<std::path::PathBuf>,
    // Organizer grid (mirrors the thumbnail column: lazy-rendered cells,
    // display order). Rebuilt on entering the mode and on page-set edits.
    grid_layout: GridLayout,
    grid_rendered: HashSet<usize>,
    grid: Rc<VecModel<GridCell>>,
    grid_render_timer: Timer,
    // Active grid-reorder drag: (dragged position, insertion target).
    grid_drag: Option<(usize, usize)>,
    // Decoded replacement images for the staged-swap preview, keyed by the
    // file the user picked (`None` = that file would not decode). Rebuilding
    // the overlay happens on every zoom and relayout, so the decode is
    // memoized rather than repeated. Cleared with the document.
    preview_images: HashMap<std::path::PathBuf, Option<Image>>,
    // Annotations currently hidden in the rendering documents (this one and
    // the render thread's) — the preview of pending deletions. Compared
    // with the app state's list to find what to hide or show next.
    hidden_annotations: HashSet<pdf_core::AnnotationId>,
    /// What the question about the unsaved changes was asked for, until the
    /// document is left or stays.
    leaving: Option<Leaving>,
    /// Who waits for the answer to [`ask_loss`].
    loss_answer: Option<Answer>,
}

impl ViewCache {
    /// Offset the UI adds to content-block coordinates to center them in
    /// the viewport (whose width never drops below the content width).
    fn content_offset(&self, canvas_width: f64) -> f64 {
        (canvas_width.max(self.layout.content_width()) - self.layout.content_width()) / 2.0
    }
}

type SharedViewCache = Rc<RefCell<ViewCache>>;

/// Connects every `AppWindow` callback to its Rust handler.
pub fn wire(
    window: &AppWindow,
    state: SharedAppState,
    initial_document: Option<std::path::PathBuf>,
    desktop: Rc<dyn Desktop>,
) {
    wire_all(window, state, initial_document, desktop);
}

fn wire_all(
    window: &AppWindow,
    state: SharedAppState,
    initial_document: Option<std::path::PathBuf>,
    desktop: Rc<dyn Desktop>,
) -> SharedViewCache {
    let slots = Rc::new(VecModel::default());
    window.set_page_slots(ModelRc::from(slots.clone()));
    let thumbs = Rc::new(VecModel::default());
    window.set_thumbnails(ModelRc::from(thumbs.clone()));
    let grid = Rc::new(VecModel::default());
    window.set_grid_slots(ModelRc::from(grid.clone()));
    // The worker wakes the UI thread through a Slint callback: a `Weak`
    // window is the one handle that may cross threads.
    let weak = window.as_weak();
    let worker = RenderWorker::spawn(move || {
        let _ = weak.upgrade_in_event_loop(|window| window.invoke_render_ready());
    });
    let cache = Rc::new(RefCell::new(ViewCache {
        desktop: desktop.clone(),
        worker,
        canvas_jobs: RenderTracker::default(),
        thumb_jobs: RenderTracker::default(),
        grid_jobs: RenderTracker::default(),
        layout: PageLayout::default(),
        scale: 1.0,
        pixel_ratio: 1.0,
        // It is the one that does not tell when it draws.
        software_renderer: window.window().set_rendering_notifier(|_, _| {}).is_err(),
        rendered: HashSet::new(),
        slots,
        thumb_layout: PageLayout::default(),
        thumb_rendered: HashSet::new(),
        thumbs,
        render_timer: Timer::default(),
        thumb_render_timer: Timer::default(),
        selection_anchor: None,
        text_box_drag: None,
        text_box_editing: None,
        text_box_move: None,
        arranging: None,
        stamp_drag: None,
        stamp_images: Vec::new(),
        link_hover: None,
        link_hover_at: (0.0, 0.0),
        link_preview_timer: Timer::default(),
        link_preview_serial: 0,
        link_preview_pending: None,
        link_previews: HashMap::new(),
        link_back: Vec::new(),
        link_forward: Vec::new(),
        thumb_drag: None,
        batch_ocr: None,
        ocr_offered: HashSet::new(),
        preview_images: HashMap::new(),
        hidden_annotations: HashSet::new(),
        leaving: None,
        loss_answer: None,
        grid_layout: GridLayout::default(),
        grid_rendered: HashSet::new(),
        grid,
        grid_render_timer: Timer::default(),
        grid_drag: None,
    }));

    let weak = window.as_weak();
    let state_ready = state.clone();
    let cache_ready = cache.clone();
    window.on_render_ready(move || {
        if let Some(window) = weak.upgrade() {
            deliver_renders(&window, &state_ready, &cache_ready);
        }
    });

    window.global::<MenuKeys>().on_next_with_letter(|rows, from, letter| {
        let titles: Vec<String> = rows.iter().map(|row| row.title.into()).collect();
        next_with_letter(&titles, from, &letter)
    });
    window.global::<MenuKeys>().on_next_name_with_letter(|names, from, letter| {
        let names: Vec<String> = names.iter().map(Into::into).collect();
        next_with_letter(&names, from, &letter)
    });
    wire_properties(window, state.clone(), desktop);
    wire_open_dialog(window, state.clone(), cache.clone());
    wire_navigation(window, state.clone(), cache.clone());
    wire_zoom(window, state.clone(), cache.clone());
    wire_thumbnails(window, state.clone(), cache.clone());
    wire_reorder(window, state.clone(), cache.clone());
    wire_page_edits(window, state.clone(), cache.clone());
    wire_extract(window, state.clone(), cache.clone());
    wire_encrypt(window, state.clone(), cache.clone());
    wire_restrictions(window, state.clone(), cache.clone());
    wire_signatures(window, state.clone());
    wire_signature_stamps(window, state.clone(), cache.clone());
    wire_forms(window, state.clone(), cache.clone());
    wire_merge(window, state.clone(), cache.clone());
    wire_ocr(window, state.clone(), cache.clone());
    wire_outline(window, state.clone(), cache.clone());
    wire_bookmarks(window, state.clone(), cache.clone());
    wire_search(window, state.clone(), cache.clone());
    wire_recent_files(window, state.clone(), cache.clone());
    wire_tools(window, state.clone(), cache.clone());
    wire_selection(window, state.clone(), cache.clone());
    wire_highlights(window, state.clone(), cache.clone());
    wire_text_edit(window, state.clone(), cache.clone());
    wire_image_edit(window, state.clone(), cache.clone());
    wire_print(window, state.clone(), cache.clone());
    let weak = window.as_weak();
    let (state_texts, cache_texts) = (state.clone(), cache.clone());
    window.on_texts_changed(move || {
        if let Some(window) = weak.upgrade() {
            renew_texts(&window, &state_texts, &cache_texts);
        }
    });
    wire_page_items(window, state.clone(), cache.clone());
    wire_text_boxes(window, state.clone(), cache.clone());
    wire_links(window, state.clone(), cache.clone());
    wire_close(window, state.clone(), cache.clone());
    wire_signed_warning(window, state.clone(), cache.clone());
    wire_redo(window, state.clone(), cache.clone());
    wire_export(window, state.clone(), cache.clone());
    wire_presentation(window, state.clone(), cache.clone());
    wire_organizer(window, state.clone(), cache.clone());
    wire_spread(window, state.clone(), cache.clone());
    wire_rotation(window, state.clone(), cache.clone());
    wire_password(window, state.clone(), cache.clone());
    wire_scrolling(window, state.clone(), cache.clone());

    // The start screen shows the recents loaded from disk right away;
    // the OCR language picker starts on the persisted selection.
    refresh_recent_files(window, &state);
    refresh_ocr_languages(window, &state);

    // `openpdfreader file.pdf` — what "Open with" in a file manager runs.
    if let Some(path) = initial_document {
        open_document_at(window, &state, &cache, &path);
    }
    cache
}

/// The next menu row after `from` (-1: none yet), going round, whose title
/// starts with `letter`; -1 when there is none.
fn next_with_letter(titles: &[String], from: i32, letter: &str) -> i32 {
    let letter = letter.to_lowercase();
    if letter.trim().is_empty() {
        return -1;
    }
    let start = usize::try_from(from + 1).unwrap_or(0);
    (0..titles.len())
        .map(|step| (start + step) % titles.len())
        .find(|&index| titles[index].to_lowercase().starts_with(&letter))
        .and_then(|index| i32::try_from(index).ok())
        .unwrap_or(-1)
}

fn wire_recent_files(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    let weak = window.as_weak();
    let state_open = state.clone();
    window.on_recent_file_clicked(move |index| {
        let Some(window) = weak.upgrade() else { return };
        if index < 0 {
            return;
        }
        let Some(path) = state_open
            .borrow()
            .recent_files()
            .get(index as usize)
            .map(|entry| entry.path.clone())
        else {
            return;
        };
        leave_document(&window, &state_open, &cache, Leaving::Open(path));
    });

    // Offered with the error when a recent file is no longer there.
    let weak = window.as_weak();
    let state_forget = state.clone();
    window.on_forget_recent(move |path| {
        let Some(window) = weak.upgrade() else { return };
        state_forget.borrow_mut().remove_recent(Path::new(path.as_str()));
        refresh_recent_files(&window, &state_forget);
    });

    // Hover 📌 on a recent row: pin it to the top of the list / unpin.
    let weak = window.as_weak();
    window.on_recent_pin_toggled(move |index| {
        let Some(window) = weak.upgrade() else { return index };
        if index < 0 {
            return index;
        }
        let Some(path) = state
            .borrow()
            .recent_files()
            .get(index as usize)
            .map(|entry| entry.path.clone())
        else {
            return index;
        };
        state.borrow_mut().toggle_recent_pin(&path);
        refresh_recent_files(&window, &state);
        let moved = state.borrow().recent_files().iter().position(|entry| entry.path == path);
        moved.and_then(|position| i32::try_from(position).ok()).unwrap_or(-1)
    });
}

/// What the open document is left for.
#[derive(Clone, Debug, PartialEq)]
enum Leaving {
    Close,
    /// For another document.
    Open(std::path::PathBuf),
}

/// Leaves the open document, after asking what to do with changes that are
/// not saved yet. **Every way of opening a document goes through here**,
/// except for the copy that a save has just made.
fn leave_document(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, leaving: Leaving) {
    // A document chosen while this one is being written waits for that.
    if !window.get_writing().is_empty() {
        let (weak, state, cache) = (window.as_weak(), state.clone(), cache.clone());
        Timer::single_shot(BATCH_OCR_POLL, move || {
            if let Some(window) = weak.upgrade() {
                leave_document(&window, &state, &cache, leaving);
            }
        });
        return;
    }
    // What is being typed is a change too.
    commit_text_box(window, state, cache);
    if !state.borrow().has_unsaved_edits() {
        leave_now(window, state, cache, leaving);
        return;
    }
    window.set_close_next(match &leaving {
        Leaving::Close => Default::default(),
        Leaving::Open(path) => file_name_of(path).into(),
    });
    cache.borrow_mut().leaving = Some(leaving);
    window.set_close_prompt(true);
}

fn leave_now(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, leaving: Leaving) {
    match leaving {
        Leaving::Close => {
            let _ = window.hide();
        }
        // Until the other one is open, this one stays, with its changes.
        Leaving::Open(path) => open_document_at(window, state, cache, &path),
    }
}

/// Opens `path`, a copy or a new version of the open document, which may have
/// its password.
fn open_saved(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, path: &Path) {
    let (password, unlocked) = state
        .borrow()
        .document()
        .map(|document| (document.password().map(str::to_owned), document.is_unlocked()))
        .unwrap_or_default();
    let opened = match &password {
        Some(password) => Document::open_with_password(path, password),
        None => Document::open(path),
    };
    match opened {
        Ok(mut document) => {
            if unlocked {
                document.keep_unlocked();
            }
            install_document(window, state, cache, document);
        }
        Err(_) => open_document_at(window, state, cache, path),
    }
}

/// Whether the open document does not allow something, which the user is told.
fn refused(window: &AppWindow, state: &SharedAppState, need: Need) -> bool {
    let allowed = state.borrow().may(need);
    if !allowed {
        window.invoke_refuse(need as i32);
    }
    !allowed
}

/// Shows what the open document allows now.
fn refresh_restrictions(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let allowed = state.borrow().allowed();
    let limits = window.global::<crate::Restrictions>();
    limits.set_no_print(!Need::Print.met_by(&allowed));
    limits.set_coarse_print(allowed.print && !allowed.print_sharp);
    limits.set_no_copy(!Need::Copy.met_by(&allowed));
    limits.set_no_change(!Need::Change.met_by(&allowed));
    limits.set_no_pages(!Need::Pages.met_by(&allowed));
    limits.set_no_comment(!Need::Comment.met_by(&allowed));
    limits.set_no_forms(!Need::FillForms.met_by(&allowed));
    limits.set_limited(!Need::Everything.met_by(&allowed));
    let tool = state.borrow().tool();
    if needs_comment(tool) && !allowed.comment {
        select_tool(window, state, cache, Tool::SelectText);
    }
}

/// The password that lifts the limits, and the choice of ignoring them.
fn wire_restrictions(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    state.borrow_mut().respect_restrictions(window.get_respect_restrictions());
    let weak = window.as_weak();
    let (state_unlock, cache_unlock) = (state.clone(), cache.clone());
    window.on_unlock_submitted(move |password| {
        let Some(window) = weak.upgrade() else { return };
        let unlocked = state_unlock.borrow_mut().unlock(&password);
        match unlocked {
            Ok(true) => {
                window.set_unlock_prompt(false);
                window.set_unlock_error(false);
                refresh_restrictions(&window, &state_unlock, &cache_unlock);
                refresh_annotation_selection(&window, &state_unlock, &cache_unlock);
                window.notify(texts(&window).invoke_unlocked());
            }
            Ok(false) => window.set_unlock_error(true),
            Err(error) => {
                window.set_unlock_prompt(false);
                window.notify_error(reason(&texts(&window), &error));
            }
        }
    });

    let weak = window.as_weak();
    window.on_restrictions_changed(move || {
        let Some(window) = weak.upgrade() else { return };
        // A box being typed was allowed when it was started.
        commit_text_box(&window, &state, &cache);
        state.borrow_mut().respect_restrictions(window.get_respect_restrictions());
        refresh_restrictions(&window, &state, &cache);
        refresh_annotation_selection(&window, &state, &cache);
    });
}

/// Opens `path` and, on success, resets the whole view to its first page.
/// The changes of the open document are gone: see [`leave_document`].
fn open_document_at(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, path: &Path) {
    match Document::open(path) {
        Ok(document) => install_document(window, state, cache, document),
        // Encrypted: hold the path and prompt for a password (see wire_password).
        Err(AppError::Pdf(pdf_core::PdfError::PasswordRequired)) => {
            prompt_for_password(window, state, path, false);
        }
        Err(error) => show_open_error(window, state, path, &error),
    }
}

/// Says that `path` did not open, and why. The recent list keeps it: a drive
/// may only be unplugged, so forgetting it is the user's choice.
fn show_open_error(window: &AppWindow, state: &SharedAppState, path: &Path, error: &AppError) {
    let recent = state.borrow().recent_files().iter().any(|entry| entry.path == path);
    let reason = match error.open_failure() {
        OpenFailure::Missing => 0,
        OpenFailure::Unreadable => 1,
        OpenFailure::Forbidden => 2,
    };
    window.invoke_show_open_error(
        reason,
        file_name_of(path).into(),
        path.display().to_string().into(),
        recent,
    );
}

/// Retries opening the pending encrypted document with `password`; on a
/// wrong password the prompt stays up with an error, on success the
/// document opens and the prompt closes.
fn open_document_with_password(
    window: &AppWindow,
    state: &SharedAppState,
    cache: &SharedViewCache,
    password: &str,
) {
    let Some(path) = state.borrow().password_pending().map(Path::to_path_buf) else {
        return;
    };
    match Document::open_with_password(&path, password) {
        Ok(document) => {
            window.set_password_prompt(false);
            state.borrow_mut().set_password_pending(None);
            install_document(window, state, cache, document);
        }
        // Wrong password: keep the prompt, flag the retry.
        Err(AppError::Pdf(pdf_core::PdfError::PasswordRequired)) => {
            prompt_for_password(window, state, &path, true);
        }
        Err(error) => {
            window.set_password_prompt(false);
            state.borrow_mut().set_password_pending(None);
            show_open_error(window, state, &path, &error);
        }
    }
}

/// Raises the password overlay for `path` (`retry` = a previous attempt
/// was wrong), stashing the path so the submit handler can retry.
fn prompt_for_password(window: &AppWindow, state: &SharedAppState, path: &Path, retry: bool) {
    state
        .borrow_mut()
        .set_password_pending(Some(path.to_path_buf()));
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    window.set_password_prompt_name(name.into());
    window.set_password_error(retry);
    window.set_password_prompt(true);
}

/// Installs a freshly opened document into the view (shared by the plain
/// and password-unlocked open paths).
fn install_document(
    window: &AppWindow,
    state: &SharedAppState,
    cache: &SharedViewCache,
    document: Document,
) {
    window.invoke_clear_open_error();
    window.set_page_lowered(0.0);
    window.set_weak_protection(document.protection().is_some_and(|protection| protection.weak));
    // A new document always starts in the regular reading view.
    if window.get_presentation() {
        window.set_presentation(false);
        window.window().set_fullscreen(false);
    }
    window.set_organizer(false);
    // A batch running on the previous document dies with it; the
    // in-flight worker's result lands on a closed channel.
    cache.borrow_mut().batch_ocr = None;
    cache.borrow_mut().grid_drag = None;
    // The previous document's staged swaps are gone with it.
    cache.borrow_mut().preview_images.clear();
    {
        // Slot numbers mean different pages now: nothing may be carried
        // over, and the render thread needs its own copy of the document.
        let mut cache_ref = cache.borrow_mut();
        let cache_ref = &mut *cache_ref;
        cache_ref.canvas_jobs.reset(&mut cache_ref.rendered);
        cache_ref.thumb_jobs.reset(&mut cache_ref.thumb_rendered);
        cache_ref.grid_jobs.reset(&mut cache_ref.grid_rendered);
        cache_ref.worker.open(document.path(), document.password());
        // A box being dragged or typed belonged to the previous document.
        cache_ref.text_box_drag = None;
        cache_ref.text_box_editing = None;
        cache_ref.text_box_move = None;
        cache_ref.stamp_drag = None;
        cache_ref.stamp_images.clear();
        // Links, previews and the way back all belonged to the old document.
        cache_ref.link_hover = None;
        cache_ref.link_previews.clear();
        cache_ref.link_back.clear();
        cache_ref.link_forward.clear();
        // Freshly opened rendering documents hide nothing.
        cache_ref.hidden_annotations.clear();
    }
    window.set_font_picker_open(false);
    window.set_textbox_editing(false);
    window.set_textbox_outline(ModelRc::default());
    window.set_stamp_draft(ModelRc::default());
    clear_link_hover(window, cache);
    refresh_link_history(window, cache);
    state.borrow_mut().set_document(document);
    window.set_unlock_prompt(false);
    window.set_unlock_error(false);
    refresh_restrictions(window, state, cache);
    window.set_scroll_y(0.0);
    window.set_thumbs_scroll_y(0.0);
    refresh_view(window, state, cache);
    refresh_thumbnails(window, state, cache);
    refresh_outline(window, state);
    refresh_bookmarks(window, state);
    refresh_recent_files(window, state);
    refresh_batch_ui(window, state, cache);
    refresh_signatures(window, state);
    window.notify("");
    window.notify_error("");
    window.invoke_offer_back(0);
    offer_ocr(window, state, cache);

    // List the form fields (positions + values) once, so the in-canvas
    // widgets can be built; overlay geometry is rebuilt with the view.
    let form_fields = {
        let state_ref = state.borrow();
        match state_ref.document() {
            Some(document) if document.has_form_fields() => {
                pdf_write::list_fields(document.path(), document.password())
                    .unwrap_or_default()
            }
            _ => Vec::new(),
        }
    };
    state.borrow_mut().set_form_fields(form_fields);
    refresh_form_widgets(window, state, cache);

    // List the images (identity + placement) once, so a click can be
    // hit-tested against them; the outline is rebuilt with the view.
    let images = {
        let state_ref = state.borrow();
        match state_ref.document() {
            Some(document) => {
                pdf_write::list_images(document.path(), document.password()).unwrap_or_default()
            }
            None => Vec::new(),
        }
    };
    state.borrow_mut().set_images(images);
    refresh_image_selection(window, state, cache);

    // And the annotations already in the file, so a click can select one.
    let annotations = {
        let state_ref = state.borrow();
        match state_ref.document() {
            Some(document) => pdf_write::list_annotations(document.path(), document.password())
                .unwrap_or_default(),
            None => Vec::new(),
        }
    };
    state.borrow_mut().set_annotations(annotations);
    refresh_annotation_selection(window, state, cache);
}

/// Tells, once per document, that some pages are pictures of text.
fn offer_ocr(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let state_ref = state.borrow();
    let offer = match state_ref.document() {
        Some(document) if document.image_only_count() > 0 && state_ref.may(Need::Change) => {
            cache
                .borrow_mut()
                .ocr_offered
                .insert(document.path().to_path_buf())
                .then(|| texts(window).invoke_scanned_pages(document.image_only_count() as i32))
        }
        _ => None,
    };
    window.set_ocr_notice(offer.unwrap_or_default());
}

/// Brings what is on screen in line with the pending text edits, undone ones
/// included: both rendering documents become a copy with those edits made (or
/// the file again), and the pages that differ are marked out of date. Cheap when
/// nothing changed, so it runs on every view refresh.
fn sync_text_edits(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) -> Result<(), AppError> {
    let before = match state.borrow().document() {
        Some(document) => document.shown_text_edits().to_vec(),
        None => return Ok(()),
    };
    if !state.borrow_mut().show_text_edits()? {
        return Ok(());
    }
    let (annotations, images) = {
        let state_ref = state.borrow();
        let Some(document) = state_ref.document() else { return Ok(()) };
        let mut cache_ref = cache.borrow_mut();
        let cache_ref = &mut *cache_ref;
        let (path, password) = document.shown_file();
        cache_ref.worker.open(&path, password);
        // New documents know nothing of what was set in the ones before.
        for FormFill { name, value } in state_ref.pending_form_values() {
            document.set_form_field(&name, &value);
            cache_ref.worker.set_form_field(&name, &value);
        }
        cache_ref.hidden_annotations.clear();
        cache_ref.link_previews.clear();
        let after = document.shown_text_edits();
        let same = before.iter().zip(after).take_while(|(before, after)| before == after).count();
        let changed: HashSet<usize> =
            before[same..].iter().chain(&after[same..]).map(|edit| edit.page).collect();
        for (rendered, tracker) in [
            (&mut cache_ref.rendered, &mut cache_ref.canvas_jobs),
            (&mut cache_ref.thumb_rendered, &mut cache_ref.thumb_jobs),
            (&mut cache_ref.grid_rendered, &mut cache_ref.grid_jobs),
        ] {
            tracker.ask_again();
            for position in changed.iter().filter_map(|&page| state_ref.order_position(page)) {
                if rendered.remove(&position) {
                    tracker.stale.insert(position);
                }
            }
        }
        (
            pdf_write::list_annotations(&path, password).unwrap_or_default(),
            pdf_write::list_images(&path, password).unwrap_or_default(),
        )
    };
    // They may have moved with their line.
    state.borrow_mut().relist(annotations, images);
    clear_link_hover(window, cache);
    render_visible_thumbnails(window, state, cache);
    if window.get_organizer() {
        render_visible_grid(window, state, cache);
    }
    Ok(())
}

/// Brings the rendering documents in line with the pending deletions: an
/// annotation marked for removal is hidden (in this thread's document and
/// the render thread's), one whose removal was undone is shown again, and
/// the pages they sit on are marked out of date so they are drawn afresh.
/// Returns whether anything changed. Cheap when nothing did, so it runs on
/// every view refresh — which is how undo and redo reach it.
fn sync_hidden_annotations(state: &SharedAppState, cache: &SharedViewCache) -> bool {
    let state_ref = state.borrow();
    let Some(document) = state_ref.document() else {
        return false;
    };
    let mut wanted: HashSet<pdf_core::AnnotationId> =
        state_ref.pending_deleted_annotations().iter().copied().collect();
    // The box being typed again stands in for the one in the file.
    if let Some(TextBoxDraft { replaces: Some(AnnotationTarget::Existing(id)), .. }) =
        &cache.borrow().text_box_editing
    {
        wanted.insert(*id);
    }
    let mut cache_ref = cache.borrow_mut();
    let cache_ref = &mut *cache_ref;
    if wanted == cache_ref.hidden_annotations {
        return false;
    }
    for annotation in state_ref.annotations() {
        let hide = wanted.contains(&annotation.id);
        if hide == cache_ref.hidden_annotations.contains(&annotation.id) {
            continue;
        }
        document.set_annotation_hidden(annotation, hide);
        cache_ref.worker.set_annotation_hidden(annotation, hide);
        // The pictures of that page are out of date in every view; keep
        // them on screen until the fresh ones land.
        if let Some(position) = state_ref.order_position(annotation.page) {
            for (rendered, tracker) in [
                (&mut cache_ref.rendered, &mut cache_ref.canvas_jobs),
                (&mut cache_ref.thumb_rendered, &mut cache_ref.thumb_jobs),
                (&mut cache_ref.grid_rendered, &mut cache_ref.grid_jobs),
            ] {
                if rendered.remove(&position) {
                    tracker.stale.insert(position);
                }
            }
        }
    }
    cache_ref.hidden_annotations = wanted;
    true
}

/// Selects the annotation under a click (content coordinates), or clears
/// the selection when the click hit none.
fn pick_annotation_at(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, x: f64, y: f64) {
    let mapped = {
        let state_ref = state.borrow();
        let cache_ref = cache.borrow();
        match state_ref.document() {
            Some(document) if !cache_ref.layout.is_empty() => {
                let (canvas_width, _) = canvas_size(window);
                let position = cache_ref
                    .layout
                    .page_at_point(x - cache_ref.content_offset(canvas_width), y);
                let original = state_ref.original_page(position);
                document.page_size(original).ok().map(|page_size| {
                    let rotation = state_ref.page_rotation(original);
                    let point = viewport_to_page_point(
                        window, &cache_ref, position, page_size, rotation, x, y,
                    );
                    (original, point)
                })
            }
            _ => None,
        }
    };
    let changed = match mapped {
        Some((page, point)) => state.borrow_mut().select_annotation_at(page, point),
        None => state.borrow_mut().clear_annotation_selection(),
    };
    if changed {
        refresh_annotation_selection(window, state, cache);
    }
}

/// Recomputes the outline of the selected annotation at the current scale
/// and syncs whether there is one (drives the Delete routing and button).
fn refresh_annotation_selection(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let state_ref = state.borrow();
    let cache_ref = cache.borrow();
    let rects: Vec<SelectionRect> = state_ref
        .selected_annotation()
        .and_then(|target| state_ref.annotation_rects(target))
        .and_then(|(page, rects)| {
            let page_size = state_ref.document()?.page_size(page).ok()?;
            let position = state_ref.order_position(page)?;
            let placement = cache_ref.layout.placement(position);
            let rotation = state_ref.page_rotation(page);
            let scale = cache_ref.scale;
            Some(
                rects
                    .into_iter()
                    .map(|rect| {
                        let rect = rotation.apply_to_rect(rect, page_size);
                        SelectionRect {
                            x: (placement.x + rect.x * scale) as f32,
                            y: (placement.y + rect.y * scale) as f32,
                            width: (rect.width * scale) as f32,
                            height: (rect.height * scale) as f32,
                        }
                    })
                    .collect(),
            )
        })
        .unwrap_or_default();
    // What the contextual row offers depends on what is selected: text
    // markup can be recoloured (its kind's palette), a text box re-edited.
    let kind = state_ref
        .selected_annotation()
        .filter(|_| !rects.is_empty() && state_ref.may(Need::Comment))
        .and_then(|target| state_ref.annotation_kind(target));
    let (kind_index, swatches, color_index) = match kind {
        Some(pdf_core::AnnotationKind::Markup(markup_kind)) => {
            let colors = palette(markup_kind);
            let current = state_ref
                .selected_markup_color()
                .and_then(|color| colors.iter().position(|&known| known == color))
                .and_then(|index| i32::try_from(index).ok())
                .unwrap_or(-1);
            (1, colors.to_vec(), current)
        }
        Some(pdf_core::AnnotationKind::FreeText) => (2, Vec::new(), -1),
        // Only a stamp of this session can be resized; one in the file can
        // just be removed, which every selected annotation offers.
        Some(pdf_core::AnnotationKind::Stamp)
            if matches!(state_ref.selected_annotation(), Some(AnnotationTarget::PendingStamp(_))) =>
        {
            (3, Vec::new(), -1)
        }
        Some(pdf_core::AnnotationKind::Stamp) => (0, Vec::new(), -1),
        None => (0, Vec::new(), -1),
    };
    if let Some(pdf_core::AnnotationKind::Markup(markup_kind)) = kind {
        let index = MARKUP_KINDS.iter().position(|&known| known == markup_kind).unwrap_or(0);
        window.set_annotation_markup_kind(i32::try_from(index).unwrap_or(0));
    }
    window.set_annotation_kind(kind_index);
    if let Some(palette) = changed_palette(window, &window.get_annotation_palette(), &swatches) {
        window.set_annotation_palette(palette);
    }
    window.set_annotation_color_index(color_index);
    let resize_handles: Vec<ResizeHandle> = resizable_annotation(&state_ref, &cache_ref)
        .map(|(rect, corners_only)| handles(rect, corners_only))
        .unwrap_or_default()
        .into_iter()
        .map(|(_, (x, y))| ResizeHandle {
            x: x as f32,
            y: y as f32,
        })
        .collect();
    let resize_handles_empty = resize_handles.is_empty();
    window.set_resize_handles(ModelRc::from(Rc::new(VecModel::from(resize_handles))));
    window.set_annotation_movable(!resize_handles_empty);
    window.set_annotation_selected(!rects.is_empty());
    if rects.is_empty() {
        window.set_selected_item("".into());
    }
    window.set_annotation_bounds(bounds_of(&rects));
    window.set_annotation_selection(ModelRc::from(Rc::new(VecModel::from(rects))));
    drop(state_ref);
    drop(cache_ref);
    if !window.get_annotation_selected() && matches!(cache.borrow().arranging, Some(Arranging::Selected { .. })) {
        stop_arranging(window, cache);
    }
    // The text controls show the selected box's size and colour.
    refresh_text_box_settings(window, state, cache);
}

/// Select tool, press: when it lands on a text box, select the box and arm
/// a move (a drag from here carries the box along; a plain click just
/// leaves it selected). Returns whether the press was taken — if not, it
/// starts a text selection as usual.
fn text_box_move_pressed(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, x: f64, y: f64) -> bool {
    let Some((position, page, view_point)) =
        text_box_point(window, &state.borrow(), &cache.borrow(), None, x, y)
    else {
        return false;
    };
    let armed = {
        let mut state_ref = state.borrow_mut();
        let Some(page_size) = state_ref
            .document()
            .and_then(|document| document.page_size(page).ok())
        else {
            return false;
        };
        let rotation = state_ref.page_rotation(page);
        let page_point = rotation.unapply_to_point(view_point, page_size);
        let previous = state_ref.selected_annotation();
        state_ref.select_annotation_at(page, page_point);
        let target = state_ref.selected_annotation();
        let is_text_box = target
            .and_then(|target| state_ref.annotation_kind(target))
            .is_some_and(|kind| kind == pdf_core::AnnotationKind::FreeText);
        // A stamp already in the file is only picked, on release: it may be
        // a page-wide watermark, with text to select under it.
        let is_stamp = matches!(target, Some(AnnotationTarget::PendingStamp(_)));
        if !is_text_box && !is_stamp {
            // Markup (or nothing) under the press: a drag selects text, and
            // a click picks the markup on release — put things back.
            state_ref.set_selected_annotation(previous);
            return false;
        }
        // A box the writer could not reproduce stays selectable (to delete
        // it) but cannot be moved.
        target
            .filter(|&target| is_stamp || state_ref.free_text_of(target).is_some())
            .and_then(|target| state_ref.annotation_rects(target))
            .and_then(|(_, rects)| rects.first().copied())
            .map(|rect| TextBoxMove {
                page,
                position,
                frame: rotation,
                handle: None,
                start: view_point,
                origin: rotation.apply_to_rect(rect, page_size),
                moving: None,
            })
    };
    if armed.is_none() {
        window.notify(texts(window).invoke_fixed_text_box());
    }
    cache.borrow_mut().text_box_move = armed;
    state.borrow_mut().clear_selection();
    cache.borrow_mut().selection_anchor = None;
    rebuild_selection_overlay(window, state, cache);
    refresh_annotation_selection(window, state, cache);
    true
}

/// The selected annotation as shown (rectangle in content pixels) when it can
/// be resized, and whether it only has corner handles: a pending stamp, or a
/// text box this computer can write.
fn resizable_annotation(state: &AppState, cache: &ViewCache) -> Option<(pdf_core::PageRect, bool)> {
    let target = state.selected_annotation().filter(|_| state.may(Need::Comment))?;
    let corners_only = match target {
        AnnotationTarget::PendingStamp(_) => true,
        _ => {
            state.free_text_of(target)?;
            false
        }
    };
    let (page, rects) = state.annotation_rects(target)?;
    let page_size = state.document()?.page_size(page).ok()?;
    let placement = cache.layout.placement(state.order_position(page)?);
    let rect = state.page_rotation(page).apply_to_rect(*rects.first()?, page_size);
    let scale = cache.scale;
    let shown = pdf_core::PageRect {
        x: placement.x + rect.x * scale,
        y: placement.y + rect.y * scale,
        width: rect.width * scale,
        height: rect.height * scale,
    };
    Some((shown, corners_only))
}

/// The resize handle at a viewport point, as seen on screen.
fn resize_handle_at(window: &AppWindow, state: &AppState, cache: &ViewCache, x: f64, y: f64) -> Option<Handle> {
    let (rect, corners_only) = resizable_annotation(state, cache)?;
    let (canvas_width, _) = canvas_size(window);
    handle_at(rect, corners_only, (x - cache.content_offset(canvas_width), y))
}

/// A viewport point on the page at `position`, in the page as it looks when
/// turned by `frame` (rather than by its current rotation).
fn point_in_frame(
    window: &AppWindow,
    state: &AppState,
    cache: &ViewCache,
    position: usize,
    frame: Rotation,
    x: f64,
    y: f64,
) -> Option<(f64, f64)> {
    let (_, page, point) = text_box_point(window, state, cache, Some(position), x, y)?;
    let page_size = state.document()?.page_size(page).ok()?;
    let (x, y) = state.page_rotation(page).unapply_to_point(point, page_size);
    let point = pdf_core::PageRect { x, y, width: 0.0, height: 0.0 };
    let point = frame.apply_to_rect(point, page_size);
    Some((point.x, point.y))
}

/// Press on a handle of the selected text box or stamp: arm a resize.
/// `false` when no handle is there.
fn resize_pressed(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, x: f64, y: f64) -> bool {
    let armed = {
        let (state_ref, cache_ref) = (state.borrow(), cache.borrow());
        resize_handle_at(window, &state_ref, &cache_ref, x, y).and_then(|handle| {
            let target = state_ref.selected_annotation()?;
            let (page, rects) = state_ref.annotation_rects(target)?;
            let page_size = state_ref.document()?.page_size(page).ok()?;
            let position = state_ref.order_position(page)?;
            let view = state_ref.page_rotation(page);
            // Lines run along the text's own direction, wherever the page has
            // been turned since: work where they run left to right.
            let frame = state_ref.free_text_of(target).map_or(view, |free_text| free_text.rotation);
            let start = point_in_frame(window, &state_ref, &cache_ref, position, frame, x, y)?;
            Some(TextBoxMove {
                page,
                position,
                frame,
                start,
                origin: frame.apply_to_rect(*rects.first()?, page_size),
                handle: Some(handle.seen_after_turning(view.degrees() - frame.degrees())),
                moving: None,
            })
        })
    };
    let pressed = armed.is_some();
    if pressed {
        cache.borrow_mut().text_box_move = armed;
    }
    pressed
}

/// Select tool, drag with a text box armed: carry the box along, or pull the
/// handle that was pressed, inside its page. The first real movement records the undo step (and, for a box
/// already in the file, swaps it for a pending copy).
fn text_box_move_dragged(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, x: f64, y: f64) -> bool {
    let (position, page, frame, start, origin, handle, moving) =
        match cache.borrow().text_box_move.as_ref() {
            Some(drag) => (
                drag.position, drag.page, drag.frame, drag.start, drag.origin, drag.handle, drag.moving,
            ),
            None => return false,
        };
    let Some(point) = point_in_frame(window, &state.borrow(), &cache.borrow(), position, frame, x, y)
    else {
        return true;
    };
    let delta = (point.0 - start.0, point.1 - start.1);

    let target = match moving {
        Some(target) => target,
        None => {
            if delta.0.abs() < MOVE_THRESHOLD && delta.1.abs() < MOVE_THRESHOLD {
                return true;
            }
            let Some(target) = state.borrow_mut().begin_move_selected() else {
                cache.borrow_mut().text_box_move = None;
                return true;
            };
            if let Some(drag) = cache.borrow_mut().text_box_move.as_mut() {
                drag.moving = Some(target);
            }
            // A box from the file was just retired in favour of a pending
            // copy: hide the original natively and draw the copy.
            refresh_view(window, state, cache);
            target
        }
    };

    let moved = {
        let state_ref = state.borrow();
        state_ref
            .document()
            .and_then(|document| document.page_size(page).ok())
            .and_then(|page_size| {
                let view_size = frame.apply_to_size(page_size);
                let in_frame = match (handle, target) {
                    (None, _) => fit_in_view(
                        pdf_core::PageRect {
                            x: origin.x + delta.0,
                            y: origin.y + delta.1,
                            ..origin
                        },
                        view_size,
                    ),
                    (Some(handle), AnnotationTarget::PendingFreeText(index)) => {
                        let free_text = state_ref.pending_free_texts().get(index)?;
                        let fonts = state_ref.text_fonts();
                        resized_text_box(origin, handle, delta, view_size, |width| {
                            fonts
                                .layout(&free_text.text, &free_text.runs, free_text.font_size, width)
                                .height()
                        })?
                    }
                    (Some(handle), _) => resized_stamp(origin, handle, delta, view_size),
                };
                Some(view_rect_to_page(in_frame, page_size, frame))
            })
    };
    if let Some(rect) = moved {
        state.borrow_mut().move_pending(target, rect);
        rebuild_free_text_overlay(window, state, cache);
        rebuild_stamp_overlay(window, state, cache);
        refresh_annotation_selection(window, state, cache);
    }
    true
}

/// Opens the typing box on the selected text box, loaded with its words —
/// "Edit text" in the toolbar, or a double click on the box.
fn reedit_selected_text_box(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    commit_text_box(window, state, cache);
    let draft = {
        let state_ref = state.borrow();
        let Some(target) = state_ref.selected_annotation() else {
            return;
        };
        if state_ref.annotation_kind(target) != Some(pdf_core::AnnotationKind::FreeText) {
            return;
        }
        if refused(window, state, Need::Comment) {
            return;
        }
        let Some(free_text) = state_ref.free_text_of(target) else {
            drop(state_ref);
            window.notify(texts(window).invoke_fixed_text_box());
            return;
        };
        let Some(page_size) = state_ref
            .document()
            .and_then(|document| document.page_size(free_text.page).ok())
        else {
            return;
        };
        // Typed in the view as it is now: a box made before the page was
        // turned reads upright again once re-edited.
        let rotation = state_ref.page_rotation(free_text.page);
        TextBoxDraft {
            page: free_text.page,
            rect: rotation.apply_to_rect(free_text.rect, page_size),
            rotation,
            content: TextDraft::new(free_text.text, free_text.runs),
            composing: String::new(),
            font_size: free_text.font_size,
            replaces: Some(target),
        }
    };
    window.set_textbox_text(draft.content.text().into());
    cache.borrow_mut().text_box_editing = Some(draft);
    cache.borrow_mut().text_box_move = None;
    state.borrow_mut().clear_annotation_selection();
    refresh_annotation_selection(window, state, cache);
    // Hides the box being edited, wherever it is, and places the typing box
    // over it.
    refresh_view(window, state, cache);
}

/// Rebuilds the signatures panel model + toolbar indicator from the open
/// document's validated signatures.
fn refresh_signatures(window: &AppWindow, state: &SharedAppState) {
    let rows: Vec<SignatureRow> = state
        .borrow()
        .document()
        .map(|document| {
            document.signatures().iter().map(|signature| signature_row(&texts(window), signature)).collect()
        })
        .unwrap_or_default();
    window.set_has_signatures(!rows.is_empty());
    window.set_signatures_unconfirmed(state.borrow().document().is_some_and(|document| {
        document.signatures().iter().any(crate::texts::is_unconfirmed)
    }));
    window.set_signatures(ModelRc::from(Rc::new(VecModel::from(rows))));
}

/// Formats one validated signature for the panel: a signer line, a
/// human-readable status with a severity `kind` (1 warning / 2
/// error), and a details line (signing time, issuer, expiry).
fn signature_row(texts: &Texts, signature: &pdf_core::SignatureField) -> SignatureRow {
    let (status, kind) = crate::texts::signature_status(texts, signature);
    let signer = signature
        .signer_name
        .clone()
        .or_else(|| {
            signature
                .certificate
                .as_ref()
                .and_then(|cert| cert.subject_common_name.clone())
        })
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| texts.invoke_unknown_signer().into());

    let mut details: Vec<String> = Vec::new();
    if let Some(signed_at) = &signature.signed_at {
        details.push(texts.invoke_signed_at(signed_at.into()).into());
    }
    if let Some(cert) = &signature.certificate {
        if let Some(issuer) = cert
            .issuer_common_name
            .as_ref()
            .or(cert.issuer_organization.as_ref())
        {
            details.push(texts.invoke_issued_by(issuer.into()).into());
        }
        if let Some(expires) = &cert.expires {
            details.push(texts.invoke_expires(expires.into()).into());
        }
    }

    SignatureRow {
        signer: signer.into(),
        status,
        detail: details.join("  ·  ").into(),
        kind,
    }
}

/// Wires the signatures panel: open on the toolbar button, close on the
/// button / Escape.
fn wire_signatures(window: &AppWindow, state: SharedAppState) {
    let weak = window.as_weak();
    window.on_signatures_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if state.borrow().document().is_some_and(|d| !d.signatures().is_empty()) {
            window.set_signatures_prompt(true);
        }
    });

    let weak = window.as_weak();
    window.on_signatures_closed(move || {
        if let Some(window) = weak.upgrade() {
            window.set_signatures_prompt(false);
        }
    });
}

/// Longest side of a signature preview in the library: twice its box, so it
/// stays sharp on a dense screen without holding whole scans in memory.
const STAMP_PREVIEW_SIZE: u32 = 300;

/// The signature library (Tools ▸ Signature stamps…): list, add, remove.
fn wire_signature_stamps(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // "Place": this is the picture the stamp tool puts on the page now.
    let weak = window.as_weak();
    let state_place = state.clone();
    let cache_place = cache.clone();
    window.on_stamp_chosen(move |name| {
        let Some(window) = weak.upgrade() else { return };
        match choose_stamp(&window, &state_place, &cache_place, &name) {
            Ok(()) => {
                window.invoke_stamps_closed();
                select_tool(&window, &state_place, &cache_place, Tool::Stamp);
            }
            Err(error) => window.set_stamps_message(reason(&texts(&window), &error)),
        }
    });

    // "Smaller" / "Larger" on the selected stamp.
    let weak = window.as_weak();
    let state_resize = state.clone();
    let cache_resize = cache.clone();
    window.on_stamp_resize_requested(move |steps| {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_resize, Need::Comment) {
            return;
        }
        if state_resize.borrow_mut().resize_selected_stamp(STAMP_RESIZE_STEP.powi(steps)) {
            rebuild_stamp_overlay(&window, &state_resize, &cache_resize);
            refresh_annotation_selection(&window, &state_resize, &cache_resize);
            refresh_edit_state(&window, &state_resize);
        }
    });

    let weak = window.as_weak();
    let state_open = state.clone();
    window.on_stamps_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        state_open.borrow_mut().signature_stamps_mut().reload();
        window.set_stamps_message("".into());
        refresh_signature_stamps(&window, &state_open);
        window.set_stamps_prompt(true);
        // Escape closes the panel through the window's key handler.
        window.invoke_focus_document();
    });

    let weak = window.as_weak();
    window.on_stamps_closed(move || {
        let Some(window) = weak.upgrade() else { return };
        window.set_stamps_prompt(false);
        // Drops the previews with the rows.
        window.set_stamps(ModelRc::default());
        window.invoke_focus_document();
    });

    let weak = window.as_weak();
    let state_remove = state.clone();
    let cache_remove = cache.clone();
    window.on_stamp_removed(move |name| {
        let Some(window) = weak.upgrade() else { return };
        let result = state_remove.borrow_mut().signature_stamps_mut().remove(&name);
        let was_active =
            state_remove.borrow().active_stamp().is_some_and(|stamp| stamp.name == name.as_str());
        if result.is_ok() && was_active {
            // Placed copies stay; there is just nothing left to place.
            state_remove.borrow_mut().set_active_stamp(None);
            refresh_active_stamp(&window, &state_remove, &cache_remove);
            if state_remove.borrow().tool() == Tool::Stamp {
                select_tool(&window, &state_remove, &cache_remove, Tool::SelectText);
            }
        }
        window.set_stamps_message(match result {
            Ok(()) => texts(&window).invoke_stamp_removed(name),
            Err(error) => reason(&texts(&window), &error),
        });
        refresh_signature_stamps(&window, &state_remove);
        window.invoke_focus_document();
    });

    let weak = window.as_weak();
    let state_rename = state.clone();
    let cache_rename = cache.clone();
    window.on_stamp_renamed(move |name, new_name| {
        let Some(window) = weak.upgrade() else { return };
        let result = state_rename.borrow_mut().signature_stamps_mut().rename(&name, &new_name);
        match result {
            Ok(renamed) => {
                let active = state_rename.borrow().active_stamp().cloned();
                if let Some(active) = active.filter(|stamp| stamp.name == name.as_str()) {
                    state_rename.borrow_mut().set_active_stamp(Some(ActiveStamp {
                        name: renamed.clone(),
                        ..active
                    }));
                    refresh_active_stamp(&window, &state_rename, &cache_rename);
                }
                let message = if renamed == name.as_str() {
                    slint::SharedString::default()
                } else {
                    texts(&window).invoke_stamp_renamed(name, renamed.into())
                };
                window.set_stamps_message(message);
                refresh_signature_stamps(&window, &state_rename);
                window.invoke_focus_document();
            }
            // The row keeps what was typed, to be corrected.
            Err(error) => window.set_stamps_message(reason(&texts(&window), &error)),
        }
    });

    let weak = window.as_weak();
    window.on_stamp_add_requested(move || {
        let weak = weak.clone();
        let state = state.clone();
        let desktop = cache.borrow().desktop.clone();
        let dialog = async move {
            let Some(window) = weak.upgrade() else { return };
            let words = texts(&window);
            let picked = desktop
                .pick(
                    FilePick::open_file(words.invoke_signature_title())
                        .with_filter(words.invoke_image_files(), &["png", "jpg", "jpeg"]),
                )
                .await;
            let (Some(picked), Some(window)) = (picked.into_iter().next(), weak.upgrade()) else {
                return; // dialog cancelled, or window already closed
            };
            let result = state.borrow_mut().signature_stamps_mut().add(&picked);
            window.set_stamps_message(match result {
                Ok(name) => texts(&window).invoke_stamp_added(name.into()),
                Err(error) => reason(&texts(&window), &error),
            });
            // Closed while the file dialog was up: nothing to redraw.
            if window.get_stamps_prompt() {
                refresh_signature_stamps(&window, &state);
            }
        };
        if let Err(error) = slint::spawn_local(dialog) {
            eprintln!("failed to spawn add-signature dialog task: {error}");
        }
    });
}

/// One press of "Larger" (or, inverted, "Smaller").
const STAMP_RESIZE_STEP: f64 = 1.15;

/// Loads the library picture `name` and makes it what the stamp tool places.
fn choose_stamp(
    window: &AppWindow,
    state: &SharedAppState,
    cache: &SharedViewCache,
    name: &str,
) -> Result<(), AppError> {
    let failed = |problem| AppError::Stamp { name: name.to_owned(), problem };
    let path = state
        .borrow()
        .signature_stamps()
        .stamps()
        .iter()
        .find(|stamp| stamp.name == name)
        .map(|stamp| stamp.path.clone())
        .ok_or_else(|| failed(StampProblem::Gone))?;
    let picture = signature_stamps::load_picture(&path)
        .map_err(|_| failed(StampProblem::Unreadable))?
        .to_rgba8();
    if picture.width() == 0 || picture.height() == 0 {
        return Err(failed(StampProblem::Empty));
    }
    let active = ActiveStamp {
        name: name.to_owned(),
        picture: Arc::new(pdf_core::StampPicture {
            width: picture.width(),
            height: picture.height(),
            pixels: picture.into_raw(),
        }),
    };
    state.borrow_mut().set_active_stamp(Some(active));
    refresh_active_stamp(window, state, cache);
    Ok(())
}

/// Makes sure the stamp tool has something to place: the picture already
/// chosen, else the first readable one of the library.
fn choose_default_stamp(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) -> bool {
    if state.borrow().active_stamp().is_some() {
        return true;
    }
    state.borrow_mut().signature_stamps_mut().reload();
    let names: Vec<String> = state
        .borrow()
        .signature_stamps()
        .stamps()
        .iter()
        .map(|stamp| stamp.name.clone())
        .collect();
    names.iter().any(|name| choose_stamp(window, state, cache, name).is_ok())
}

/// `picture` as a UI image, converted once per picture.
fn stamp_image(cache: &SharedViewCache, picture: &Arc<pdf_core::StampPicture>) -> Image {
    let known = cache
        .borrow()
        .stamp_images
        .iter()
        .find(|(known, _)| Arc::ptr_eq(known, picture))
        .map(|(_, image)| image.clone());
    known.unwrap_or_else(|| {
        let image = Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
            &picture.pixels,
            picture.width,
            picture.height,
        ));
        cache.borrow_mut().stamp_images.push((picture.clone(), image.clone()));
        image
    })
}

/// Syncs what the stamp tool shows: the chosen picture's name, and the
/// ghost that follows the pointer at the size a click would place.
fn refresh_active_stamp(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let active = state.borrow().active_stamp().cloned();
    let Some(active) = active else {
        window.set_active_stamp_name("".into());
        window.set_active_stamp_image(Image::default());
        return;
    };
    let scale = cache.borrow().scale;
    let (width, height) = default_stamp_size(picture_aspect(&active.picture));
    window.set_active_stamp_name(active.name.as_str().into());
    window.set_active_stamp_image(stamp_image(cache, &active.picture));
    window.set_active_stamp_width((width * scale) as f32);
    window.set_active_stamp_height((height * scale) as f32);
}

fn picture_aspect(picture: &pdf_core::StampPicture) -> f64 {
    f64::from(picture.width) / f64::from(picture.height)
}

/// Stamp tool, press: take hold of the stamp under the pointer to move it,
/// or start placing a new one.
fn stamp_pressed(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, x: f64, y: f64) {
    let Some((position, page, point)) =
        text_box_point(window, &state.borrow(), &cache.borrow(), None, x, y)
    else {
        return;
    };
    let grabbed = {
        let mut state_ref = state.borrow_mut();
        let Some(page_size) = state_ref
            .document()
            .and_then(|document| document.page_size(page).ok())
        else {
            return;
        };
        let rotation = state_ref.page_rotation(page);
        let target = state_ref.stamp_at(page, rotation.unapply_to_point(point, page_size));
        state_ref.set_selected_annotation(target);
        target
            .and_then(|target| state_ref.annotation_rects(target))
            .and_then(|(_, rects)| rects.first().copied())
            .map(|rect| TextBoxMove {
                page,
                position,
                frame: rotation,
                handle: None,
                start: point,
                origin: rotation.apply_to_rect(rect, page_size),
                moving: None,
            })
    };
    {
        let mut cache_ref = cache.borrow_mut();
        cache_ref.stamp_drag = grabbed.is_none().then_some(TextBoxDrag {
            page,
            position,
            start: point,
            end: point,
            closing: false,
        });
        cache_ref.text_box_move = grabbed;
    }
    refresh_annotation_selection(window, state, cache);
    rebuild_stamp_draft(window, state, cache);
}

/// Stamp tool, drag: the picture grows from the press to the pointer.
fn stamp_dragged(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, x: f64, y: f64) {
    let Some(position) = cache.borrow().stamp_drag.as_ref().map(|drag| drag.position) else {
        return;
    };
    let point = text_box_point(window, &state.borrow(), &cache.borrow(), Some(position), x, y);
    if let (Some((_, _, point)), Some(drag)) = (point, cache.borrow_mut().stamp_drag.as_mut()) {
        drag.end = point;
    }
    rebuild_stamp_draft(window, state, cache);
}

/// Stamp tool, release: the picture becomes a pending edit where it is
/// shown, selected, and the tool stays active for the next one.
fn stamp_released(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let placed = drafted_stamp(&state.borrow(), &cache.borrow());
    cache.borrow_mut().stamp_drag = None;
    window.set_stamp_draft(ModelRc::default());
    let Some(stamp) = placed else { return };
    state.borrow_mut().add_stamp(stamp);
    rebuild_stamp_overlay(window, state, cache);
    refresh_annotation_selection(window, state, cache);
    refresh_edit_state(window, state);
    window.notify(texts(window).invoke_stamp_placed());
}

/// The stamp the current drag would place.
fn drafted_stamp(state: &AppState, cache: &ViewCache) -> Option<pdf_core::Stamp> {
    let drag = cache.stamp_drag.as_ref()?;
    let picture = state.active_stamp()?.picture.clone();
    let page_size = state.document()?.page_size(drag.page).ok()?;
    let rotation = state.page_rotation(drag.page);
    let in_view = stamp_view_rect(
        drag.start,
        drag.end,
        rotation.apply_to_size(page_size),
        picture_aspect(&picture),
    );
    Some(pdf_core::Stamp {
        page: drag.page,
        rect: view_rect_to_page(in_view, page_size, rotation),
        picture,
        rotation,
    })
}

fn rebuild_stamp_draft(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let drafted = drafted_stamp(&state.borrow(), &cache.borrow());
    let draft: Vec<ImagePreview> = drafted
        .and_then(|stamp| stamp_overlay(&state.borrow(), cache, &stamp))
        .into_iter()
        .collect();
    window.set_stamp_draft(ModelRc::from(Rc::new(VecModel::from(draft))));
}

/// Where and how `stamp` shows in the current view.
fn stamp_overlay(state: &AppState, cache: &SharedViewCache, stamp: &pdf_core::Stamp) -> Option<ImagePreview> {
    let image = stamp_image(cache, &stamp.picture);
    let cache_ref = cache.borrow();
    let page_size = state.document()?.page_size(stamp.page).ok()?;
    let placement = cache_ref.layout.placement(state.order_position(stamp.page)?);
    let scale = cache_ref.scale;
    // Upright in the view it was placed in: it turns by whatever the page
    // has been turned since, like a text box.
    let view = state.page_rotation(stamp.page);
    let rect = view.apply_to_rect(stamp.rect, page_size);
    Some(ImagePreview {
        x: (placement.x + rect.x * scale) as f32,
        y: (placement.y + rect.y * scale) as f32,
        width: (rect.width * scale) as f32,
        height: (rect.height * scale) as f32,
        image,
        rotation: (view.degrees() - stamp.rotation.degrees()).rem_euclid(360) as f32,
    })
}

/// Recomputes the pending stamps' overlay at the current scale.
fn rebuild_stamp_overlay(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let state_ref = state.borrow();
    let stamps: Vec<ImagePreview> = state_ref
        .pending_stamps()
        .iter()
        .filter_map(|stamp| stamp_overlay(&state_ref, cache, stamp))
        .collect();
    window.set_placed_stamps(ModelRc::from(Rc::new(VecModel::from(stamps))));
}

/// Rebuilds the library's rows, decoding each picture into a small preview.
fn refresh_signature_stamps(window: &AppWindow, state: &SharedAppState) {
    let words = texts(window);
    let rows: Vec<StampRow> = state
        .borrow()
        .signature_stamps()
        .stamps()
        .iter()
        .map(|stamp| {
            let name = stamp.name.as_str().into();
            let picture = match signature_stamps::load_picture(&stamp.path) {
                Ok(picture) => picture,
                // Still listed, so that it can be removed.
                Err(_) => {
                    return StampRow {
                        name,
                        warning: words.invoke_stamp_problem(StampProblem::Unreadable, stamp.name.as_str().into()),
                        ..StampRow::default()
                    }
                }
            };
            let warning = if signature_stamps::has_transparency(&picture) {
                slint::SharedString::default()
            } else {
                words.invoke_stamp_opaque()
            };
            let preview = if picture.width().max(picture.height()) > STAMP_PREVIEW_SIZE {
                picture.thumbnail(STAMP_PREVIEW_SIZE, STAMP_PREVIEW_SIZE)
            } else {
                picture.clone()
            }
            .to_rgba8();
            StampRow {
                name,
                detail: words.invoke_stamp_size(picture.width() as i32, picture.height() as i32),
                warning,
                preview: Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                    preview.as_raw(),
                    preview.width(),
                    preview.height(),
                )),
            }
        })
        .collect();
    window.set_stamps(ModelRc::from(Rc::new(VecModel::from(rows))));
}

/// Rebuilds the in-canvas form-widget model: each field's viewport rect
/// (its own page rotation + placement, like the search/selection overlays)
/// with its current editable value. Rebuilt with the view (on zoom/relayout).
fn refresh_form_widgets(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let state_ref = state.borrow();
    let cache_ref = cache.borrow();
    let widgets: Vec<FormWidget> = match state_ref.document() {
        Some(document) => state_ref
            .form_fields()
            .iter()
            .filter(|field| field.rect.width > 0.0 && field.rect.height > 0.0)
            .filter_map(|field| {
                // Field rects live in unrotated page space; place them on the
                // page's slot in the display order, like the overlays.
                let page_size = document.page_size(field.page).ok()?;
                let rect = state_ref
                    .page_rotation(field.page)
                    .apply_to_rect(field.rect, page_size);
                let position = state_ref.order_position(field.page)?;
                let placement = cache_ref.layout.placement(position);
                let scale = cache_ref.scale;
                Some(form_widget(&state_ref, field, &placement, rect, scale))
            })
            .collect(),
        None => Vec::new(),
    };
    // The same fields are changed in place, for the one with the keyboard to
    // keep it.
    let shown = window.get_form_widgets();
    let same = shown.row_count() == widgets.len()
        && shown.iter().zip(&widgets).all(|(old, new)| {
            old.name == new.name
                && old.kind == new.kind
                && old.on_state == new.on_state
                && old.options.iter().eq(new.options.iter())
        });
    if same {
        for (index, (old, mut new)) in shown.iter().zip(widgets).enumerate() {
            // Equal, but another model.
            new.options = old.options.clone();
            if new != old {
                shown.set_row_data(index, new);
            }
        }
        return;
    }
    window.set_form_widgets(ModelRc::from(Rc::new(VecModel::from(widgets))));
    // The new fields start unfocused, and the ones they replace can no
    // longer report losing the focus.
    window.set_form_text_focused(false);
}

/// Builds one `FormWidget` at its placed viewport rect, seeding the control
/// value from the app's current (editable) form value.
fn form_widget(
    state: &AppState,
    field: &pdf_core::FormField,
    placement: &crate::app::PagePlacement,
    rect: pdf_core::PageRect,
    scale: f64,
) -> FormWidget {
    let mut widget = FormWidget {
        name: field.name.as_str().into(),
        label: field.label.as_str().into(),
        x: (placement.x + rect.x * scale) as f32,
        y: (placement.y + rect.y * scale) as f32,
        width: (rect.width * scale) as f32,
        height: (rect.height * scale) as f32,
        kind: 0,
        text_value: Default::default(),
        bool_value: false,
        options: ModelRc::default(),
        on_state: Default::default(),
    };
    // The kind (and per-option data) come from the field; the shown value
    // comes from the current (editable) form value keyed by name.
    let value = state.form_value(&field.name);
    match &field.kind {
        pdf_core::FormFieldKind::Text { .. } => {
            widget.kind = 0;
            if let Some(pdf_core::FormValue::Text(text)) = value {
                widget.text_value = text.as_str().into();
            }
        }
        pdf_core::FormFieldKind::Checkbox { .. } => {
            widget.kind = 1;
            if let Some(pdf_core::FormValue::Checkbox(checked)) = value {
                widget.bool_value = *checked;
            }
        }
        pdf_core::FormFieldKind::Choice { options, .. } => {
            widget.kind = 2;
            if let Some(pdf_core::FormValue::Choice(text)) = value {
                widget.text_value = text.as_str().into();
            }
            let options: Vec<slint::SharedString> =
                options.iter().map(|option| option.as_str().into()).collect();
            widget.options = ModelRc::from(Rc::new(VecModel::from(options)));
        }
        pdf_core::FormFieldKind::Radio { on_state, .. } => {
            widget.kind = 3;
            widget.on_state = on_state.as_str().into();
            // This option is filled when it is the group's current selection.
            widget.bool_value =
                matches!(value, Some(pdf_core::FormValue::Radio(selected)) if selected == on_state);
        }
    }
    widget
}

/// Wires the in-canvas form edits: each control reports its new value by
/// field name. Text is recorded per keystroke (shown live in its box) and
/// **committed** into the page render on blur; checkbox/choice commit on
/// the single interaction — so filled values appear natively, not as a
/// lingering overlay box.
fn wire_forms(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    let weak = window.as_weak();
    let state_text = state.clone();
    window.on_form_text_edited(move |name, value| {
        let Some(window) = weak.upgrade() else { return };
        state_text
            .borrow_mut()
            .set_form_value(name.as_str(), pdf_core::FormValue::Text(value.to_string()));
        refresh_edit_state(&window, &state_text);
    });

    let weak = window.as_weak();
    let state_commit = state.clone();
    let cache_commit = cache.clone();
    window.on_form_committed(move |name| {
        let Some(window) = weak.upgrade() else { return };
        commit_form_field(&window, &state_commit, &cache_commit, name.as_str());
    });

    let weak = window.as_weak();
    let state_check = state.clone();
    let cache_check = cache.clone();
    window.on_form_checkbox_toggled(move |name, checked| {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_check, Need::FillForms) {
            return;
        }
        state_check
            .borrow_mut()
            .set_form_value(name.as_str(), pdf_core::FormValue::Checkbox(checked));
        commit_form_field(&window, &state_check, &cache_check, name.as_str());
    });

    let weak = window.as_weak();
    let state_choice = state.clone();
    let cache_choice = cache.clone();
    window.on_form_choice_selected(move |name, value| {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_choice, Need::FillForms) {
            return;
        }
        state_choice
            .borrow_mut()
            .set_form_value(name.as_str(), pdf_core::FormValue::Choice(value.to_string()));
        commit_form_field(&window, &state_choice, &cache_choice, name.as_str());
    });

    // Radio: the selection is previewed by the overlay (no Poppler re-render,
    // see canvas.slint), so just record it and rebuild the widget model to
    // move the filled dot to the chosen option.
    let weak = window.as_weak();
    window.on_form_radio_selected(move |name, on_state| {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state, Need::FillForms) {
            return;
        }
        state
            .borrow_mut()
            .set_form_value(name.as_str(), pdf_core::FormValue::Radio(on_state.to_string()));
        refresh_form_widgets(&window, &state, &cache);
        refresh_edit_state(&window, &state);
    });
}

/// Reflects a form field's current value into the page render: sets it in
/// the Poppler document, re-renders the field's page, and rebuilds the
/// widget model so the overlays match. Marks the form dirty for "Save As…".
fn commit_form_field(
    window: &AppWindow,
    state: &SharedAppState,
    cache: &SharedViewCache,
    name: &str,
) {
    // Snapshot the value + page, then push it into the render engine.
    let page = {
        let state_ref = state.borrow();
        let Some(value) = state_ref.form_value(name).cloned() else {
            return;
        };
        let Some(document) = state_ref.document() else {
            return;
        };
        document.set_form_field(name, &value);
        // The render thread draws from its own document: tell it too.
        cache.borrow().worker.set_form_field(name, &value);
        state_ref
            .form_fields()
            .iter()
            .find(|field| field.name == name)
            .map(|field| field.page)
    };
    // Re-render the field's page so the new value shows natively.
    if let Some(page) = page {
        if let Some(position) = state.borrow().order_position(page) {
            // Out of date, but kept on screen until the new render lands.
            let mut cache_ref = cache.borrow_mut();
            if cache_ref.rendered.remove(&position) {
                cache_ref.canvas_jobs.stale.insert(position);
            }
        }
        render_visible(window, state, cache);
    }
    // The model's cached values are stale after the edit; rebuild it.
    refresh_form_widgets(window, state, cache);
    refresh_edit_state(window, state);
}

/// Wires the password overlay: submit retries opening the pending
/// encrypted document, cancel dismisses it.
fn wire_password(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    let weak = window.as_weak();
    let state_submit = state.clone();
    let cache_submit = cache.clone();
    window.on_password_submitted(move |password| {
        let Some(window) = weak.upgrade() else { return };
        open_document_with_password(&window, &state_submit, &cache_submit, password.as_str());
    });

    let weak = window.as_weak();
    window.on_password_cancelled(move || {
        let Some(window) = weak.upgrade() else { return };
        window.set_password_prompt(false);
        window.set_password_error(false);
        let name = state.borrow().password_pending().and_then(|path| {
            path.file_name().map(|name| name.to_string_lossy().into_owned())
        });
        state.borrow_mut().set_password_pending(None);
        if let Some(name) = name {
            window.notify(texts(&window).invoke_opening_cancelled(name.into()));
        }
    });
}

/// Pushes the state's recent-files list into the start screen's model.
fn refresh_recent_files(window: &AppWindow, state: &SharedAppState) {
    let entries: Vec<RecentEntry> = state
        .borrow()
        .recent_files()
        .iter()
        .map(|entry| RecentEntry {
            name: file_name_of(&entry.path).into(),
            path: entry.path.display().to_string().into(),
            pinned: entry.pinned,
        })
        .collect();
    window.set_recent_files(ModelRc::from(Rc::new(VecModel::from(entries))));
}

fn wire_search(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    let options = state.borrow().search_options();
    window.set_search_match_case(options.match_case);
    window.set_search_whole_words(options.whole_words);
    window.set_search_ignore_accents(options.ignore_accents);

    let weak = window.as_weak();
    let state_options = state.clone();
    window.on_search_options_changed(move || {
        let Some(window) = weak.upgrade() else { return };
        state_options.borrow_mut().set_search_options(pdf_core::SearchOptions {
            match_case: window.get_search_match_case(),
            whole_words: window.get_search_whole_words(),
            ignore_accents: window.get_search_ignore_accents(),
        });
    });

    let weak = window.as_weak();
    let state_run = state.clone();
    let cache_run = cache.clone();
    window.on_search_submitted(move |query| {
        let Some(window) = weak.upgrade() else { return };
        let result = state_run.borrow_mut().run_search(&query);
        match result {
            Ok(count) => {
                rebuild_search_highlights(&window, &state_run, &cache_run);
                if count > 0 {
                    scroll_to_current_hit(&window, &state_run, &cache_run);
                } else if !query.is_empty() {
                    window.set_search_missed(true);
                }
            }
            Err(error) => window.notify_error(texts(&window).invoke_not_searched(reason(&texts(&window), &error))),
        }
    });

    let weak = window.as_weak();
    let state_clear = state.clone();
    let cache_clear = cache.clone();
    window.on_search_cleared(move || {
        let Some(window) = weak.upgrade() else { return };
        state_clear.borrow_mut().clear_search();
        window.set_page_lowered(0.0);
        rebuild_search_highlights(&window, &state_clear, &cache_clear);
    });

    let weak = window.as_weak();
    let state_pick = state.clone();
    let cache_pick = cache.clone();
    window.on_search_match_picked(move || {
        let Some(window) = weak.upgrade() else { return };
        let picked = state_pick.borrow_mut().select_current_hit();
        if let Err(error) = picked {
            window.notify_error(texts(&window).invoke_not_selected(reason(&texts(&window), &error)));
        }
        rebuild_selection_overlay(&window, &state_pick, &cache_pick);
    });

    let weak = window.as_weak();
    let state_next = state.clone();
    let cache_next = cache.clone();
    window.on_search_next_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if state_next.borrow_mut().go_to_next_hit().is_some() {
            rebuild_search_highlights(&window, &state_next, &cache_next);
            rebuild_selection_overlay(&window, &state_next, &cache_next);
            scroll_to_current_hit(&window, &state_next, &cache_next);
        }
    });

    let weak = window.as_weak();
    window.on_search_previous_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if state.borrow_mut().go_to_previous_hit().is_some() {
            rebuild_search_highlights(&window, &state, &cache);
            rebuild_selection_overlay(&window, &state, &cache);
            scroll_to_current_hit(&window, &state, &cache);
        }
    });
}

fn wire_open_dialog(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    let weak = window.as_weak();
    window.on_open_file_requested(move || {
        let weak = weak.clone();
        let state = state.clone();
        let cache = cache.clone();
        // The async dialog keeps the Slint event loop responsive; the future
        // runs on the UI thread, so no synchronization is needed.
        let dialog = async move {
            let Some(window) = weak.upgrade() else { return };
            let words = texts(&window);
            let desktop = cache.borrow().desktop.clone();
            let picked = desktop
                .pick(
                    FilePick::open_file(words.invoke_open_title())
                        .with_filter(words.invoke_pdf_files(), &["pdf"]),
                )
                .await;
            let (Some(picked), Some(window)) = (picked.into_iter().next(), weak.upgrade()) else {
                return; // dialog cancelled, or window already closed
            };

            leave_document(&window, &state, &cache, Leaving::Open(picked));
        };
        // Detach: the task finishes on its own; nothing awaits its result.
        if let Err(error) = slint::spawn_local(dialog) {
            eprintln!("failed to spawn file dialog task: {error}");
        }
    });
}

fn wire_navigation(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    let weak = window.as_weak();
    let state_next = state.clone();
    let cache_next = cache.clone();
    window.on_next_page_requested(move || {
        let changed = state_next.borrow_mut().go_to_next_page();
        if let (true, Some(window)) = (changed, weak.upgrade()) {
            page_changed(&window, &state_next, &cache_next);
        }
    });

    let weak = window.as_weak();
    let state_previous = state.clone();
    let cache_previous = cache.clone();
    window.on_previous_page_requested(move || {
        let changed = state_previous.borrow_mut().go_to_previous_page();
        if let (true, Some(window)) = (changed, weak.upgrade()) {
            page_changed(&window, &state_previous, &cache_previous);
        }
    });

    let weak = window.as_weak();
    let state_typed = state.clone();
    let cache_typed = cache.clone();
    window.on_page_entered(move |text| {
        let Some(window) = weak.upgrade() else { return };
        let count = state_typed.borrow().page_count();
        match typed_page(&text, count) {
            Some(page) => {
                state_typed.borrow_mut().set_current_page(page);
                page_changed(&window, &state_typed, &cache_typed);
            }
            None if count == 1 => window.notify(texts(&window).invoke_only_page()),
            None => window.notify(texts(&window).invoke_no_such_page(text.trim().into(), count as i32)),
        }
    });

    // Home / End: the first and last page of the pending view.
    for last in [false, true] {
        let weak = window.as_weak();
        let state = state.clone();
        let cache = cache.clone();
        let jump = move || {
            let Some(window) = weak.upgrade() else { return };
            let target = {
                let state_ref = state.borrow();
                if state_ref.document().is_none() {
                    return;
                }
                if last {
                    state_ref.page_order().len().saturating_sub(1)
                } else {
                    0
                }
            };
            if state.borrow().current_page() == target {
                return;
            }
            state.borrow_mut().set_current_page(target);
            page_changed(&window, &state, &cache);
        };
        if last {
            window.on_last_page_requested(jump);
        } else {
            window.on_first_page_requested(jump);
        }
    }
}

/// The page asked for in the page field, 0-based, when there is such a page.
fn typed_page(text: &str, page_count: usize) -> Option<usize> {
    text.trim().parse::<usize>().ok().filter(|page| (1..=page_count).contains(page)).map(|page| page - 1)
}

/// After prev/next: presenting shows the new page directly; otherwise the
/// main view scrolls to it.
fn page_changed(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    if window.get_presentation() {
        update_presentation_page(window, state);
        // Keep the toolbar indicator, star and scan flag honest for the
        // return.
        let state_ref = state.borrow();
        let current = state_ref.current_page();
        window.set_current_page(current as i32 + 1);
        window.set_current_bookmarked(state_ref.current_page_bookmarked());
        let original = state_ref.original_page(current);
        window.set_current_image_only(
            state_ref
                .document()
                .is_some_and(|document| document.is_image_only(original)),
        );
        window.set_current_ocr_done(state_ref.has_ocr_text_for(original));
    } else {
        scroll_to_current_page(window, state, cache);
    }
}

fn wire_zoom(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // zoom_in / zoom_out step from the scale currently on screen.
    let weak = window.as_weak();
    let state_in = state.clone();
    let cache_in = cache.clone();
    window.on_zoom_in_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        let on_screen = cache_in.borrow().scale;
        state_in.borrow_mut().zoom_in(on_screen);
        relayout_at_current_page(&window, &state_in, &cache_in);
    });

    let weak = window.as_weak();
    let state_out = state.clone();
    let cache_out = cache.clone();
    window.on_zoom_out_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        let on_screen = cache_out.borrow().scale;
        state_out.borrow_mut().zoom_out(on_screen);
        relayout_at_current_page(&window, &state_out, &cache_out);
    });

    // Ctrl+wheel: zoom anchored on the cursor — the document point under
    // the pointer stays put (vertically) instead of jumping to the page top.
    let weak = window.as_weak();
    let state_wheel = state.clone();
    let cache_wheel = cache.clone();
    window.on_zoom_wheel_requested(move |direction, x, y| {
        let Some(window) = weak.upgrade() else { return };
        // The TouchArea hands us viewport-content coordinates (the same
        // space the selection uses).
        let anchor = {
            let cache_ref = cache_wheel.borrow();
            if cache_ref.layout.is_empty() {
                return;
            }
            let (canvas_width, _) = canvas_size(&window);
            let content_x = f64::from(x) - cache_ref.content_offset(canvas_width);
            let content_y = f64::from(y);
            let page = cache_ref.layout.page_at_point(content_x, content_y);
            let rel_y = (content_y - cache_ref.layout.placement(page).y) / cache_ref.scale;
            // Where the anchor sits on screen (scroll-y is negative).
            let screen_y = content_y + f64::from(window.get_scroll_y());
            (page, rel_y, screen_y)
        };

        {
            let on_screen = cache_wheel.borrow().scale;
            let mut state_ref = state_wheel.borrow_mut();
            if direction > 0 {
                state_ref.zoom_in(on_screen);
            } else {
                state_ref.zoom_out(on_screen);
            }
        }
        refresh_view(&window, &state_wheel, &cache_wheel);

        let (page, rel_y, screen_y) = anchor;
        let target = {
            let cache_ref = cache_wheel.borrow();
            let (_, canvas_height) = canvas_size(&window);
            let max_scroll = (cache_ref.layout.total_height() - canvas_height).max(0.0);
            (cache_ref.layout.placement(page).y + rel_y * cache_ref.scale - screen_y)
                .clamp(0.0, max_scroll)
        };
        window.set_scroll_y(-target as f32);
        render_visible(&window, &state_wheel, &cache_wheel);
    });

    let weak = window.as_weak();
    let state_to = state.clone();
    let cache_to = cache.clone();
    window.on_zoom_to_requested(move |percent| {
        let Some(window) = weak.upgrade() else { return };
        state_to.borrow_mut().set_zoom_mode(ZoomMode::Manual(scale_of_percent(f64::from(percent))));
        relayout_at_current_page(&window, &state_to, &cache_to);
    });

    let weak = window.as_weak();
    let state_fp = state.clone();
    let cache_fp = cache.clone();
    window.on_fit_page_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        state_fp.borrow_mut().set_zoom_mode(ZoomMode::FitPage);
        relayout_at_current_page(&window, &state_fp, &cache_fp);
    });

    let weak = window.as_weak();
    window.on_fit_width_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        state.borrow_mut().set_zoom_mode(ZoomMode::FitWidth);
        relayout_at_current_page(&window, &state, &cache);
    });
}

fn wire_thumbnails(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // Clicking a thumbnail jumps the main view to that page.
    let weak = window.as_weak();
    let state_click = state.clone();
    let cache_click = cache.clone();
    window.on_thumbnail_clicked(move |index| {
        let Some(window) = weak.upgrade() else { return };
        if index < 0 {
            return;
        }
        // Slot index == display position: both columns share the order.
        state_click.borrow_mut().set_current_page(index as usize);
        scroll_to_current_page(&window, &state_click, &cache_click);
    });

    // Debounced like the main view: fling freely, thumbnails materialize on
    // settle. Weak cache reference: the timer lives inside the cache, and a
    // strong Rc in its closure would leak the cache through a cycle.
    let weak = window.as_weak();
    let cache_weak = Rc::downgrade(&cache);
    window.on_thumbnails_scrolled(move || {
        let (Some(window), Some(cache)) = (weak.upgrade(), cache_weak.upgrade()) else {
            return;
        };
        let weak = window.as_weak();
        let state = state.clone();
        let cache_for_timer = cache_weak.clone();
        cache.borrow().thumb_render_timer.start(
            TimerMode::SingleShot,
            SCROLL_RENDER_DEBOUNCE,
            move || {
                let (Some(window), Some(cache)) = (weak.upgrade(), cache_for_timer.upgrade())
                else {
                    return;
                };
                render_visible_thumbnails(&window, &state, &cache);
            },
        );
    });
}

fn wire_reorder(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // Dragging a thumbnail rearranges the *pending* page order (committed
    // to a file by "Save As…"). The UI reports the drag in column
    // coordinates — the same space as the mirrored thumbnail layout.
    let weak = window.as_weak();
    let cache_start = cache.clone();
    let state_start = state.clone();
    window.on_thumbnail_reorder_started(move |index| {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_start, Need::Pages) {
            return;
        }
        if index < 0 {
            return;
        }
        let index = index as usize;
        if index >= cache_start.borrow().thumb_layout.len() {
            return;
        }
        cache_start.borrow_mut().thumb_drag = Some((index, index));
        window.set_dragged_thumb(index as i32);
    });

    let weak = window.as_weak();
    let cache_move = cache.clone();
    window.on_thumbnail_reorder_moved(move |y| {
        let Some(window) = weak.upgrade() else { return };
        let mut cache_ref = cache_move.borrow_mut();
        let Some((from, _)) = cache_ref.thumb_drag else {
            return;
        };
        let target = thumb_insert_position(&cache_ref.thumb_layout, f64::from(y));
        cache_ref.thumb_drag = Some((from, target));
        // Indicator line in the gap the page would drop into (hidden over
        // the no-op targets: right before or right after the dragged slot).
        if target == from || target == from + 1 {
            window.set_drop_indicator_y(-1.0);
        } else {
            let layout = &cache_ref.thumb_layout;
            let gap_y = if target < layout.len() {
                layout.offset_of(target) - PAGE_SPACING / 2.0
            } else {
                layout.total_height() - PAGE_SPACING / 2.0
            };
            window.set_drop_indicator_y(gap_y as f32);
        }
    });

    let weak = window.as_weak();
    window.on_thumbnail_reorder_dropped(move || {
        let Some(window) = weak.upgrade() else { return };
        let drag = cache.borrow_mut().thumb_drag.take();
        window.set_dragged_thumb(-1);
        window.set_drop_indicator_y(-1.0);
        let Some((from, to)) = drag else { return };
        {
            // The whole view previews the new order. Keep showing the same
            // page: remember it, reorder, then follow it to its new
            // position (search hits re-sort into the new walk order too).
            let mut state_ref = state.borrow_mut();
            let viewed = state_ref.original_page(state_ref.current_page());
            state_ref.move_page(from, to);
            // Moved pages stay in the view, so the position exists.
            let position = state_ref.order_position(viewed).unwrap_or(0);
            state_ref.set_current_page(position);
            state_ref.resync_search_order();
        }
        page_set_changed(&window, &state, &cache);
    });
}

fn wire_page_edits(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // Sidebar ✕ deletes that slot's page from the pending view; the
    // Delete key deletes the current page; toolbar "Reset" restores the
    // document's page set and order. All non-destructive: the file is
    // untouched until "Save As…".
    let weak = window.as_weak();
    let state_slot = state.clone();
    let cache_slot = cache.clone();
    window.on_thumbnail_delete_requested(move |index| {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_slot, Need::Pages) {
            return;
        }
        if index < 0 {
            return;
        }
        if state_slot.borrow_mut().delete_page(index as usize) {
            page_set_changed(&window, &state_slot, &cache_slot);
            window.invoke_pages_deleted(1);
        }
    });

    let weak = window.as_weak();
    let state_current = state.clone();
    let cache_current = cache.clone();
    window.on_page_delete_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_current, Need::Pages) {
            return;
        }
        let position = state_current.borrow().current_page();
        if state_current.borrow_mut().delete_page(position) {
            page_set_changed(&window, &state_current, &cache_current);
            window.invoke_pages_deleted(1);
        } else if state_current.borrow().document().is_some() {
            window.invoke_refuse_deleting_all();
        }
    });

    let weak = window.as_weak();
    let state_reset = state.clone();
    let cache_reset = cache.clone();
    window.on_reset_pages_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if !state_reset.borrow().pages_edited() {
            return;
        }
        {
            let mut state_ref = state_reset.borrow_mut();
            state_ref.reset_page_edits();
            state_ref.resync_search_order();
        }
        page_set_changed(&window, &state_reset, &cache_reset);
        if window.get_organizer() {
            refresh_organizer(&window, &state_reset, &cache_reset);
        }
        window.invoke_pages_reset();
    });

    // Toolbar "Undo" / Ctrl+Z: take back the last edit of any kind. The
    // page set may have changed, so this goes through the same refresh as a
    // reorder — which also rebuilds every overlay and the organizer grid.
    let weak = window.as_weak();
    window.on_undo_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if !state.borrow_mut().undo() {
            return;
        }
        page_set_changed(&window, &state, &cache);
        if window.get_organizer() {
            organizer_page_set_changed(&window, &state, &cache);
        }
        refresh_form_widgets(&window, &state, &cache);
        window.notify(texts(&window).invoke_undone());
        window.invoke_focus_document();
    });
}

/// Edit ▸ Redo / Ctrl+Y / Ctrl+Shift+Z: re-applies what the last undo took
/// back. The mirror image of the undo handler above.
fn wire_redo(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    let weak = window.as_weak();
    window.on_redo_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if !state.borrow_mut().redo() {
            return;
        }
        page_set_changed(&window, &state, &cache);
        if window.get_organizer() {
            organizer_page_set_changed(&window, &state, &cache);
        }
        refresh_form_widgets(&window, &state, &cache);
        window.notify(texts(&window).invoke_redone());
        window.invoke_focus_document();
    });
}

/// Syncs the "can this be undone?" and "is there anything to save?" flags,
/// which drive the toolbar's Undo button and the File menu's Save entry.
/// Called wherever an edit is recorded, kept in one function so a new edit
/// kind only has to call this.
fn refresh_edit_state(window: &AppWindow, state: &SharedAppState) {
    let state_ref = state.borrow();
    window.set_edit_serial(state_ref.edit_serial());
    window.set_can_undo(state_ref.can_undo());
    window.set_can_redo(state_ref.can_redo());
    window.set_has_unsaved_edits(state_ref.has_unsaved_edits());
}

/// Rebuilds everything that depends on the pending page set after a move,
/// deletion or reset: both columns (overlays ride along with the view),
/// the bookmark rows, the scroll anchor and — mid-presentation — the
/// presented page.
fn page_set_changed(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    refresh_view(window, state, cache);
    refresh_thumbnails(window, state, cache);
    refresh_bookmarks(window, state);
    // Deleting or restoring pages changes the OCR work list.
    refresh_batch_ui(window, state, cache);
    if window.get_presentation() {
        update_presentation_page(window, state);
    } else {
        scroll_to_current_page(window, state, cache);
    }
}

/// Insertion position for a drop at column coordinate `y`: before the
/// first slot whose midpoint lies below it; at the end otherwise.
fn thumb_insert_position(layout: &PageLayout, y: f64) -> usize {
    layout
        .placements()
        .iter()
        .position(|placement| y < placement.y + placement.height / 2.0)
        .unwrap_or(layout.len())
}

fn wire_outline(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // Clicking a contents row jumps to its target page (rows without an
    // in-document target are inert).
    let weak = window.as_weak();
    window.on_outline_entry_clicked(move |index| {
        let Some(window) = weak.upgrade() else { return };
        if index < 0 {
            return;
        }
        let target = state.borrow().document().and_then(|document| {
            document
                .outline()
                .get(index as usize)
                .and_then(|entry| entry.page)
        });
        let Some(page) = target else { return };
        // Outline targets are original pages; navigate in display space.
        // Entries pointing at a deleted page are inert until it returns.
        let Some(position) = state.borrow().order_position(page) else {
            return;
        };
        state.borrow_mut().set_current_page(position);
        scroll_to_current_page(&window, &state, &cache);
    });
}

/// Pushes the document outline into the sidebar's contents model.
fn refresh_outline(window: &AppWindow, state: &SharedAppState) {
    let rows: Vec<OutlineRow> = state
        .borrow()
        .document()
        .map(|document| {
            document
                .outline()
                .iter()
                .map(|entry| OutlineRow {
                    title: entry.title.as_str().into(),
                    // Clamped: pathological nesting must not push titles out
                    // of the sidebar entirely.
                    depth: entry.depth.min(8) as i32,
                    has_page: entry.page.is_some(),
                })
                .collect()
        })
        .unwrap_or_default();
    window.set_outline(ModelRc::from(Rc::new(VecModel::from(rows))));
}

fn wire_bookmarks(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // Toolbar star / Ctrl+D: toggle on the current page.
    let weak = window.as_weak();
    let state_toggle = state.clone();
    window.on_bookmark_toggle_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if state_toggle.borrow_mut().toggle_current_bookmark().is_none() {
            return; // no document open
        }
        refresh_bookmarks(&window, &state_toggle);
    });

    // Sidebar row: jump to the bookmarked page. Rows carry display
    // positions (see `document_bookmarks`), which is what scrolling wants.
    let weak = window.as_weak();
    let state_jump = state.clone();
    let cache_jump = cache.clone();
    window.on_bookmark_page_clicked(move |position| {
        let Some(window) = weak.upgrade() else { return };
        if position < 0 {
            return;
        }
        state_jump.borrow_mut().set_current_page(position as usize);
        scroll_to_current_page(&window, &state_jump, &cache_jump);
    });

    // Sidebar row's ✕: drop the bookmark without jumping (storage keys
    // are original pages — map the row's position back).
    let weak = window.as_weak();
    window.on_bookmark_page_removed(move |position| {
        let Some(window) = weak.upgrade() else { return };
        if position < 0 {
            return;
        }
        let original = state.borrow().original_page(position as usize);
        state.borrow_mut().remove_bookmark(original);
        refresh_bookmarks(&window, &state);
    });
}

/// Pushes the open document's bookmarks into the sidebar model and syncs
/// the toolbar star with the current page.
fn refresh_bookmarks(window: &AppWindow, state: &SharedAppState) {
    let state_ref = state.borrow();
    let pages: Vec<i32> = state_ref
        .document_bookmarks()
        .into_iter()
        .map(|page| page as i32)
        .collect();
    window.set_bookmarks(ModelRc::from(Rc::new(VecModel::from(pages))));
    window.set_current_bookmarked(state_ref.current_page_bookmarked());
}

/// The tool's numeric form, as exchanged with the UI. `Tool` deliberately
/// has no `repr`: the mapping lives here and is documented on the matching
/// `tool` properties in `app.slint` / `canvas.slint` / `toolbar.slint`.
fn tool_index(tool: Tool) -> i32 {
    match tool {
        Tool::SelectText => 0,
        Tool::Markup => 1,
        Tool::PickImage => 2,
        Tool::TextBox => 3,
        Tool::Stamp => 4,
    }
}

fn tool_from_index(index: i32) -> Tool {
    match index {
        1 => Tool::Markup,
        2 => Tool::PickImage,
        3 => Tool::TextBox,
        4 => Tool::Stamp,
        _ => Tool::SelectText,
    }
}

/// Makes `tool` the active one and syncs the UI. The tool **stays** active
/// until this is called again (or Escape resets it), which is what makes the
/// canvas behave like an editor rather than a viewer with buttons.
///
/// Switching drops whatever the previous tool owned, so both the text
/// selection and the picked-image overlays are rebuilt.
/// What this tool makes is an annotation.
fn needs_comment(tool: Tool) -> bool {
    matches!(tool, Tool::Markup | Tool::TextBox | Tool::Stamp)
}

fn select_tool(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, tool: Tool) {
    if needs_comment(tool) && !state.borrow().may(Need::Comment) {
        return;
    }
    // Leaving (or re-picking) a tool finishes the box being typed: the text
    // is never thrown away just because the user reached for something else.
    commit_text_box(window, state, cache);
    stop_arranging(window, cache);
    cache.borrow_mut().text_box_drag = None;
    window.set_textbox_outline(ModelRc::default());
    cache.borrow_mut().stamp_drag = None;
    window.set_stamp_draft(ModelRc::default());
    clear_link_hover(window, cache);
    if !state.borrow_mut().set_tool(tool) {
        return;
    }
    cache.borrow_mut().selection_anchor = None;
    window.set_tool(tool_index(tool));
    // The contextual row just swapped its buttons, possibly destroying the
    // one that had the keyboard focus.
    window.invoke_focus_document();
    rebuild_selection_overlay(window, state, cache);
    refresh_image_selection(window, state, cache);
    refresh_annotation_selection(window, state, cache);
}

fn wire_tools(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    let weak = window.as_weak();
    window.on_tool_selected(move |which| {
        let Some(window) = weak.upgrade() else { return };
        let tool = tool_from_index(which);
        if needs_comment(tool) && refused(&window, &state, Need::Comment) {
            return;
        }
        if tool == Tool::Stamp && !choose_default_stamp(&window, &state, &cache) {
            // Nothing to place yet: the library is where to add it.
            window.invoke_stamps_requested();
            return;
        }
        select_tool(&window, &state, &cache, tool);
    });
}

fn wire_selection(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // Press: what it does depends on the active tool — the image tool only
    // picks, the two text tools anchor a new selection.
    let weak = window.as_weak();
    let state_start = state.clone();
    let cache_start = cache.clone();
    window.on_selection_started(move |x, y| {
        let Some(window) = weak.upgrade() else { return };
        let (x, y) = (f64::from(x), f64::from(y));
        // A press is the end of hovering: the preview has done its job.
        clear_link_hover(&window, &cache_start);
        // A press anywhere on the page finishes the box being typed. (The
        // typing box also commits when it loses the focus, but that
        // notification arrives after this press has been handled.)
        let typing = cache_start.borrow().text_box_editing.is_some();
        stop_arranging(&window, &cache_start);
        commit_text_box(&window, &state_start, &cache_start);
        if state_start.borrow().tool() == Tool::TextBox {
            text_box_pressed(&window, &state_start, &cache_start, x, y, typing);
            return;
        }
        // The handles of what is selected come before anything under them.
        let tool = state_start.borrow().tool();
        if matches!(tool, Tool::SelectText | Tool::Stamp)
            && resize_pressed(&window, &state_start, &cache_start, x, y)
        {
            return;
        }
        if tool == Tool::Stamp {
            stamp_pressed(&window, &state_start, &cache_start, x, y);
            return;
        }
        if state_start.borrow().tool() == Tool::PickImage {
            // Clicking a picture selects it; clicking elsewhere lets go.
            pick_image_at(&window, &state_start, &cache_start, x, y);
            return;
        }
        if state_start.borrow().tool() == Tool::SelectText
            && text_box_move_pressed(&window, &state_start, &cache_start, x, y)
        {
            return;
        }
        if state_start.borrow_mut().clear_annotation_selection() {
            refresh_annotation_selection(&window, &state_start, &cache_start);
        }
        cache_start.borrow_mut().selection_anchor = Some((x, y));
        state_start.borrow_mut().clear_selection();
        rebuild_selection_overlay(&window, &state_start, &cache_start);
    });

    // Release: the Markup tool turns the drag into a markup and stays
    // active, so the next drag marks the next passage. A plain click leaves
    // no selection, and `highlight_current_selection` refuses that no-op
    // rather than recording an empty undo step.
    let weak = window.as_weak();
    let state_end = state.clone();
    let cache_end = cache.clone();
    window.on_selection_finished(move || {
        let Some(window) = weak.upgrade() else { return };
        if state_end.borrow().tool() == Tool::TextBox {
            text_box_released(&window, &state_end, &cache_end);
            return;
        }
        if cache_end.borrow().stamp_drag.is_some() {
            stamp_released(&window, &state_end, &cache_end);
            return;
        }
        if cache_end.borrow_mut().text_box_move.take().is_some() {
            // The end of a text-box move (or of a click on one).
            refresh_edit_state(&window, &state_end);
            return;
        }
        if state_end.borrow().tool() == Tool::SelectText {
            // A press and release with the pointer barely moved is a click.
            // (Not "nothing got selected": a hand that shakes a pixel or two
            // selects the glyph under it, and a link must still open.)
            let anchor = cache_end.borrow().selection_anchor;
            let last = cache_end.borrow().link_hover_at;
            let travelled = anchor.map_or(f64::INFINITY, |(x, y)| (last.0 - x).hypot(last.1 - y));
            let clicked = travelled < CLICK_SLOP;
            if clicked && state_end.borrow().selection().is_some() {
                // Drop the hair-width selection the shake made.
                state_end.borrow_mut().clear_selection();
                rebuild_selection_overlay(&window, &state_end, &cache_end);
            }
            if let (true, Some((x, y))) = (clicked, anchor) {
                // A click on a link follows it; anywhere else it picks an
                // annotation, if one is there.
                if !follow_link_at(&window, &state_end, &cache_end, x, y) {
                    pick_annotation_at(&window, &state_end, &cache_end, x, y);
                }
            }
            return;
        }
        if state_end.borrow().tool() != Tool::Markup {
            return;
        }
        let kind = state_end.borrow().markup_settings().kind();
        if !state_end.borrow_mut().mark_current_selection(kind) {
            return;
        }
        rebuild_selection_overlay(&window, &state_end, &cache_end);
        rebuild_pending_highlights(&window, &state_end, &cache_end);
        refresh_edit_state(&window, &state_end);
    });

    // Drag: select between the anchor and the pointer, confined to the page
    // where the drag started.
    let weak = window.as_weak();
    let state_drag = state.clone();
    let cache_drag = cache.clone();
    window.on_selection_updated(move |x, y| {
        let Some(window) = weak.upgrade() else { return };
        if state_drag.borrow().tool() == Tool::TextBox {
            text_box_dragged(&window, &state_drag, &cache_drag, f64::from(x), f64::from(y));
            return;
        }
        if text_box_move_dragged(&window, &state_drag, &cache_drag, f64::from(x), f64::from(y)) {
            return;
        }
        if state_drag.borrow().tool() == Tool::Stamp {
            stamp_dragged(&window, &state_drag, &cache_drag, f64::from(x), f64::from(y));
            return;
        }
        let mapped = {
            let cache_ref = cache_drag.borrow();
            let state_ref = state_drag.borrow();
            let Some((anchor_x, anchor_y)) = cache_ref.selection_anchor else {
                return;
            };
            let Some(document) = state_ref.document() else {
                return;
            };
            // Point-based (not just y): a spread has two pages per band.
            // The hit is a display position; the engine wants the original.
            let (canvas_width, _) = canvas_size(&window);
            let position = cache_ref
                .layout
                .page_at_point(anchor_x - cache_ref.content_offset(canvas_width), anchor_y);
            let original = state_ref.original_page(position);
            let Ok(page_size) = document.page_size(original) else {
                return;
            };
            let rotation = state_ref.page_rotation(original);
            let start = viewport_to_page_point(
                &window,
                &cache_ref,
                position,
                page_size,
                rotation,
                anchor_x,
                anchor_y,
            );
            let end = viewport_to_page_point(
                &window,
                &cache_ref,
                position,
                page_size,
                rotation,
                f64::from(x),
                f64::from(y),
            );
            (original, start, end)
        };
        let (page, start, end) = mapped;
        if let Err(error) = state_drag.borrow_mut().update_selection(page, start, end) {
            window.notify_error(texts(&window).invoke_not_selected(reason(&texts(&window), &error)));
            return;
        }
        rebuild_selection_overlay(&window, &state_drag, &cache_drag);
    });

    // Ctrl+C: selected text to the OS clipboard.
    let weak = window.as_weak();
    let state_copy = state.clone();
    let cache_copy = cache.clone();
    window.on_copy_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_copy, Need::Copy) {
            return;
        }
        let text = match state_copy.borrow().selection() {
            Some(selection) => selection.text.clone(),
            None => return,
        };
        let desktop = cache_copy.borrow().desktop.clone();
        match desktop.clipboard_set(text) {
            Ok(()) => window.notify(texts(&window).invoke_copied()),
            Err(error) => {
                eprintln!("could not copy: {error}");
                window.notify_error(texts(&window).invoke_not_copied());
            }
        }
    });

    // Escape: leave presentation or organizer mode, otherwise return to the
    // default tool and drop the selection.
    let weak = window.as_weak();
    window.on_escape_pressed(move || {
        let Some(window) = weak.upgrade() else { return };
        if window.get_presentation() {
            exit_presentation(&window, &state, &cache);
            return;
        }
        if window.get_organizer() {
            exit_organizer(&window, &state, &cache);
            return;
        }
        select_tool(&window, &state, &cache, Tool::SelectText);
        state.borrow_mut().clear_selection();
        if state.borrow_mut().clear_annotation_selection() {
            refresh_annotation_selection(&window, &state, &cache);
        }
        cache.borrow_mut().selection_anchor = None;
        rebuild_selection_overlay(&window, &state, &cache);
    });
}

/// Maps a viewport point onto the page at display `position`, in
/// **unrotated** page points (top-left origin), clamped to the page
/// bounds: the inverse of rotation + placement + content centering.
/// `page_size` is the unrotated size of the page shown at that position.
fn viewport_to_page_point(
    window: &AppWindow,
    cache: &ViewCache,
    position: usize,
    page_size: (f64, f64),
    rotation: Rotation,
    x: f64,
    y: f64,
) -> (f64, f64) {
    let view_point = viewport_to_view_point(window, cache, position, page_size, rotation, x, y);
    rotation.unapply_to_point(view_point, page_size)
}

/// Maps a viewport point onto the page at display `position`, in the page's
/// **view** space (points, top-left origin, the page as currently turned),
/// clamped to the page bounds.
fn viewport_to_view_point(
    window: &AppWindow,
    cache: &ViewCache,
    position: usize,
    page_size: (f64, f64),
    rotation: Rotation,
    x: f64,
    y: f64,
) -> (f64, f64) {
    let (canvas_width, _) = canvas_size(window);
    let offset = cache.content_offset(canvas_width);
    let placement = cache.layout.placement(position);
    let (view_width, view_height) = rotation.apply_to_size(page_size);
    (
        ((x - offset - placement.x) / cache.scale).clamp(0.0, view_width),
        ((y - placement.y) / cache.scale).clamp(0.0, view_height),
    )
}

/// The page a text-box gesture is on and the pointer in that page's view
/// space. `position` pins the page once a drag has started (the pointer may
/// wander off it); `None` picks the page under the point.
fn text_box_point(
    window: &AppWindow,
    state: &AppState,
    cache: &ViewCache,
    position: Option<usize>,
    x: f64,
    y: f64,
) -> Option<(usize, usize, (f64, f64))> {
    let document = state.document()?;
    if cache.layout.is_empty() {
        return None;
    }
    let (canvas_width, _) = canvas_size(window);
    let position = position
        .unwrap_or_else(|| cache.layout.page_at_point(x - cache.content_offset(canvas_width), y));
    let original = state.original_page(position);
    let page_size = document.page_size(original).ok()?;
    let rotation = state.page_rotation(original);
    let point = viewport_to_view_point(window, cache, position, page_size, rotation, x, y);
    Some((position, original, point))
}

/// Text-box tool, press: start dragging out a new box on the page under the
/// pointer. `closing`: the press has just finished another box, so only a
/// drag, not a click, makes a new one.
fn text_box_pressed(
    window: &AppWindow,
    state: &SharedAppState,
    cache: &SharedViewCache,
    x: f64,
    y: f64,
    closing: bool,
) {
    let pressed = text_box_point(window, &state.borrow(), &cache.borrow(), None, x, y);
    cache.borrow_mut().text_box_drag = pressed.map(|(position, page, point)| TextBoxDrag {
        page,
        position,
        start: point,
        end: point,
        closing,
    });
}

/// Text-box tool, drag: follow the pointer and outline the box so far.
fn text_box_dragged(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, x: f64, y: f64) {
    let outline = {
        let mut cache_ref = cache.borrow_mut();
        let Some(position) = cache_ref.text_box_drag.as_ref().map(|drag| drag.position) else {
            return;
        };
        let Some((_, _, point)) =
            text_box_point(window, &state.borrow(), &cache_ref, Some(position), x, y)
        else {
            return;
        };
        let placement = cache_ref.layout.placement(position);
        let scale = cache_ref.scale;
        let Some(drag) = cache_ref.text_box_drag.as_mut() else {
            return;
        };
        drag.end = point;
        SelectionRect {
            x: (placement.x + drag.start.0.min(point.0) * scale) as f32,
            y: (placement.y + drag.start.1.min(point.1) * scale) as f32,
            width: ((drag.start.0 - point.0).abs() * scale) as f32,
            height: ((drag.start.1 - point.1).abs() * scale) as f32,
        }
    };
    window.set_textbox_outline(ModelRc::from(Rc::new(VecModel::from(vec![outline]))));
}

/// The box that a drag, or a click, on a page makes with the tool's settings,
/// in the page as it is turned now. See [`text_box_view_rect`].
fn new_text_box(
    state: &AppState,
    page: usize,
    start: (f64, f64),
    end: (f64, f64),
) -> Option<pdf_core::PageRect> {
    let page_size = state.document()?.page_size(page).ok()?;
    let runs = [TextRun { len: 0, look: state.text_box_look() }];
    let font_size = f64::from(state.markup_settings().text_size());
    let one_line = state
        .text_fonts()
        .layout("", &runs, font_size, pdf_write::FREE_TEXT_PADDING)
        .height();
    Some(text_box_view_rect(start, end, state.page_rotation(page).apply_to_size(page_size), one_line))
}

/// Text-box tool, release: the dragged rectangle (or, for a click, a
/// default one) becomes the box to type in.
fn text_box_released(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    window.set_textbox_outline(ModelRc::default());
    let Some(drag) = cache.borrow_mut().text_box_drag.take() else {
        return;
    };
    if drag.closing && is_text_box_click(drag.start, drag.end) {
        return;
    }
    let draft = {
        let state_ref = state.borrow();
        let Some(rect) = new_text_box(&state_ref, drag.page, drag.start, drag.end) else {
            return;
        };
        TextBoxDraft {
            page: drag.page,
            rect,
            rotation: state_ref.page_rotation(drag.page),
            content: TextDraft::new(
                String::new(),
                vec![TextRun { len: 0, look: state_ref.text_box_look() }],
            ),
            composing: String::new(),
            font_size: f64::from(state_ref.markup_settings().text_size()),
            replaces: None,
        }
    };
    cache.borrow_mut().text_box_editing = Some(draft);
    window.set_textbox_text("".into());
    place_text_box_editor(window, state, cache);
}

/// Shows the typing box where its draft says, at the current zoom: the words
/// laid out as they will be written, the selection and the caret. A draft
/// whose page was deleted or turned since it was started is committed
/// instead: its rectangle no longer means what the user sees.
fn place_text_box_editor(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let shown = {
        let state_ref = state.borrow();
        let cache_ref = cache.borrow();
        let Some(draft) = cache_ref.text_box_editing.as_ref() else {
            return;
        };
        let position = state_ref
            .order_position(draft.page)
            .filter(|_| state_ref.page_rotation(draft.page) == draft.rotation);
        match position {
            Some(position) => {
                let placement = cache_ref.layout.placement(position);
                let scale = cache_ref.scale;
                show_text_box_editor(window, state_ref.text_fonts(), draft, placement, scale);
                true
            }
            None => false,
        }
    };
    if !shown {
        commit_text_box(window, state, cache);
        return;
    }
    window.set_textbox_editing(true);
    // The text controls now stand for this box.
    refresh_text_box_settings(window, state, cache);
}

fn show_text_box_editor(
    window: &AppWindow,
    fonts: &TextFonts,
    draft: &TextBoxDraft,
    placement: crate::app::PagePlacement,
    scale: f64,
) {
    let content = &draft.content;
    // Half-composed text shows in its place, underlined as is customary.
    let mut text = content.text().to_owned();
    let mut runs = content.runs().to_vec();
    let mut caret = content.cursor();
    if !draft.composing.is_empty() {
        let look = content.current_runs().into_iter().next().map(|run| run.look);
        let look = TextLook { underline: true, ..look.unwrap_or_default() };
        let run = TextRun { len: draft.composing.len(), look };
        runs = pdf_core::with_runs_replaced(&runs, caret..caret, vec![run]);
        text.insert_str(caret, &draft.composing);
        caret += draft.composing.len();
    }
    let layout = fonts.layout(&text, &runs, draft.font_size, draft.rect.width);
    let (pieces, underlines) = drawn_text(fonts, &text, &runs, &layout, draft.font_size, scale);
    let selection: Vec<SelectionRect> = if draft.composing.is_empty() {
        layout
            .selection(content.selection())
            .into_iter()
            .map(|(line, x, width)| SelectionRect {
                x: (x * scale) as f32,
                y: (line as f64 * layout.leading * scale) as f32,
                width: (width * scale) as f32,
                height: (layout.leading * scale) as f32,
            })
            .collect()
    } else {
        Vec::new()
    };
    let (caret_line, caret_x) = layout.position_of(caret);
    window.set_textbox_can_undo(content.can_undo());
    window.set_textbox_can_redo(content.can_redo());

    window.set_textbox_x((placement.x + draft.rect.x * scale) as f32);
    window.set_textbox_y((placement.y + draft.rect.y * scale) as f32);
    window.set_textbox_width((draft.rect.width * scale) as f32);
    window.set_textbox_height((draft.rect.height.max(layout.height()) * scale) as f32);
    window.set_textbox_font_size((draft.font_size * scale) as f32);
    window.set_textbox_padding((pdf_write::FREE_TEXT_PADDING * scale) as f32);
    window.set_textbox_pieces(ModelRc::from(Rc::new(VecModel::from(pieces))));
    window.set_textbox_underlines(ModelRc::from(Rc::new(VecModel::from(underlines))));
    window.set_textbox_selection(ModelRc::from(Rc::new(VecModel::from(selection))));
    window.set_textbox_caret_x((caret_x * scale) as f32);
    window.set_textbox_caret_y((caret_line as f64 * layout.leading * scale) as f32);
    window.set_textbox_caret_height((layout.leading * scale) as f32);
}

/// Laid-out text as the interface draws it, measured from the text's top
/// left: its words, and the lines under the underlined ones. Word by word,
/// because the interface kerns and rounds and the file does not: that keeps
/// each word where the writer puts it.
fn drawn_text(
    fonts: &TextFonts,
    text: &str,
    runs: &[TextRun],
    layout: &pdf_write::TextLayout,
    font_size: f64,
    scale: f64,
) -> (Vec<TextPiece>, Vec<MarkupRect>) {
    let mut words = Vec::new();
    let mut underlines = Vec::new();
    for (index, line) in layout.lines.iter().enumerate() {
        let baseline = layout.baseline(index);
        for piece in &line.pieces {
            let Some(look) = runs.get(piece.run).map(|run| &run.look) else { continue };
            let color = slint::Color::from_rgb_u8(look.color.r, look.color.g, look.color.b);
            let shown = &text[piece.range.clone()];
            let missing = fonts.face_or_built_in(look).unsupported(shown);
            let mut start = 0;
            for word in shown.split([' ', '\t', '\r']) {
                let at = piece.range.start + start;
                start += word.len() + 1;
                if word.is_empty() {
                    continue;
                }
                let word: String = word
                    .chars()
                    .map(|character| if missing.contains(&character) { '?' } else { character })
                    .collect();
                words.push(TextPiece {
                    text: word.into(),
                    x: (line.x_of(at) * scale) as f32,
                    baseline: (baseline * scale) as f32,
                    font: fonts.screen_family(look.font.as_deref()).into(),
                    bold: look.style.bold,
                    italic: look.style.italic,
                    color,
                });
            }
            if look.underline {
                let thickness = pdf_write::UNDERLINE_THICKNESS * font_size;
                let top = baseline + pdf_write::UNDERLINE_OFFSET * font_size - thickness / 2.0;
                underlines.push(MarkupRect {
                    x: (piece.x * scale) as f32,
                    y: (top * scale) as f32,
                    width: (piece.width * scale) as f32,
                    height: (thickness * scale).max(1.0) as f32,
                    color,
                });
            }
        }
    }
    (words, underlines)
}

/// Turns the box being typed into a pending text box (one undo step), or
/// drops it when nothing was typed. Safe to call at any time: without a box
/// being typed it does nothing, which is what makes "commit before anything
/// that would lose the text" cheap to sprinkle around.
fn commit_text_box(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let Some(draft) = cache.borrow_mut().text_box_editing.take() else {
        return;
    };
    window.set_textbox_editing(false);
    window.set_textbox_text("".into());

    let (free_text, lacking) = {
        let state_ref = state.borrow();
        let fonts = state_ref.text_fonts();
        let (text, runs, lacking) = cleaned(draft.content.text(), draft.content.runs(), fonts);
        if text.is_empty() && draft.replaces.is_none() {
            return;
        }
        let Some(page_size) =
            state_ref.document().and_then(|document| document.page_size(draft.page).ok())
        else {
            return;
        };
        // The box grows downwards to hold every line, as the typing box did.
        let needed = fonts.layout(&text, &runs, draft.font_size, draft.rect.width).height();
        let view_rect = fit_in_view(
            pdf_core::PageRect { height: draft.rect.height.max(needed), ..draft.rect },
            draft.rotation.apply_to_size(page_size),
        );
        let free_text = pdf_core::FreeText {
            page: draft.page,
            rect: view_rect_to_page(view_rect, page_size, draft.rotation),
            text,
            runs,
            font_size: draft.font_size,
            rotation: draft.rotation,
        };
        (free_text, lacking)
    };
    match draft.replaces {
        None => state.borrow_mut().add_free_text(free_text),
        Some(target) => {
            // Re-editing: emptied text removes the box; unchanged text
            // changes nothing.
            let replacement = (!free_text.text.is_empty()).then_some(free_text);
            state.borrow_mut().replace_text_box(target, replacement);
        }
    }
    // A full refresh: a box from the file that was just rewritten has to be
    // hidden natively as well as drawn as a pending one.
    refresh_view(window, state, cache);
    if let Some((font, characters)) = lacking.first() {
        window.notify(texts(window).invoke_replaced_characters(font.into(), characters.into()));
    }
}

/// Recomputes the pending text boxes' overlay at the current scale — each
/// drawn with the very lines the writer will produce — and re-places the
/// box being typed, if any.
fn rebuild_free_text_overlay(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let boxes: Vec<FreeTextBox> = {
        let state_ref = state.borrow();
        let cache_ref = cache.borrow();
        match state_ref.document() {
            Some(document) => state_ref
                .pending_free_texts()
                .iter()
                .enumerate()
                // The box being re-edited is shown by the typing box.
                .filter(|(index, _)| {
                    cache_ref.text_box_editing.as_ref().and_then(|draft| draft.replaces)
                        != Some(AnnotationTarget::PendingFreeText(*index))
                })
                .filter_map(|(_, free_text)| {
                    let page_size = document.page_size(free_text.page).ok()?;
                    let position = state_ref.order_position(free_text.page)?;
                    let placement = cache_ref.layout.placement(position);
                    let scale = cache_ref.scale;
                    // Stored in unrotated page space; shown in the page's
                    // current view. The text keeps the orientation it was
                    // typed in, so it turns by whatever the page has been
                    // turned since.
                    let view = state_ref.page_rotation(free_text.page);
                    let rect = view.apply_to_rect(free_text.rect, page_size);
                    let (text_width, text_height) = free_text
                        .rotation
                        .apply_to_size((free_text.rect.width, free_text.rect.height));
                    let turned =
                        (view.degrees() - free_text.rotation.degrees()).rem_euclid(360);
                    let fonts = state_ref.text_fonts();
                    let (text, runs) = (&free_text.text, &free_text.runs);
                    let layout = fonts.layout(text, runs, free_text.font_size, text_width);
                    let (pieces, underlines) =
                        drawn_text(fonts, text, runs, &layout, free_text.font_size, scale);
                    Some(FreeTextBox {
                        x: (placement.x + rect.x * scale) as f32,
                        y: (placement.y + rect.y * scale) as f32,
                        width: (rect.width * scale) as f32,
                        height: (rect.height * scale) as f32,
                        text_width: (text_width * scale) as f32,
                        text_height: (text_height * scale) as f32,
                        pieces: ModelRc::from(Rc::new(VecModel::from(pieces))),
                        underlines: ModelRc::from(Rc::new(VecModel::from(underlines))),
                        font_size: (free_text.font_size * scale) as f32,
                        padding: (pdf_write::FREE_TEXT_PADDING * scale) as f32,
                        rotation: turned as f32,
                    })
                })
                .collect(),
            None => Vec::new(),
        }
    };
    window.set_free_texts(ModelRc::from(Rc::new(VecModel::from(boxes))));
    place_text_box_editor(window, state, cache);
}

/// The font size and look the text controls currently stand for: those of the
/// selected words of the box being typed (or of what is typed next), else of
/// the selected text box, else the Text tool's setting for new boxes.
fn text_box_look(state: &AppState, cache: &ViewCache) -> (f64, CommonLook) {
    if let Some(draft) = cache.text_box_editing.as_ref() {
        return (draft.font_size, CommonLook::of(&draft.content.current_runs()));
    }
    if let Some(free_text) = state
        .selected_annotation()
        .and_then(|target| state.free_text_of(target))
    {
        return (free_text.font_size, CommonLook::of(&free_text.runs));
    }
    let look = state.text_box_look();
    let size = f64::from(state.markup_settings().text_size());
    (size, CommonLook::of(&[TextRun { len: 0, look }]))
}

/// Opens the font list on the font of whatever is in hand.
fn open_font_picker(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let state_ref = state.borrow();
    let current = text_box_look(&state_ref, &cache.borrow()).1.font;
    let installed = state_ref.text_fonts().installed();
    let names: Vec<slint::SharedString> = std::iter::once(BUILT_IN_FONT_NAME)
        .chain(installed.iter().map(|font| font.family.as_str()))
        .map(Into::into)
        .collect();
    // -1, no row, when the words are in several fonts.
    let index = match current {
        None => -1,
        Some(current) => current
            .and_then(|current| installed.iter().position(|font| font.family == current))
            .and_then(|index| i32::try_from(index + 1).ok())
            .unwrap_or(0),
    };
    window.set_font_names(ModelRc::from(Rc::new(VecModel::from(names))));
    window.set_font_index(index);
    window.set_font_picker_open(true);
}

/// Gives whatever is in hand the font at `index` of the font list (0 is
/// Helvetica).
fn choose_font(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, index: usize) {
    let font = match index.checked_sub(1) {
        None => None,
        Some(index) => match state.borrow().text_fonts().installed().get(index) {
            Some(font) => Some(font.family.clone()),
            None => return,
        },
    };
    let look = LookChange { font: Some(font), ..LookChange::default() };
    restyle_text_box(window, state, cache, TextBoxChange { look, ..TextBoxChange::default() });
}

/// The "B", "I" and "U" buttons (0, 1, 2): turns bold, italic or underline on
/// for whatever is in hand, or off when all of it already has it.
fn toggle_text_style(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, which: i32) {
    let (_, common) = text_box_look(&state.borrow(), &cache.borrow());
    let look = match which {
        0 => LookChange { bold: Some(!common.style.bold), ..LookChange::default() },
        1 => LookChange { italic: Some(!common.style.italic), ..LookChange::default() },
        _ => LookChange { underline: Some(!common.underline), ..LookChange::default() },
    };
    restyle_text_box(window, state, cache, TextBoxChange { look, ..TextBoxChange::default() });
}

/// Syncs the text controls (size label, palette, active colour) and the
/// pointer badge's colour to the toolbar — see [`text_box_look`] for what
/// they show.
fn refresh_text_box_settings(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let state_ref = state.borrow();
    let (size, look) = text_box_look(&state_ref, &cache.borrow());
    let font = look.font.as_ref().map_or_else(
        || texts(window).invoke_several_fonts(),
        |font| font_name(font.as_deref()).into(),
    );
    window.set_textbox_font_label(font);
    window.set_textbox_bold_active(look.style.bold);
    window.set_textbox_italic_active(look.style.italic);
    window.set_textbox_underline_active(look.underline);
    // The badge follows the Text tool's own setting: it announces what a
    // *new* box will look like.
    let tool_color = state_ref.markup_settings().text_color();
    window.set_text_tool_color(slint::Color::from_rgb_u8(tool_color.r, tool_color.g, tool_color.b));
    // Whole sizes print bare ("12"), odd ones from other programs keep
    // their fraction ("9.5").
    let label = if size.fract() == 0.0 {
        format!("{size:.0}")
    } else {
        format!("{size:.1}")
    };
    window.set_textbox_size_label(label.into());
    window.set_textbox_palette(palette_model(window, &LINE_PALETTE));
    let index = LINE_PALETTE
        .iter()
        .position(|&known| Some(known) == look.color)
        .and_then(|index| i32::try_from(index).ok())
        .unwrap_or(-1);
    window.set_textbox_color_index(index);
}

/// A palette as the swatches show it: colours with their names.
fn palette_model(window: &AppWindow, colors: &[pdf_core::Rgb]) -> ModelRc<PaletteColor> {
    let swatches: Vec<PaletteColor> = colors
        .iter()
        .map(|&color| PaletteColor {
            color: slint::Color::from_rgb_u8(color.r, color.g, color.b),
            name: texts(window).invoke_color_name(color_name(color).into()),
        })
        .collect();
    ModelRc::from(Rc::new(VecModel::from(swatches)))
}

/// The palette to show, unless it is the one `shown`: replacing it would make
/// the swatches anew, and the one with the keyboard would lose it.
fn changed_palette(
    window: &AppWindow,
    shown: &ModelRc<PaletteColor>,
    colors: &[pdf_core::Rgb],
) -> Option<ModelRc<PaletteColor>> {
    let palette = palette_model(window, colors);
    (!shown.iter().eq(palette.iter())).then_some(palette)
}

/// How large the organizer shows the pages now.
fn grid_page_size(window: &AppWindow) -> PageSize {
    usize::try_from(window.get_grid_page_size())
        .ok()
        .and_then(|index| PageSize::ALL.get(index).copied())
        .unwrap_or_default()
}

/// Applies the saved theme and wires View ▸ Theme.
pub fn wire_interface(window: &AppWindow, settings: InterfaceSettings) {
    show_theme(window, settings.theme());
    show_language(window, settings.language());
    let panel = settings.panel();
    window.set_panel_shown(panel.shown);
    window.set_panel_width(panel.width as f32);
    window.set_sidebar_tab(panel.tab as i32);
    let size = PageSize::ALL.iter().position(|&size| size == settings.page_size());
    window.set_grid_page_size(size.unwrap_or(1) as i32);
    window.set_single_keys(settings.single_keys());
    window.set_respect_restrictions(settings.respects_restrictions());

    let settings = Rc::new(RefCell::new(settings));
    let weak = window.as_weak();
    let settings_theme = settings.clone();
    window.on_theme_selected(move |index| {
        let Some(window) = weak.upgrade() else { return };
        let chosen = usize::try_from(index)
            .ok()
            .and_then(|index| ThemeChoice::ALL.get(index).copied())
            .unwrap_or_default();
        if let Err(error) = settings_theme.borrow_mut().set_theme(chosen) {
            eprintln!("could not save the interface settings: {error}");
        }
        show_theme(&window, chosen);
    });

    let weak = window.as_weak();
    let settings_language = settings.clone();
    window.on_language_selected(move |index| {
        let Some(window) = weak.upgrade() else { return };
        let chosen = usize::try_from(index)
            .ok()
            .and_then(|index| LanguageChoice::ALL.get(index).copied())
            .unwrap_or_default();
        if let Err(error) = settings_language.borrow_mut().set_language(chosen) {
            eprintln!("could not save the interface settings: {error}");
        }
        show_language(&window, chosen);
        window.invoke_texts_changed();
    });

    let weak = window.as_weak();
    let settings_size = settings.clone();
    window.on_grid_page_size_chosen(move || {
        let Some(window) = weak.upgrade() else { return };
        if let Err(error) = settings_size.borrow_mut().set_page_size(grid_page_size(&window)) {
            eprintln!("could not save the interface settings: {error}");
        }
    });

    let weak = window.as_weak();
    let settings_keys = settings.clone();
    window.on_single_keys_changed(move || {
        let Some(window) = weak.upgrade() else { return };
        if let Err(error) = settings_keys.borrow_mut().set_single_keys(window.get_single_keys()) {
            eprintln!("could not save the interface settings: {error}");
        }
    });

    let weak = window.as_weak();
    let settings_limits = settings.clone();
    window.on_respect_restrictions_changed(move || {
        let Some(window) = weak.upgrade() else { return };
        if let Err(error) = settings_limits.borrow_mut().set_respect_restrictions(window.get_respect_restrictions()) {
            eprintln!("could not save the interface settings: {error}");
        }
    });

    let weak = window.as_weak();
    window.on_panel_changed(move || {
        let Some(window) = weak.upgrade() else { return };
        let panel = SidePanel {
            shown: window.get_panel_shown(),
            width: window.get_panel_width().round() as u32,
            tab: u32::try_from(window.get_sidebar_tab()).unwrap_or(0),
        };
        if let Err(error) = settings.borrow_mut().set_panel(panel) {
            eprintln!("could not save the interface settings: {error}");
        }
    });
}

/// File ▸ Properties, and About's version.
fn wire_properties(window: &AppWindow, state: SharedAppState, desktop: Rc<dyn Desktop>) {
    window.set_app_version(env!("CARGO_PKG_VERSION").into());
    let weak = window.as_weak();
    let state_show = state.clone();
    window.on_properties_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        let state_ref = state_show.borrow();
        let Some(document) = state_ref.document() else { return };
        let folder = document.path().parent().unwrap_or(document.path());
        window.set_properties_folder(folder.display().to_string().into());
        window.set_properties_size(
            std::fs::metadata(document.path())
                .map_or_else(|_| texts(&window).invoke_size_unknown(), |file| file_size(file.len()).into()),
        );
        window.set_properties_message("".into());
        window.set_info_dialog(1);
    });

    let weak = window.as_weak();
    window.on_open_folder_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        let state_ref = state.borrow();
        let Some(folder) = state_ref.document().and_then(|document| document.path().parent()) else {
            return;
        };
        if let Err(error) = desktop.open_external(ExternalTarget::Folder(folder.to_path_buf())) {
            let error = AppError::Io { path: folder.to_owned(), source: error };
            window.set_properties_message(texts(&window).invoke_folder_not_opened(reason(&texts(&window), &error)));
        }
    });
}

/// A file's size the way people read it.
fn file_size(bytes: u64) -> String {
    let kilobytes = bytes as f64 / 1000.0;
    if kilobytes < 1000.0 {
        format!("{kilobytes:.1} kB")
    } else {
        format!("{:.1} MB", kilobytes / 1000.0)
    }
}

fn show_language(window: &AppWindow, language: LanguageChoice) {
    let code = language.code(sys_locale::get_locale().as_deref());
    if let Err(error) = slint::select_bundled_translation(code) {
        eprintln!("the interface stays in English: {error}");
    }
    let index = LanguageChoice::ALL.iter().position(|&choice| choice == language);
    window.set_language(index.unwrap_or(0) as i32);
}

/// Gives the texts that stay on screen again, in the language now in use.
fn renew_texts(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    window.notify("");
    window.notify_error("");
    if !window.get_ocr_notice().is_empty() {
        if let Some(document) = state.borrow().document() {
            window.set_ocr_notice(texts(window).invoke_scanned_pages(document.image_only_count() as i32));
        }
    }
    refresh_signatures(window, state);
    refresh_markup_settings(window, state);
    refresh_text_box_settings(window, state, cache);
    refresh_annotation_selection(window, state, cache);
    refresh_batch_ui(window, state, cache);
}

fn show_theme(window: &AppWindow, theme: ThemeChoice) {
    let index = match theme {
        ThemeChoice::System => 0,
        ThemeChoice::Light => 1,
        ThemeChoice::Dark => 2,
    };
    window.invoke_apply_theme(index);
    window.set_theme(index);
}

/// Wires the text-box tool's own callbacks: the typing box losing the
/// focus, and the size / colour controls. (Press, drag and release arrive
/// through the canvas callbacks in `wire_selection`.)
fn wire_text_boxes(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    refresh_text_box_settings(window, &state, &cache);
    wire_typing_box(window, state.clone(), cache.clone());

    let state_commit = state.clone();
    let cache_commit = cache.clone();
    // Toolbar "Delete annotation" / Edit menu / Delete key: remove the
    // selected annotation. The view refresh hides it natively when it was
    // already in the file, and rebuilds the pending overlays otherwise.
    let weak = window.as_weak();
    let state_delete = state.clone();
    let cache_delete = cache.clone();
    window.on_annotation_delete_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_delete, Need::Comment) {
            return;
        }
        if !state_delete.borrow_mut().delete_selected_annotation() {
            return;
        }
        refresh_view(&window, &state_delete, &cache_delete);
        window.notify(texts(&window).invoke_annotation_deleted());
    });

    // Pointer moved over the page with the Select tool: tell the canvas
    // what is under it, so the cursor can say what a press would do — move
    // a text box, pick a markup, or select text.
    let weak = window.as_weak();
    let state_hover = state.clone();
    let cache_hover = cache.clone();
    window.on_canvas_hovered(move |x, y| {
        let Some(window) = weak.upgrade() else { return };
        // The cursor keeps saying what the drag does, wherever it goes.
        if cache_hover.borrow().text_box_move.is_some() {
            return;
        }
        let handle = resize_handle_at(
            &window, &state_hover.borrow(), &cache_hover.borrow(), f64::from(x), f64::from(y),
        );
        let stamping = state_hover.borrow().tool() == Tool::Stamp;
        let target = {
            let state_ref = state_hover.borrow();
            text_box_point(&window, &state_ref, &cache_hover.borrow(), None, f64::from(x), f64::from(y))
                .and_then(|(_, page, view_point)| {
                    let page_size = state_ref.document()?.page_size(page).ok()?;
                    let point = state_ref
                        .page_rotation(page)
                        .unapply_to_point(view_point, page_size);
                    // The stamp tool only takes hold of stamps.
                    let target = if stamping {
                        state_ref.stamp_at(page, point)?
                    } else {
                        state_ref.annotation_at(page, point)?
                    };
                    Some((target, state_ref.annotation_kind(target)?))
                })
        };
        let mut hover = match target {
            Some((AnnotationTarget::PendingStamp(_), _)) => 2,
            Some((_, pdf_core::AnnotationKind::FreeText)) => 2,
            Some(_) => 1,
            None => 0,
        };
        // It can be picked, and no more.
        if hover == 2 && !state_hover.borrow().may(Need::Comment) {
            hover = 1;
        }
        if let Some(Handle { x, y }) = handle {
            hover = match (x, y) {
                (_, 0) => 6,
                (0, _) => 7,
                _ if x == y => 4,
                _ => 5,
            };
        }
        // Our own annotations come first; a link is what is left under the
        // pointer. Resting on one outlines it and, after a moment, previews
        // where it leads.
        cache_hover.borrow_mut().link_hover_at = (f64::from(x), f64::from(y));
        let link = if hover == 0 && !stamping {
            hovered_link_at(&window, &state_hover.borrow(), &cache_hover.borrow(), f64::from(x), f64::from(y))
        } else {
            None
        };
        if link.is_some() {
            hover = 3;
        }
        set_hovered_link(&window, &state_hover, &cache_hover, link);
        // Set only on a change: this runs on every pointer move.
        if window.get_hover_kind() != hover {
            window.set_hover_kind(hover);
        }
    });

    // "Edit text" / double click: re-edit the selected text box.
    let weak = window.as_weak();
    let state_edit = state.clone();
    let cache_edit = cache.clone();
    window.on_annotation_edit_requested(move || {
        if let Some(window) = weak.upgrade() {
            reedit_selected_text_box(&window, &state_edit, &cache_edit);
        }
    });

    // A swatch while text markup is selected: recolour it.
    let weak = window.as_weak();
    let state_color = state.clone();
    let cache_color = cache.clone();
    window.on_annotation_color_selected(move |index| {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_color, Need::Comment) {
            return;
        }
        let color = {
            let state_ref = state_color.borrow();
            let kind = state_ref
                .selected_annotation()
                .and_then(|target| state_ref.annotation_kind(target));
            match kind {
                Some(pdf_core::AnnotationKind::Markup(kind)) => usize::try_from(index)
                    .ok()
                    .and_then(|index| palette(kind).get(index).copied()),
                _ => None,
            }
        };
        let Some(color) = color else { return };
        if state_color.borrow_mut().recolor_selected_markup(color) {
            refresh_view(&window, &state_color, &cache_color);
        }
    });

    let weak = window.as_weak();
    let state_kind = state.clone();
    let cache_kind = cache.clone();
    window.on_annotation_markup_kind_selected(move |index| {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_kind, Need::Comment) {
            return;
        }
        let Some(&kind) = usize::try_from(index).ok().and_then(|index| MARKUP_KINDS.get(index)) else {
            return;
        };
        if state_kind.borrow_mut().change_selected_markup_kind(kind) {
            refresh_view(&window, &state_kind, &cache_kind);
        }
    });

    // Right click: with nothing selected, the annotation there is.
    let weak = window.as_weak();
    let state_pick = state.clone();
    let cache_pick = cache.clone();
    window.on_context_pick(move |x, y| {
        let Some(window) = weak.upgrade() else { return };
        clear_link_hover(&window, &cache_pick);
        if state_pick.borrow().selection().is_none() && state_pick.borrow().tool() == Tool::SelectText {
            pick_annotation_at(&window, &state_pick, &cache_pick, f64::from(x), f64::from(y));
        }
    });

    let weak = window.as_weak();
    window.on_textbox_commit(move || {
        if let Some(window) = weak.upgrade() {
            commit_text_box(&window, &state_commit, &cache_commit);
        }
    });

    // The text controls. A change goes to whatever is in hand — see
    // `restyle_text_box`.
    let weak = window.as_weak();
    let state_size = state.clone();
    let cache_size = cache.clone();
    window.on_textbox_size_step(move |steps| {
        let Some(window) = weak.upgrade() else { return };
        let size = text_box_look(&state_size.borrow(), &cache_size.borrow()).0;
        let stepped = crate::markup_settings::stepped_text_size(size, steps);
        let change = TextBoxChange { size: Some((stepped, steps)), ..TextBoxChange::default() };
        restyle_text_box(&window, &state_size, &cache_size, change);
    });

    let weak = window.as_weak();
    let state_fonts = state.clone();
    let cache_fonts = cache.clone();
    window.on_font_picker_requested(move || {
        if let Some(window) = weak.upgrade() {
            open_font_picker(&window, &state_fonts, &cache_fonts);
        }
    });

    let weak = window.as_weak();
    let state_font = state.clone();
    let cache_font = cache.clone();
    window.on_font_chosen(move |index| {
        let Some(window) = weak.upgrade() else { return };
        window.set_font_picker_open(false);
        if let Ok(index) = usize::try_from(index) {
            choose_font(&window, &state_font, &cache_font, index);
        }
    });

    let weak = window.as_weak();
    let state_style = state.clone();
    let cache_style = cache.clone();
    window.on_textbox_style_toggled(move |which| {
        if let Some(window) = weak.upgrade() {
            toggle_text_style(&window, &state_style, &cache_style, which);
        }
    });

    let weak = window.as_weak();
    window.on_textbox_color_selected(move |index| {
        let Some(window) = weak.upgrade() else { return };
        let Ok(index) = usize::try_from(index) else { return };
        if let Some(&color) = LINE_PALETTE.get(index) {
            let look = LookChange { color: Some(color), ..LookChange::default() };
            let change = TextBoxChange { look, ..TextBoxChange::default() };
            restyle_text_box(&window, &state, &cache, change);
        }
    });
}

/// A change made with the text controls; what is `None` stays as it is.
#[derive(Default)]
struct TextBoxChange {
    /// The new size, and the steps along the listed sizes that led to it.
    size: Option<(f64, i32)>,
    look: LookChange,
}

/// Applies a change from the text controls to whatever is in hand:
/// - in the box being typed, a look goes to the selected words or, with none
///   selected, to what is typed next; a size goes to the whole box. For a
///   *new* box the Text tool's setting follows (not when only some words were
///   changed), so the next one starts the same;
/// - else the selected text box is restyled whole (one undo step; a box
///   already in the file is rewritten), leaving the tool's setting alone;
/// - else it is the Text tool's setting for new boxes that changes.
///
/// A change the font does not allow is refused with the reason.
fn restyle_text_box(
    window: &AppWindow,
    state: &SharedAppState,
    cache: &SharedViewCache,
    change: TextBoxChange,
) {
    let typing = cache.borrow().text_box_editing.is_some();
    let selected_text_box = !typing && {
        let state_ref = state.borrow();
        state_ref.selected_annotation().and_then(|target| state_ref.annotation_kind(target))
            == Some(pdf_core::AnnotationKind::FreeText)
    };
    let outcome = if typing {
        restyle_typed_words(state, cache, &change)
    } else if selected_text_box {
        let size = change.size.map(|(size, _)| size);
        let outcome = state.borrow_mut().restyle_selected_text_box(size, &change.look);
        outcome.map(|(_, remark)| remark)
    } else {
        change_text_box_setting(state, &change)
    };
    if typing {
        place_text_box_editor(window, state, cache);
    } else if selected_text_box && outcome.is_ok() {
        // Hides a box from the file natively and redraws the pending copy
        // in its new look.
        refresh_view(window, state, cache);
    }
    refresh_text_box_settings(window, state, cache);
    if let Ok(Some(lack)) | Err(lack) = outcome {
        window.notify(crate::texts::lack(&texts(window), &lack));
    }
}

/// [`restyle_text_box`] for the box being typed.
fn restyle_typed_words(
    state: &SharedAppState,
    cache: &SharedViewCache,
    change: &TextBoxChange,
) -> Result<Option<Lack>, Lack> {
    let mut cache_ref = cache.borrow_mut();
    let Some(draft) = cache_ref.text_box_editing.as_mut() else {
        return Ok(None);
    };
    let new_box = draft.replaces.is_none();
    if let Some((size, steps)) = change.size {
        draft.font_size = size;
        draft.content.forget_undone();
        if new_box {
            state.borrow_mut().step_text_box_size(steps);
        }
    }
    let content = &mut draft.content;
    let selection = content.selection();
    if !selection.is_empty() {
        let state_ref = state.borrow();
        let (runs, remark) = restyled(
            content.text(),
            content.runs(),
            selection,
            &change.look,
            state_ref.text_fonts(),
        )?;
        content.set_runs(runs);
        return Ok(remark);
    }
    let caret = content.current_runs();
    let (runs, remark) = restyled("", &caret, 0..0, &change.look, state.borrow().text_fonts())?;
    // A size step leaves the look alone.
    if let Some(run) = runs.into_iter().next().filter(|run| caret.first() != Some(run)) {
        if new_box {
            state.borrow_mut().set_text_box_look(run.look.clone());
        }
        content.set_next_look(run.look);
    }
    Ok(remark)
}

/// [`restyle_text_box`] with nothing in hand: how new boxes will start.
fn change_text_box_setting(
    state: &SharedAppState,
    change: &TextBoxChange,
) -> Result<Option<Lack>, Lack> {
    let mut state_ref = state.borrow_mut();
    if let Some((_, steps)) = change.size {
        state_ref.step_text_box_size(steps);
    }
    let current = [TextRun { len: 0, look: state_ref.text_box_look() }];
    let (runs, remark) = restyled("", &current, 0..0, &change.look, state_ref.text_fonts())?;
    if let Some(run) = runs.into_iter().next().filter(|run| *run != current[0]) {
        state_ref.set_text_box_look(run.look);
    }
    Ok(remark)
}

/// Wires the typing box: the field reports its words and caret, and asks for
/// everything that depends on where the words are drawn, since it is not the
/// one drawing them.
fn wire_typing_box(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    let weak = window.as_weak();
    let (state_sync, cache_sync) = (state.clone(), cache.clone());
    window.on_textbox_synced(move |text, anchor, cursor| {
        let Some(window) = weak.upgrade() else { return };
        {
            let mut cache_ref = cache_sync.borrow_mut();
            let Some(draft) = cache_ref.text_box_editing.as_mut() else { return };
            let offset = |value| usize::try_from(value).unwrap_or(0);
            draft.content.sync(&text, offset(anchor), offset(cursor));
        }
        place_text_box_editor(&window, &state_sync, &cache_sync);
    });

    let weak = window.as_weak();
    let (state_compose, cache_compose) = (state.clone(), cache.clone());
    window.on_textbox_composing(move |text| {
        let Some(window) = weak.upgrade() else { return };
        {
            let mut cache_ref = cache_compose.borrow_mut();
            let Some(draft) = cache_ref.text_box_editing.as_mut() else { return };
            draft.composing = text.into();
        }
        place_text_box_editor(&window, &state_compose, &cache_compose);
    });

    let weak = window.as_weak();
    let cache_history = cache.clone();
    window.on_textbox_history(move |redo| {
        let mut span = TextSpan { anchor: -1, cursor: -1 };
        let Some(window) = weak.upgrade() else { return span };
        let mut cache_ref = cache_history.borrow_mut();
        let Some(draft) = cache_ref.text_box_editing.as_mut() else { return span };
        if draft.content.step_history(redo) {
            span = text_span(draft.content.anchor(), draft.content.cursor());
            let text = draft.content.text().into();
            drop(cache_ref);
            window.set_textbox_text(text);
        }
        span
    });

    let (state_key, cache_key) = (state.clone(), cache.clone());
    window.on_textbox_caret_key(move |key| {
        with_typed_layout(&state_key, &cache_key, |draft, layout| {
            let cursor = draft.content.cursor();
            layout_offset(match key {
                0 => layout.offset_on_next_line(cursor, false),
                1 => layout.offset_on_next_line(cursor, true),
                2 => layout.line_edge(cursor, false),
                _ => layout.line_edge(cursor, true),
            })
        })
        .unwrap_or(0)
    });

    let cache_scale = cache.clone();
    let (state_at, cache_at) = (state.clone(), cache.clone());
    window.on_textbox_offset_at(move |x, y| {
        let scale = cache_scale.borrow().scale;
        with_typed_layout(&state_at, &cache_at, |_, layout| {
            layout_offset(layout.offset_at(f64::from(x) / scale, f64::from(y) / scale))
        })
        .unwrap_or(0)
    });

    window.on_textbox_word_at(move |x, y| {
        let scale = cache.borrow().scale;
        with_typed_layout(&state, &cache, |draft, layout| {
            let word = word_around(
                draft.content.text(),
                layout.offset_at(f64::from(x) / scale, f64::from(y) / scale),
            );
            text_span(word.start, word.end)
        })
        .unwrap_or(TextSpan { anchor: 0, cursor: 0 })
    });
}

/// Runs `ask` on the box being typed and its layout, if there is one.
fn with_typed_layout<T>(
    state: &SharedAppState,
    cache: &SharedViewCache,
    ask: impl FnOnce(&TextBoxDraft, &pdf_write::TextLayout) -> T,
) -> Option<T> {
    let state_ref = state.borrow();
    let cache_ref = cache.borrow();
    let draft = cache_ref.text_box_editing.as_ref()?;
    let layout = state_ref.text_fonts().layout(
        draft.content.text(),
        draft.content.runs(),
        draft.font_size,
        draft.rect.width,
    );
    Some(ask(draft, &layout))
}

fn layout_offset(offset: usize) -> i32 {
    i32::try_from(offset).unwrap_or(i32::MAX)
}

fn text_span(anchor: usize, cursor: usize) -> TextSpan {
    TextSpan { anchor: layout_offset(anchor), cursor: layout_offset(cursor) }
}

/// The rectangle around all of them.
fn bounds_of(rects: &[SelectionRect]) -> SelectionRect {
    let Some((first, rest)) = rects.split_first() else {
        return SelectionRect::default();
    };
    rest.iter().fold(first.clone(), |all, rect| {
        let (x, y) = (all.x.min(rect.x), all.y.min(rect.y));
        SelectionRect {
            x,
            y,
            width: (all.x + all.width).max(rect.x + rect.width) - x,
            height: (all.y + all.height).max(rect.y + rect.height) - y,
        }
    })
}

/// Recomputes the selection overlay model at the current scale.
fn rebuild_selection_overlay(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    // The words are not there while others are tried in their place.
    let rects = if state.borrow().has_trial_text_edit() { Vec::new() } else { selected_rects(state, cache) };
    // Drives the toolbar's "Highlight" enablement.
    window.set_selection_bounds(bounds_of(&rects));
    window.set_selection_active(!rects.is_empty());
    window.set_selection_rects(ModelRc::from(Rc::new(VecModel::from(rects))));
}

/// Where the selected words are, or were before others were tried.
fn selected_rects(state: &SharedAppState, cache: &SharedViewCache) -> Vec<SelectionRect> {
    let state_ref = state.borrow();
    let cache_ref = cache.borrow();

    // Three layers must line up: an existing selection, its document, and
    // the page still being part of the pending view.
    let position = state_ref
        .selection()
        .and_then(|selection| state_ref.order_position(selection.page));
    match (state_ref.selection(), state_ref.document(), position) {
        (Some(selection), Some(document), Some(position)) => {
            let scale = cache_ref.scale;
            let rotation = state_ref.page_rotation(selection.page);
            let placement = cache_ref.layout.placement(position);
            // Selection rects live in unrotated page space; the overlay is
            // drawn in the rotated view.
            document
                .page_size(selection.page)
                .map(|page_size| {
                    selection
                        .rects
                        .iter()
                        .map(|&rect| rotation.apply_to_rect(rect, page_size))
                        .map(|rect| SelectionRect {
                            x: (placement.x + rect.x * scale) as f32,
                            y: (placement.y + rect.y * scale) as f32,
                            width: (rect.width * scale) as f32,
                            height: (rect.height * scale) as f32,
                        })
                        .collect()
                })
                .unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

/// Selects the image drawn under a viewport point, or clears the pick when
/// the click landed on no picture. Reuses the text-selection mapping, so a
/// rotated page hit-tests correctly.
fn pick_image_at(
    window: &AppWindow,
    state: &SharedAppState,
    cache: &SharedViewCache,
    x: f64,
    y: f64,
) {
    let mapped = {
        let state_ref = state.borrow();
        let cache_ref = cache.borrow();
        let canvas_width = f64::from(window.get_content_width()).max(canvas_size(window).0);
        match state_ref.document() {
            Some(document) if !state_ref.images().is_empty() => {
                let position = cache_ref
                    .layout
                    .page_at_point(x - cache_ref.content_offset(canvas_width), y);
                let original = state_ref.original_page(position);
                document.page_size(original).ok().map(|page_size| {
                    let rotation = state_ref.page_rotation(original);
                    let point = viewport_to_page_point(
                        window, &cache_ref, position, page_size, rotation, x, y,
                    );
                    (original, point)
                })
            }
            _ => None,
        }
    };
    let changed = match mapped {
        Some((page, point)) => state.borrow_mut().select_image_at(page, point),
        None => {
            let had = state.borrow().selected_image().is_some();
            state.borrow_mut().clear_image_selection();
            had
        }
    };
    if changed {
        refresh_image_selection(window, state, cache);
    }
}

/// Rebuilds the picked-image outline and the toolbar's enablement.
fn refresh_image_selection(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let state_ref = state.borrow();
    let cache_ref = cache.borrow();
    let rects: Vec<SelectionRect> = match (state_ref.document(), state_ref.selected_image()) {
        (Some(document), Some(image)) => {
            let placed = document.page_size(image.page).ok().and_then(|page_size| {
                let position = state_ref.order_position(image.page)?;
                let rect = state_ref
                    .page_rotation(image.page)
                    .apply_to_rect(image.rect, page_size);
                let placement = cache_ref.layout.placement(position);
                let scale = cache_ref.scale;
                Some(SelectionRect {
                    x: (placement.x + rect.x * scale) as f32,
                    y: (placement.y + rect.y * scale) as f32,
                    width: (rect.width * scale) as f32,
                    height: (rect.height * scale) as f32,
                })
            });
            placed.into_iter().collect()
        }
        _ => Vec::new(),
    };
    window.set_image_selected(!rects.is_empty());
    if rects.is_empty() && window.get_tool() == tool_index(Tool::PickImage) {
        window.set_selected_item("".into());
    }
    window.set_image_selection_rects(ModelRc::from(Rc::new(VecModel::from(rects))));
}

/// Decodes a staged replacement into a Slint image, memoized per path.
///
/// Decoding goes through the workspace `image` crate — the same codecs
/// `pdf-write` uses when it writes the swap — so the preview can never show
/// something the writer would refuse, or refuse something it would accept.
/// The memo caches failures too: a file that will not decode must not be
/// re-read on every zoom step. It is keyed by path, so re-picking a
/// different file for the same picture simply misses.
fn preview_image(cache: &SharedViewCache, path: &Path) -> Option<Image> {
    if let Some(cached) = cache.borrow().preview_images.get(path) {
        return cached.clone();
    }
    let decoded = image::open(path).ok().map(|decoded| {
        let rgba = decoded.to_rgba8();
        let (width, height) = rgba.dimensions();
        Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
            rgba.as_raw(),
            width,
            height,
        ))
    });
    cache
        .borrow_mut()
        .preview_images
        .insert(path.to_path_buf(), decoded.clone());
    decoded
}

/// Rebuilds the staged-image-replacement overlay: each swap is painted over
/// the frame the original picture occupies, so it shows before the file is
/// written (Poppler renders the document on disk, which still holds the old
/// picture).
///
/// One entry per *occurrence*: an image object drawn on several pages is
/// rewritten in place, so every one of them changes — which is exactly what
/// the confirmation modal warns about, now visible.
fn rebuild_image_previews(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    // Decode first: `preview_image` borrows the view cache mutably, so it
    // cannot run inside the placement pass below, which holds it shared.
    let staged: Vec<(pdf_core::ImageId, Image)> = {
        let state_ref = state.borrow();
        state_ref
            .image_edits()
            .iter()
            .filter_map(|edit| Some((edit.id, preview_image(cache, &edit.replacement)?)))
            .collect()
    };

    let state_ref = state.borrow();
    let cache_ref = cache.borrow();
    let previews: Vec<ImagePreview> = match state_ref.document() {
        Some(document) => staged
            .iter()
            .flat_map(|(id, image)| {
                state_ref
                    .images()
                    .iter()
                    .filter(move |occurrence| occurrence.id == *id)
                    .filter_map(|occurrence| {
                        let position = state_ref.order_position(occurrence.page)?;
                        let page_size = document.page_size(occurrence.page).ok()?;
                        let rotation = state_ref.page_rotation(occurrence.page);
                        let rect = rotation.apply_to_rect(occurrence.rect, page_size);
                        let placement = cache_ref.layout.placement(position);
                        let scale = cache_ref.scale;
                        Some(ImagePreview {
                            x: (placement.x + rect.x * scale) as f32,
                            y: (placement.y + rect.y * scale) as f32,
                            width: (rect.width * scale) as f32,
                            height: (rect.height * scale) as f32,
                            image: image.clone(),
                            rotation: rotation.degrees() as f32,
                        })
                    })
            })
            .collect(),
        None => Vec::new(),
    };
    window.set_image_previews(ModelRc::from(Rc::new(VecModel::from(previews))));
}

/// Runs `work`, which writes a document, off the UI thread. Meanwhile the
/// window answers and shows `text`, but takes no changes: they would not be
/// in the file. It does not close either, see [`leave_after_writing`].
async fn write_in_background<T: Send + 'static, E: Into<AppError> + Send + 'static>(
    window: &AppWindow,
    text: slint::SharedString,
    work: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> Result<T, AppError> {
    window.invoke_focus_document();
    window.set_writing(text);
    let result = crate::background::run(work).await;
    window.set_writing(Default::default());
    match result {
        Some(result) => result.map_err(Into::into),
        None => Err(AppError::Stopped),
    }
}

/// Closes the window if that was asked for while a document was being
/// written, and says whether it did. After a failure, or with changes that
/// were not part of what was written, the window stays.
fn leave_after_writing(window: &AppWindow, written: bool, all_saved: bool) -> bool {
    if !window.get_close_after_writing() {
        return false;
    }
    window.set_close_after_writing(false);
    if !written {
        return false;
    }
    if all_saved {
        let _ = window.hide();
    } else {
        window.invoke_quit_requested();
    }
    all_saved
}

fn shown(path: &Path) -> slint::SharedString {
    path.display().to_string().into()
}

/// The name of the open document without its extension, for the names of the
/// files made from it.
fn stem_of(window: &AppWindow, path: &Path) -> slint::SharedString {
    match path.file_stem() {
        Some(stem) => stem.to_string_lossy().into_owned().into(),
        None => texts(window).invoke_untitled(),
    }
}

/// A failure to write: `why`, and that there is no file.
fn notify_nothing_written(window: &AppWindow, error: &AppError) {
    let why = reason(&texts(window), error);
    window.notify_error(if left_out(error) {
        texts(window).invoke_nothing_saved(why)
    } else {
        texts(window).invoke_nothing_written(why)
    });
}

/// Whether nothing was written because it would have lacked a change, or for
/// lack of qpdf. Then the
/// name and the folder have nothing to do with it.
fn left_out(error: &AppError) -> bool {
    use pdf_write::WriteError;
    matches!(error, AppError::Write(WriteError::NotIncluded(_) | WriteError::NoQpdf | WriteError::Locked(_)))
}

fn file_name_of(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

/// Runs a task that takes its time, on this thread.
fn spawn(task: impl std::future::Future<Output = ()> + 'static) {
    if let Err(error) = slint::spawn_local(task) {
        eprintln!("failed to spawn a task: {error}");
    }
}

/// Goes where the document was being left for, now that its changes are in a
/// file, and says whether it did. After a failure it stays.
fn go_on(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, written: bool) -> bool {
    let leaving = cache.borrow_mut().leaving.take();
    if leave_after_writing(window, written, true) {
        return true;
    }
    match leaving {
        Some(leaving) if written => {
            leave_now(window, state, cache, leaving);
            true
        }
        _ => false,
    }
}

/// Raises the warning that `step` will spoil the digital signatures. The
/// question about the changes, if there is one, waits behind.
fn warn_signed(window: &AppWindow, step: SignedStep) {
    window.set_signed_step(step);
}

fn signatures_to_lose(state: &SharedAppState) -> bool {
    state.borrow().document().is_some_and(Document::has_signatures_to_lose)
}

/// The answer that a task waits for, see [`ask_loss`].
#[derive(Clone, Default)]
struct Answer(Rc<RefCell<(Option<i32>, Option<std::task::Waker>)>>);

impl Answer {
    fn give(&self, answer: i32) {
        let waker = {
            let mut inside = self.0.borrow_mut();
            inside.0 = Some(answer);
            inside.1.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    async fn wait(self) -> i32 {
        std::future::poll_fn(|context| {
            let mut inside = self.0.borrow_mut();
            match inside.0.take() {
                Some(answer) => std::task::Poll::Ready(answer),
                None => {
                    inside.1 = Some(context.waker().clone());
                    std::task::Poll::Pending
                }
            }
        })
        .await
    }
}

/// Asks whether to go on, now that something of the document will be lost. The
/// answer is that of `loss-answered` in `app.slint`.
async fn ask_loss(window: &AppWindow, cache: &SharedViewCache, step: LossStep, protection: bool, signatures: bool) -> i32 {
    let answer = Answer::default();
    // One that nobody will answer any more.
    if let Some(before) = cache.borrow_mut().loss_answer.replace(answer.clone()) {
        before.give(0);
    }
    window.set_loss_protection(protection);
    window.set_loss_signatures(signatures);
    window.set_loss_step(step);
    answer.wait().await
}

/// Warns, before `step`, of what the open document has that the new file will
/// not. Says whether to go on.
async fn may_lose(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, step: LossStep) -> bool {
    let protection = state.borrow().document().is_some_and(|document| document.protection().is_some());
    // A picture has no signatures to begin with.
    let signatures = step != LossStep::Export && signatures_to_lose(state);
    !(protection || signatures) || ask_loss(window, cache, step, protection, signatures).await == 1
}

/// Writes `output` with its protection; if that can't be, asks how.
async fn write_protected(
    window: &AppWindow,
    cache: &SharedViewCache,
    mut output: Output,
    target: &Path,
    write: impl Fn(&Output) -> Result<(), AppError> + Clone + Send + 'static,
) -> Result<(), AppError> {
    use pdf_write::{Keep, WriteError};
    loop {
        let text = texts(window).invoke_saving(file_name_of(target).into());
        let (asked, write) = (output.clone(), write.clone());
        let written = write_in_background(window, text, move || write(&asked)).await;
        let Err(AppError::Write(WriteError::ProtectionNotKept { only_method })) = written else {
            return written;
        };
        if !only_method && output.require(Need::Everything).is_err() {
            // Without its protection it would lose its limits.
            return Err(AppError::NotAllowed(Need::Everything));
        }
        let step = if only_method { LossStep::SaveOtherMethod } else { LossStep::SaveUnprotected };
        output.keep = match ask_loss(window, cache, step, true, false).await {
            1 => Keep::Passwords,
            2 => Keep::Nothing,
            _ => return written,
        };
    }
}

/// Whether the user, asked about the protection, chose not to save.
fn is_unanswered(error: &AppError) -> bool {
    matches!(error, AppError::Write(pdf_write::WriteError::ProtectionNotKept { .. }))
}

/// Says where the document, open again, was saved.
fn notify_saved(window: &AppWindow, path: &Path) {
    let words = texts(window);
    window.notify(if window.get_weak_protection() {
        words.invoke_saved_weak(shown(path))
    } else {
        words.invoke_saved(shown(path))
    });
}

/// Writes the pending edits back onto the open file, then reopens it: the
/// edits are now part of the file and the pending state resets, so that
/// saving again never applies them twice.
async fn save_in_place(window: AppWindow, state: SharedAppState, cache: SharedViewCache) {
    let output = {
        let state_ref = state.borrow();
        Output::of(&state_ref).filter(|_| state_ref.has_unsaved_edits())
    };
    let Some(output) = output else {
        go_on(&window, &state, &cache, true);
        return;
    };
    let source = output.source.clone();
    let target = source.clone();
    let written = write_protected(&window, &cache, output, &source, move |output| output.save(&target)).await;
    if go_on(&window, &state, &cache, written.is_ok()) {
        return;
    }
    match written {
        Ok(()) => {
            // The file has the pages as they are on screen now, so the
            // view stays where it is.
            let place = window.get_scroll_y();
            open_saved(&window, &state, &cache, &source);
            window.set_scroll_y(place);
            render_visible(&window, &state, &cache);
            notify_saved(&window, &source);
        }
        Err(error) if is_unanswered(&error) => {}
        Err(error) if left_out(&error) => notify_nothing_written(&window, &error),
        Err(error) => {
            window.notify_error(texts(&window).invoke_not_saved(reason(&texts(&window), &error)));
        }
    }
}

/// The name offered for a copy, which says what it has that the document has
/// not.
fn copy_name(window: &AppWindow, state: &AppState, output: &Output) -> String {
    let edits = &output.edits;
    let kind = if !state.has_unsaved_edits() {
        CopyKind::Copy
    } else if !edits.form_values.is_empty() {
        CopyKind::Filled
    } else if !edits.ocr_text.is_empty() {
        CopyKind::Searchable
    } else if edits.markups.iter().all(|markup| markup.kind == pdf_core::MarkupKind::Highlight)
        && !edits.markups.is_empty()
    {
        CopyKind::Highlighted
    } else if !edits.markups.is_empty() {
        CopyKind::Marked
    } else if !edits.free_texts.is_empty() {
        CopyKind::Annotated
    } else if !edits.stamps.is_empty() {
        CopyKind::Stamped
    } else if !edits.rotations.is_empty() {
        CopyKind::Rotated
    } else if !edits.image_edits.is_empty() {
        CopyKind::Images
    } else if !edits.text_edits.is_empty()
        || !edits.deleted_annotations.is_empty()
        || state.pages_deleted()
    {
        CopyKind::Edited
    } else {
        CopyKind::Reordered
    };
    format!("{}.pdf", texts(window).invoke_copy_name(kind, stem_of(window, &output.source)))
}

/// "Save As…": asks where, and writes a copy there. Not saving leaves the
/// document as it was.
async fn save_as(window: AppWindow, state: SharedAppState, cache: SharedViewCache) {
    let suggested = {
        let state_ref = state.borrow();
        Output::of(&state_ref).map(|output| (copy_name(&window, &state_ref, &output), output.source))
    };
    let Some((suggested, source)) = suggested else { return };
    let words = texts(&window);
    let (title, desktop) = {
        let cache_ref = cache.borrow();
        let title = match cache_ref.leaving {
            Some(_) => words.invoke_save_closing_title(),
            None => words.invoke_save_copy_title(),
        };
        (title, cache_ref.desktop.clone())
    };
    let picked = desktop
        .pick(
            FilePick::save_file(title)
                .with_filter(words.invoke_pdf_files(), &["pdf"])
                .with_file_name(suggested)
                .with_directory(source.parent()),
        )
        .await;
    // Another document may have been opened meanwhile.
    let same = state.borrow().document().is_some_and(|document| document.path() == source);
    match picked.into_iter().next() {
        Some(picked) if same => save_copy(window, state, cache, picked).await,
        _ => cache.borrow_mut().leaving = None,
    }
}

/// Writes the document as it is on screen now to `target`, and goes on
/// reading there.
async fn save_copy(window: AppWindow, state: SharedAppState, cache: SharedViewCache, target: std::path::PathBuf) {
    commit_text_box(&window, &state, &cache);
    let Some(output) = Output::of(&state.borrow()) else { return };
    let signed = state.borrow().has_unsaved_edits() && signatures_to_lose(&state);
    let copy = target.clone();
    let written = write_protected(&window, &cache, output, &target, move |output| {
        // The signed original is to stay as it is.
        if signed { output.save_apart(&copy) } else { output.save_copy(&copy) }
    })
    .await;
    if go_on(&window, &state, &cache, written.is_ok()) {
        return;
    }
    match written {
        Ok(()) => {
            // Both edits show natively there, and the pending state resets.
            open_saved(&window, &state, &cache, &target);
            notify_saved(&window, &target);
        }
        Err(error) if is_unanswered(&error) => {}
        Err(error) => notify_nothing_written(&window, &error),
    }
}

/// "Save", from anywhere: warns first if it would spoil a signature.
fn ask_save(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    if state.borrow().has_unsaved_edits() && signatures_to_lose(state) {
        warn_signed(window, SignedStep::Save);
    } else {
        spawn(save_in_place(window.clone_strong(), state.clone(), cache.clone()));
    }
}

/// "Save As…", from anywhere.
fn ask_save_as(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    if state.borrow().has_unsaved_edits() && signatures_to_lose(state) {
        warn_signed(window, SignedStep::SaveAs);
    } else {
        spawn(save_as(window.clone_strong(), state.clone(), cache.clone()));
    }
}

/// The answers to the warning about the digital signatures.
fn wire_signed_warning(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    let weak = window.as_weak();
    let (state_copy, cache_copy) = (state.clone(), cache.clone());
    window.on_signed_copy(move || {
        let Some(window) = weak.upgrade() else { return };
        let step = window.get_signed_step();
        window.set_signed_step(SignedStep::None);
        match step {
            SignedStep::None => {}
            SignedStep::Save | SignedStep::SaveAs => {
                spawn(save_as(window, state_copy.clone(), cache_copy.clone()));
            }
            SignedStep::Protect => show_protection(&window),
        }
    });
    let weak = window.as_weak();
    let cache_replace = cache.clone();
    window.on_signed_replace(move || {
        let Some(window) = weak.upgrade() else { return };
        window.set_signed_step(SignedStep::None);
        spawn(save_in_place(window, state.clone(), cache_replace.clone()));
    });
    let weak = window.as_weak();
    let cache_answer = cache.clone();
    window.on_loss_answered(move |answer| {
        let Some(window) = weak.upgrade() else { return };
        window.set_loss_step(LossStep::None);
        window.invoke_focus_document();
        let waiting = cache_answer.borrow_mut().loss_answer.take();
        if let Some(waiting) = waiting {
            waiting.give(answer);
        }
    });
    let weak = window.as_weak();
    window.on_signed_cancel(move || {
        let Some(window) = weak.upgrade() else { return };
        window.set_signed_step(SignedStep::None);
        cache.borrow_mut().leaving = None;
    });
}

fn wire_highlights(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // Save / Ctrl+S.
    let weak = window.as_weak();
    let state_save = state.clone();
    let cache_save = cache.clone();
    window.on_save_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        // A box still being typed is part of what is being saved.
        commit_text_box(&window, &state_save, &cache_save);
        ask_save(&window, &state_save, &cache_save);
    });

    // The markup tool's settings: its kind, and a palette swatch for the
    // colour the *next* markups of that kind get. Existing ones keep
    // theirs, so nothing on the canvas needs rebuilding.
    refresh_markup_settings(window, &state);
    let weak = window.as_weak();
    let state_kind = state.clone();
    window.on_markup_kind_selected(move |index| {
        let Some(window) = weak.upgrade() else { return };
        let Some(&kind) = usize::try_from(index).ok().and_then(|index| MARKUP_KINDS.get(index))
        else {
            return;
        };
        state_kind.borrow_mut().set_markup_kind(kind);
        refresh_markup_settings(&window, &state_kind);
        window.invoke_focus_document();
    });
    let weak = window.as_weak();
    let state_color = state.clone();
    window.on_markup_color_selected(move |index| {
        let Some(window) = weak.upgrade() else { return };
        let Ok(index) = usize::try_from(index) else { return };
        let kind = state_color.borrow().markup_settings().kind();
        state_color.borrow_mut().set_markup_color_index(kind, index);
        refresh_markup_settings(&window, &state_color);
        window.invoke_focus_document();
    });

    // Toolbar "Highlight" / Ctrl+H: selection → pending highlight.
    let weak = window.as_weak();
    let state_mark = state.clone();
    let cache_mark = cache.clone();
    window.on_highlight_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_mark, Need::Comment) {
            return;
        }
        if !state_mark.borrow_mut().highlight_current_selection() {
            return;
        }
        // The selection was consumed; both overlays changed.
        rebuild_selection_overlay(&window, &state_mark, &cache_mark);
        rebuild_pending_highlights(&window, &state_mark, &cache_mark);
        refresh_edit_state(&window, &state_mark);
    });

    let weak = window.as_weak();
    let state_kind = state.clone();
    let cache_kind = cache.clone();
    window.on_mark_requested(move |index| {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_kind, Need::Comment) {
            return;
        }
        let Some(&kind) = usize::try_from(index).ok().and_then(|index| MARKUP_KINDS.get(index)) else {
            return;
        };
        if state_kind.borrow_mut().mark_current_selection(kind) {
            rebuild_selection_overlay(&window, &state_kind, &cache_kind);
            rebuild_pending_highlights(&window, &state_kind, &cache_kind);
            refresh_edit_state(&window, &state_kind);
        }
    });

    // Toolbar "Save As…" / Ctrl+Shift+S: write a copy with the pending edits
    // to a chosen path, then open that copy.
    let weak = window.as_weak();
    window.on_save_as_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        commit_text_box(&window, &state, &cache);
        ask_save_as(&window, &state, &cache);
    });
}

/// Writes the image drawn at `rect` of `page`, or the one that replaces it.
fn save_image(
    document: &Document,
    page: usize,
    rect: pdf_core::PageRect,
    replacement: Option<&Path>,
    target: &Path,
    format: export::ExportFormat,
) -> Result<(), AppError> {
    let picture = match replacement {
        Some(path) => {
            let pixels = image::open(path)
                .map_err(|error| AppError::Picture { path: path.to_path_buf(), reason: error.to_string() })?
                .to_rgba8();
            pdf_core::RenderedPage { width: pixels.width(), height: pixels.height(), pixels: pixels.into_raw() }
        }
        None => document.extract_image(page, rect)?,
    };
    export::export_page(picture, target, format)
}

/// Wires the "Replace image…" flow: the picked picture is confirmed in a
/// modal — which warns when the same object is drawn on several pages,
/// since it is rewritten in place and they all change — then a file picker
/// stages the swap.
fn wire_image_edit(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // "Save image…": the picked picture, as stored in the file — its own
    // pixels, not the size it happens to be drawn at — to a PNG or JPEG. If
    // it was replaced, the one that is seen now.
    let weak = window.as_weak();
    let state_save = state.clone();
    let cache_save = cache.clone();
    window.on_image_save_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_save, Need::Copy) {
            return;
        }
        // Snapshot synchronously: no state borrows may live across await.
        let (page, rect, replacement, directory, suggested) = {
            let state_ref = state_save.borrow();
            let (Some(document), Some(image)) = (state_ref.document(), state_ref.selected_image())
            else {
                return;
            };
            let stem = stem_of(&window, document.path());
            // What is seen: the image that replaces it, if there is one.
            let replacement = state_ref
                .image_edits()
                .iter()
                .find(|edit| edit.id == image.id)
                .map(|edit| edit.replacement.clone());
            let (width, height) = replacement
                .as_ref()
                .and_then(|path| image::image_dimensions(path).ok())
                .unwrap_or((image.width, image.height));
            // Numbered as the page indicator shows it.
            let shown = state_ref.order_position(image.page).unwrap_or(image.page) + 1;
            (
                image.page,
                image.rect,
                replacement,
                document.path().parent().map(Path::to_path_buf),
                format!(
                    "{}.png",
                    texts(&window).invoke_image_name(stem, shown as i32, width as i32, height as i32)
                ),
            )
        };

        let weak = window.as_weak();
        let state = state_save.clone();
        let cache = cache_save.clone();
        let dialog = async move {
            let Some(window) = weak.upgrade() else { return };
            if !may_lose(&window, &state, &cache, LossStep::Export).await {
                return;
            }
            let words = texts(&window);
            let desktop = cache.borrow().desktop.clone();
            let picked = desktop
                .pick(
                    FilePick::save_file(words.invoke_save_image_title())
                        .with_filter(words.invoke_png_files(), &["png"])
                        .with_filter(words.invoke_jpeg_files(), &["jpg", "jpeg"])
                        .with_file_name(suggested)
                        .with_directory(directory.as_deref()),
                )
                .await;
            let (Some(picked), Some(window)) = (picked.into_iter().next(), weak.upgrade()) else {
                return; // dialog cancelled, or window already closed
            };

            let (target, format) = export::resolve_target(&picked);
            let result = {
                let state_ref = state.borrow();
                let Some(document) = state_ref.document() else { return };
                save_image(document, page, rect, replacement.as_deref(), &target, format)
            };
            match result {
                Ok(()) => window.notify(texts(&window).invoke_image_saved(shown(&target))),
                Err(error) => notify_nothing_written(&window, &error),
            }
        };
        if let Err(error) = slint::spawn_local(dialog) {
            eprintln!("failed to spawn save-image dialog task: {error}");
        }
    });

    let weak = window.as_weak();
    let state_open = state.clone();
    window.on_image_replace_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_open, Need::Change) {
            return;
        }
        let Some((detail, warning)) = state_open.borrow().selected_image().map(|image| {
            let detail = texts(&window).invoke_image_detail(
                image.width as i32,
                image.height as i32,
                image.page as i32 + 1,
            );
            let warning =
                (image.pages_used > 1).then(|| texts(&window).invoke_image_shared(image.pages_used as i32));
            (detail, warning.unwrap_or_default())
        }) else {
            return; // nothing picked
        };
        window.set_image_prompt_detail(detail);
        window.set_image_prompt_warning(warning);
        window.set_image_prompt(true);
    });

    let weak = window.as_weak();
    window.on_image_replace_cancelled(move || {
        let Some(window) = weak.upgrade() else { return };
        window.set_image_prompt(false);
    });

    let weak = window.as_weak();
    window.on_image_replace_confirmed(move || {
        let Some(window) = weak.upgrade() else { return };
        window.set_image_prompt(false);
        // Snapshot before any await: no state borrow may cross it.
        let Some(id) = state.borrow().selected_image().map(|image| image.id) else {
            return;
        };

        let weak = window.as_weak();
        let state = state.clone();
        let cache = cache.clone();
        let dialog = async move {
            let Some(window) = weak.upgrade() else { return };
            let words = texts(&window);
            let desktop = cache.borrow().desktop.clone();
            let picked = desktop
                .pick(
                    FilePick::open_file(words.invoke_replacement_title())
                        .with_filter(words.invoke_image_files(), &["png", "jpg", "jpeg"]),
                )
                .await;
            let (Some(path), Some(window)) = (picked.into_iter().next(), weak.upgrade()) else {
                return; // dialog cancelled, or window already closed
            };
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            state.borrow_mut().add_image_edit(pdf_core::ImageEdit {
                id,
                replacement: path,
            });
            refresh_edit_state(&window, &state);
            refresh_view(&window, &state, &cache);
            window.notify(texts(&window).invoke_image_staged(name.into()));
        };
        if let Err(error) = slint::spawn_local(dialog) {
            eprintln!("failed to spawn image dialog task: {error}");
        }
    });
}

/// Wires the "Edit text…" flow: a selection opens a modal pre-filled with the
/// selected run; on submit the run is validated (it must be a whole,
/// replaceable text run) and recorded as a pending replacement previewed over
/// the page. "Save"/"Save As…" bake it via `save_with_edits`.
fn wire_text_edit(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // Shows the change on the page a moment after the last key.
    let pause = Rc::new(Timer::default());
    // Reading the whole document again for each look must not be felt.
    let quick = Rc::new(std::cell::Cell::new(true));

    // Open the modal, seeded from the current selection.
    let weak = window.as_weak();
    let state_open = state.clone();
    let quick_open = quick.clone();
    let cache_open = cache.clone();
    // Where the page was before the dialog, to go back.
    let view = Rc::new(std::cell::Cell::new(None::<PagePlace>));
    let view_open = view.clone();
    window.on_edit_text_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_open, Need::Change) || refused(&window, &state_open, Need::Copy) {
            return;
        }
        let Some(text) = state_open
            .borrow()
            .selection()
            .map(|selection| selection.text.clone())
        else {
            return; // nothing selected
        };
        window.set_edit_text_original(text.clone().into());
        window.set_edit_text_replacement(text.into());
        clear_edit_text_messages(&window);
        // How the line is aligned now.
        let started = std::time::Instant::now();
        let alignment = asked_text_edit(&window, &state_open)
            .map(|asked| asked.review(&state_open).alignment)
            .unwrap_or_default();
        quick_open.set(started.elapsed() < SLOW_TEXT_EDIT);
        window.set_edit_text_preview_off(!quick_open.get());
        window.set_edit_text_alignment(alignment_index(alignment));
        // Out of the way of the line.
        let bounds = window.get_selection_bounds();
        let middle = bounds.y + bounds.height / 2.0 + window.get_scroll_y();
        window.set_edit_text_place(if middle > window.get_canvas_height() / 2.0 { 1 } else { 2 });
        view_open.set(Some(PagePlace::now(&window, &cache_open)));
        window.set_edit_text_prompt(true);
    });

    let weak = window.as_weak();
    let (state_resized, cache_resized) = (state.clone(), cache.clone());
    window.on_edit_text_resized(move || {
        let Some(window) = weak.upgrade() else { return };
        uncover_edited_line(&window, &state_resized, &cache_resized);
    });

    // The warning and the error were about the text as it was.
    let weak = window.as_weak();
    let (state_changed, cache_changed) = (state.clone(), cache.clone());
    let (quick_changed, pause_changed) = (quick.clone(), pause.clone());
    window.on_edit_text_changed(move || {
        let Some(window) = weak.upgrade() else { return };
        clear_edit_text_messages(&window);
        if !quick_changed.get() {
            return;
        }
        let weak = window.as_weak();
        let (state, cache) = (state_changed.clone(), cache_changed.clone());
        pause_changed.start(TimerMode::SingleShot, TEXT_EDIT_PAUSE, move || {
            if let Some(window) = weak.upgrade() {
                preview_text_edit(&window, &state, &cache);
            }
        });
    });

    let weak = window.as_weak();
    let (state_aligned, cache_aligned) = (state.clone(), cache.clone());
    let pause_aligned = pause.clone();
    window.on_edit_text_alignment_selected(move |index| {
        let Some(window) = weak.upgrade() else { return };
        window.set_edit_text_alignment(index);
        clear_edit_text_messages(&window);
        pause_aligned.stop();
        if quick.get() {
            preview_text_edit(&window, &state_aligned, &cache_aligned);
        }
    });

    let weak = window.as_weak();
    let (state_cancel, cache_cancel) = (state.clone(), cache.clone());
    let pause_cancel = pause.clone();
    let view_cancel = view.clone();
    window.on_edit_text_cancelled(move || {
        let Some(window) = weak.upgrade() else { return };
        pause_cancel.stop();
        window.set_edit_text_prompt(false);
        clear_edit_text_messages(&window);
        show_trial(&window, &state_cancel, &cache_cancel, None);
        if let Some(place) = view_cancel.take() {
            place.restore(&window, &cache_cancel);
        }
        render_visible(&window, &state_cancel, &cache_cancel);
    });

    // Validate and record the edit.
    let weak = window.as_weak();
    let state_submit = state.clone();
    let cache_submit = cache.clone();
    window.on_edit_text_submitted(move || {
        let Some(window) = weak.upgrade() else { return };
        pause.stop();
        let Some(asked) = asked_text_edit(&window, &state_submit) else {
            window.invoke_edit_text_cancelled();
            return;
        };
        // No change: just close.
        if asked.edit.replacement == asked.edit.original {
            window.invoke_edit_text_cancelled();
            return;
        }

        // Anything the reader would notice needs a yes with open eyes: the first
        // submit warns inside the modal, unless the preview did, and only then the
        // button (that now says "Replace anyway") makes the edit.
        let warned = window.get_edit_text_fallback_warning()
            || window.get_edit_text_margin_warning()
            || window.get_edit_text_overlap_warning();
        let told = window.get_edit_text_equal_font();
        let review = asked.review(&state_submit);
        if !say_text_edit_review(&window, &review) {
            show_trial(&window, &state_submit, &cache_submit, None);
            return;
        }
        let allow_fallback_font = review.verdict == TextEditability::OkWithFallbackFont;
        if !warned && (window.get_edit_text_fallback_warning() || review.crowding != Default::default()) {
            return;
        }
        // Said by the preview; without it, once the change is made.
        let equal_font = review.substitute.as_ref().filter(|used| used.equal && !told);

        state_submit.borrow_mut().set_trial_text_edit(None);
        state_submit.borrow_mut().add_text_edit(
            pdf_core::TextEdit { allow_fallback_font, ..asked.edit },
            review.shift.as_ref(),
        );
        if let Err(error) = sync_text_edits(&window, &state_submit, &cache_submit) {
            // Not shown, not made.
            state_submit.borrow_mut().take_back();
            window.set_edit_text_error(reason(&texts(&window), &error));
            return;
        }
        state_submit.borrow_mut().clear_selection();
        window.set_edit_text_prompt(false);
        clear_edit_text_messages(&window);
        if let Some(place) = view.take() {
            place.restore(&window, &cache_submit);
        }
        refresh_view(&window, &state_submit, &cache_submit);
        refresh_edit_state(&window, &state_submit);
        if let Some(used) = equal_font {
            let missing = listed_characters(&used.missing).into();
            window.notify(texts(&window).invoke_equal_font(missing, used.family.as_str().into()));
        }
    });
}

/// How long to wait after a key before showing the new text on the page.
const TEXT_EDIT_PAUSE: Duration = Duration::from_millis(400);
/// With documents that take longer than this to look at, the page only changes
/// at the end.
/// (Tests must not depend on how busy the computer is.)
const SLOW_TEXT_EDIT: Duration = Duration::from_millis(if cfg!(test) { 60_000 } else { 300 });

/// The order of the dialog.
const TEXT_ALIGNMENTS: [TextAlignment; 4] =
    [TextAlignment::Left, TextAlignment::Center, TextAlignment::Right, TextAlignment::Justified];

fn alignment_index(alignment: TextAlignment) -> i32 {
    TEXT_ALIGNMENTS.iter().position(|&other| other == alignment).unwrap_or(0) as i32
}

/// What the "Replace text" dialog asks for.
struct AskedTextEdit {
    edit: pdf_core::TextEdit,
    source: std::path::PathBuf,
    password: Option<String>,
}

impl AskedTextEdit {
    fn review(&self, state: &SharedAppState) -> pdf_write::TextEditReview {
        let earlier = state.borrow().pending_text_edits();
        pdf_write::review_text_edit(&self.source, self.password.as_deref(), &earlier, &self.edit)
    }
}

/// `None` with nothing selected.
fn asked_text_edit(window: &AppWindow, state: &SharedAppState) -> Option<AskedTextEdit> {
    let state_ref = state.borrow();
    let selection = state_ref.selection()?;
    let document = state_ref.document()?;
    let alignment = usize::try_from(window.get_edit_text_alignment()).ok();
    Some(AskedTextEdit {
        edit: pdf_core::TextEdit {
            page: selection.page,
            original: selection.text.clone(),
            replacement: window.get_edit_text_replacement().to_string(),
            allow_fallback_font: false,
            // Of a text that is there twice, the one that was selected.
            anchor: crate::app::rect_union(&selection.rects),
            alignment: alignment.and_then(|index| TEXT_ALIGNMENTS.get(index)).copied().unwrap_or_default(),
        },
        source: document.path().to_path_buf(),
        password: document.password().map(str::to_owned),
    })
}

/// Shows on the page what the dialog asks for, and says what would be wrong.
fn preview_text_edit(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let Some(asked) = asked_text_edit(window, state).filter(|_| window.get_edit_text_prompt()) else { return };
    let mut trial = None;
    if asked.edit.replacement != asked.edit.original {
        let review = asked.review(state);
        if say_text_edit_review(window, &review) {
            let allow_fallback_font = review.verdict == TextEditability::OkWithFallbackFont;
            trial = Some(pdf_core::TextEdit { allow_fallback_font, ..asked.edit });
        }
    }
    show_trial(window, state, cache, trial);
}

/// Puts a text edit that is not made yet on the page, or takes it away.
fn show_trial(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, trial: Option<pdf_core::TextEdit>) {
    if !state.borrow_mut().set_trial_text_edit(trial) {
        return;
    }
    if let Err(error) = sync_text_edits(window, state, cache) {
        state.borrow_mut().set_trial_text_edit(None);
        window.set_edit_text_error(reason(&texts(window), &error));
    }
    refresh_view(window, state, cache);
}

fn clear_edit_text_messages(window: &AppWindow) {
    window.set_edit_text_error("".into());
    window.set_edit_text_offer_left(false);
    set_edit_text_warnings(window, None);
}

/// Says in the dialog what a review found. Returns whether the edit can be made.
fn say_text_edit_review(window: &AppWindow, review: &pdf_write::TextEditReview) -> bool {
    let say = texts(window);
    let refusal = match review.verdict {
        TextEditability::Ok | TextEditability::OkWithFallbackFont => None,
        TextEditability::NotFound => Some(say.invoke_text_not_found()),
        TextEditability::UnsupportedChars => Some(say.invoke_text_unsupported()),
        TextEditability::SharedAcrossPages => Some(say.invoke_text_shared()),
        TextEditability::UndecodableFont => Some(say.invoke_text_undecodable()),
        TextEditability::BadSpacing => Some(say.invoke_text_bad_spacing()),
        TextEditability::Unsafe(why) => Some(match why {
            UnsafeEdit::SeveralLines => say.invoke_text_several_lines(),
            UnsafeEdit::Invisible => say.invoke_text_invisible(),
            UnsafeEdit::UnknownPlace => say.invoke_text_unknown_place(),
            UnsafeEdit::Interleaved => say.invoke_text_interleaved(),
            UnsafeEdit::SpokenText => say.invoke_text_spoken(),
            UnsafeEdit::Unreadable => say.invoke_text_unreadable(),
        }),
    };
    let possible = refusal.is_none();
    window.set_edit_text_offer_left(review.verdict == TextEditability::BadSpacing);
    window.set_edit_text_error(refusal.unwrap_or_default());
    set_edit_text_warnings(window, possible.then_some(review));
    possible
}

/// Moves "Replace text", or the page, so that the line it is about shows.
fn uncover_edited_line(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let rects = selected_rects(state, cache);
    if rects.is_empty() || !window.get_edit_text_prompt() {
        return;
    }
    let bounds = bounds_of(&rects);
    let top = f64::from(window.get_pages_top());
    let line = top + f64::from(window.get_page_lowered() + window.get_scroll_y() + bounds.y);
    let height = f64::from(window.window().size().height) / f64::from(window.window().scale_factor());
    let pages = (top, top + f64::from(window.get_canvas_height()));
    let place = crate::app::clear_place(
        (line, line + f64::from(bounds.height)),
        pages,
        height,
        f64::from(window.get_edit_text_height()),
        window.get_edit_text_place() == 1,
    );
    window.set_edit_text_place(if place.at_top { 1 } else { 2 });
    if place.down != 0.0 {
        // Up to the start of the document, and the pages lower for the rest.
        let scroll = -f64::from(window.get_scroll_y());
        let up = place.down.min(scroll);
        window.set_page_lowered(window.get_page_lowered() + (place.down - up) as f32);
        window.set_scroll_y(-(scroll - up) as f32);
        render_visible(window, state, cache);
    }
}

/// Where the page is, to go back there.
#[derive(Clone, Copy)]
struct PagePlace {
    scroll: f32,
    lowered: f32,
    scale: f64,
}

impl PagePlace {
    fn now(window: &AppWindow, cache: &SharedViewCache) -> Self {
        Self { scroll: window.get_scroll_y(), lowered: window.get_page_lowered(), scale: cache.borrow().scale }
    }

    /// Undoes what [`uncover_edited_line`] did.
    fn restore(self, window: &AppWindow, cache: &SharedViewCache) {
        window.set_page_lowered(self.lowered);
        // At another size, it is no longer the same place.
        if cache.borrow().scale == self.scale {
            window.set_scroll_y(self.scroll);
        }
    }
}

/// What to warn of before a text edit; `None` for nothing.
fn set_edit_text_warnings(window: &AppWindow, review: Option<&pdf_write::TextEditReview>) {
    let crowding = review.map(|review| review.crowding).unwrap_or_default();
    let used = review.and_then(|review| review.substitute.as_ref());
    window.set_edit_text_equal_font(used.is_some_and(|used| used.equal));
    window.set_edit_text_fallback_warning(used.is_some_and(|used| !used.equal));
    if let Some(used) = used {
        window.set_edit_text_missing(listed_characters(&used.missing).into());
        window.set_edit_text_font(used.family.as_str().into());
    }
    window.set_edit_text_margin_warning(crowding.past_margin);
    window.set_edit_text_overlap_warning(crowding.overlaps);
}

/// `characters` one by one, as many as can be read at a glance.
fn listed_characters(characters: &str) -> String {
    const MOST: usize = 12;
    let mut list: Vec<String> = characters.chars().take(MOST).map(String::from).collect();
    if characters.chars().count() > MOST {
        list.push("…".to_owned());
    }
    list.join(", ")
}

/// Wires "Print…" (Ctrl+P): hands the *pending view* — edits and all — to
/// the system print dialog. See `print.rs` for why the dialog is the
/// desktop's rather than ours, and how the page range is split between the
/// portal and a keep-list on the spooled copy.
fn wire_print(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    let weak = window.as_weak();
    window.on_print_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state, Need::Print) {
            return;
        }
        // A box still being typed belongs on the printout.
        commit_text_box(&window, &state, &cache);
        // Snapshot synchronously: no state borrow may live across an await.
        let request = {
            let state_ref = state.borrow();
            let Some(output) = Output::of(&state_ref) else { return };
            crate::print::PrintRequest {
                title: texts(&window).invoke_printing_title(
                    state_ref.document().map(Document::file_name).unwrap_or_default().into(),
                )
                .into(),
                output,
                page_order: state_ref.page_order().to_vec(),
                current_position: state_ref.current_page(),
                selected_positions: state_ref.organizer_selection().iter().copied().collect(),
            }
        };

        let weak = window.as_weak();
        let desktop = cache.borrow().desktop.clone();
        let job = async move {
            let preparing = weak.clone();
            let outcome = desktop
                .print(
                    request,
                    Box::new(move |writing| {
                        if let Some(window) = preparing.upgrade() {
                            let text = if writing {
                                texts(&window).invoke_preparing_print()
                            } else {
                                Default::default()
                            };
                            window.set_writing(text);
                        }
                    }),
                )
                .await;
            let Some(window) = weak.upgrade() else { return };
            leave_after_writing(&window, outcome.is_ok(), false);
            match outcome {
                Ok(PrintOutcome::Sent(printed)) => {
                    let texts = texts(&window);
                    window.notify(match printed {
                        Printed::Document => texts.invoke_printed_all(),
                        Printed::Page(number) => texts.invoke_printed_page(number as i32),
                        Printed::Selected(count) => texts.invoke_printed_pages(count as i32),
                        Printed::Ranges(ranges) => texts.invoke_printed_ranges(ranges.into()),
                    });
                }
                Ok(PrintOutcome::Cancelled) => {}
                Err(error) => window.notify_error(texts(&window).invoke_not_printed(reason(&texts(&window), &error))),
            }
        };
        if let Err(error) = slint::spawn_local(job) {
            eprintln!("failed to spawn print task: {error}");
        }
    });
}

/// Intercepts the window's close button: with unsaved edits, raises the
/// in-app "Unsaved changes" prompt (Save / Save As… / Discard / Cancel);
/// otherwise closes right away.
fn wire_close(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    let weak = window.as_weak();
    // Weak: the platform may keep this closure longer than the window, and with
    // it the document and its thread.
    let (state_req, cache_req) = (Rc::downgrade(&state), Rc::downgrade(&cache));
    window.window().on_close_requested(move || {
        let (Some(window), Some(state), Some(cache)) =
            (weak.upgrade(), state_req.upgrade(), cache_req.upgrade())
        else {
            return slint::CloseRequestResponse::HideWindow;
        };
        // Half a document is worse than a window that takes its time.
        if !window.get_writing().is_empty() {
            window.set_close_after_writing(true);
            return slint::CloseRequestResponse::KeepWindowShown;
        }
        // It hides the window itself when there is nothing to ask.
        leave_document(&window, &state, &cache, Leaving::Close);
        slint::CloseRequestResponse::KeepWindowShown
    });

    // File ▸ Quit (Ctrl+Q): exactly what the window's close button does.
    let weak = window.as_weak();
    let (state_quit, cache_quit) = (state.clone(), cache.clone());
    window.on_quit_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        leave_document(&window, &state_quit, &cache_quit, Leaving::Close);
    });

    // Cancel: the document stays, with its changes.
    let weak = window.as_weak();
    let cache_cancel = cache.clone();
    window.on_close_cancel(move || {
        if let Some(window) = weak.upgrade() {
            window.set_close_prompt(false);
            cache_cancel.borrow_mut().leaving = None;
        }
    });

    let weak = window.as_weak();
    let (state_discard, cache_discard) = (state.clone(), cache.clone());
    window.on_close_discard(move || {
        let Some(window) = weak.upgrade() else { return };
        window.set_close_prompt(false);
        let leaving = cache_discard.borrow_mut().leaving.take();
        if let Some(leaving) = leaving {
            leave_now(&window, &state_discard, &cache_discard, leaving);
        }
    });

    // Save and Save As…: the document is left once it is written, and stays if
    // that fails or is cancelled.
    let weak = window.as_weak();
    let (state_save, cache_save) = (state.clone(), cache.clone());
    window.on_close_save(move || {
        let Some(window) = weak.upgrade() else { return };
        window.set_close_prompt(false);
        ask_save(&window, &state_save, &cache_save);
    });
    let weak = window.as_weak();
    window.on_close_save_as(move || {
        let Some(window) = weak.upgrade() else { return };
        window.set_close_prompt(false);
        ask_save_as(&window, &state, &cache);
    });
}

fn wire_extract(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // Toolbar "Extract…": save the current page alone, as it is on screen,
    // as a new PDF. The open document and its pending edits stay untouched — extraction is
    // a side product, so the extracted copy is not opened.
    let weak = window.as_weak();
    window.on_extract_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state, Need::Everything) {
            return;
        }
        commit_text_box(&window, &state, &cache);
        // Snapshot synchronously: no state borrows may live across await.
        let (label, output, suggested) = {
            let state_ref = state.borrow();
            let Some(output) = Output::of(&state_ref) else { return };
            let stem = stem_of(&window, &output.source);
            let position = state_ref.current_page();
            (
                position + 1,
                output.only(vec![state_ref.original_page(position)]),
                format!("{}.pdf", texts(&window).invoke_page_name(stem, position as i32 + 1)),
            )
        };

        let weak = window.as_weak();
        let (state, cache) = (state.clone(), cache.clone());
        let dialog = async move {
            let Some(window) = weak.upgrade() else { return };
            if !may_lose(&window, &state, &cache, LossStep::Extract).await {
                return;
            }
            let words = texts(&window);
            let desktop = cache.borrow().desktop.clone();
            let picked = desktop
                .pick(
                    FilePick::save_file(words.invoke_extract_title(1))
                        .with_filter(words.invoke_pdf_files(), &["pdf"])
                        .with_file_name(suggested)
                        .with_directory(output.source.parent()),
                )
                .await;
            let (Some(target), Some(window)) = (picked.into_iter().next(), weak.upgrade()) else {
                return; // dialog cancelled, or window already closed
            };

            let shown_path = target.clone();
            let text = texts(&window).invoke_saving(file_name_of(&target).into());
            let written = write_in_background(&window, text, move || {
                output.save_open_apart(&target)
            })
            .await;
            leave_after_writing(&window, written.is_ok(), false);
            match written {
                Ok(()) => window.notify(texts(&window).invoke_page_extracted(label as i32, shown(&shown_path))),
                Err(error) => notify_nothing_written(&window, &error),
            }
        };
        if let Err(error) = slint::spawn_local(dialog) {
            eprintln!("failed to spawn extract dialog task: {error}");
        }
    });
}

/// What the dialog asks for, as a PDF understands it, or what is wrong with it.
///
/// The permissions password is the owner's: whoever has it is above the
/// limits, so it is needed, and different, as soon as there is one. Without
/// limits it has nothing to do, and the password to open is both.
fn asked_encryption(window: &AppWindow) -> Result<pdf_write::Encryption, slint::SharedString> {
    let words = texts(window);
    let open = window.get_encrypt_open_password().to_string();
    let permissions = pdf_write::Permissions {
        print: window.get_encrypt_allow_print(),
        copy: window.get_encrypt_allow_copy(),
        modify: window.get_encrypt_allow_modify(),
        annotate: window.get_encrypt_allow_annotate(),
        fill_forms: window.get_encrypt_allow_annotate() || window.get_encrypt_allow_forms(),
    };
    if open != window.get_encrypt_open_confirm().as_str() {
        return Err(words.invoke_open_passwords_differ());
    }
    if !permissions.any_restricted() {
        if open.is_empty() {
            return Err(words.invoke_nothing_to_protect());
        }
        return Ok(pdf_write::Encryption { user_password: open.clone(), owner_password: open, permissions });
    }
    let owner = window.get_encrypt_owner_password().to_string();
    if owner.is_empty() {
        return Err(words.invoke_owner_password_missing());
    }
    if owner != window.get_encrypt_owner_confirm().as_str() {
        return Err(words.invoke_owner_passwords_differ());
    }
    if owner == open {
        return Err(words.invoke_owner_password_repeated());
    }
    Ok(pdf_write::Encryption { user_password: open, owner_password: owner, permissions })
}

fn show_protection(window: &AppWindow) {
    // Fresh, all-allowed each time the modal opens.
    window.set_encrypt_error("".into());
    window.set_encrypt_open_password("".into());
    window.set_encrypt_open_confirm("".into());
    window.set_encrypt_owner_password("".into());
    window.set_encrypt_owner_confirm("".into());
    window.set_encrypt_allow_print(true);
    window.set_encrypt_allow_copy(true);
    window.set_encrypt_allow_modify(true);
    window.set_encrypt_allow_annotate(true);
    window.set_encrypt_allow_forms(true);
    window.set_encrypt_prompt(true);
}

fn wire_encrypt(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // Toolbar "Protect…": choose an open password and/or permission
    // restrictions (modal), then save an AES-256 protected copy with the
    // pending edits baked in. The copy is not opened — it would only prompt
    // for the password just set.
    let weak = window.as_weak();
    let state_open = state.clone();
    let cache_open = cache.clone();
    window.on_encrypt_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_open, Need::Everything) {
            return;
        }
        commit_text_box(&window, &state_open, &cache_open);
        if state_open.borrow().document().is_none() {
            return;
        }
        if signatures_to_lose(&state_open) {
            warn_signed(&window, SignedStep::Protect);
        } else {
            show_protection(&window);
        }
    });

    let weak = window.as_weak();
    window.on_encrypt_cancelled(move || {
        if let Some(window) = weak.upgrade() {
            window.set_encrypt_prompt(false);
            window.set_encrypt_error("".into());
        }
    });

    let weak = window.as_weak();
    window.on_encrypt_submitted(move || {
        let Some(window) = weak.upgrade() else { return };
        let encryption = match asked_encryption(&window) {
            Ok(encryption) => encryption,
            Err(problem) => {
                window.set_encrypt_error(problem);
                return;
            }
        };
        window.set_encrypt_prompt(false);
        window.set_encrypt_error("".into());

        // Snapshot the source and pending edits synchronously (no borrow
        // may live across the dialog await). Edits mirror "Save As…".
        let (output, suggested) = {
            let Some(output) = Output::of(&state.borrow()) else { return };
            let stem = stem_of(&window, &output.source);
            (output, format!("{}.pdf", texts(&window).invoke_copy_name(CopyKind::Protected, stem)))
        };

        let weak = window.as_weak();
        let desktop = cache.borrow().desktop.clone();
        let dialog = async move {
            let Some(window) = weak.upgrade() else { return };
            let words = texts(&window);
            let picked = desktop
                .pick(
                    FilePick::save_file(words.invoke_save_protected_title())
                        .with_filter(words.invoke_pdf_files(), &["pdf"])
                        .with_file_name(suggested)
                        .with_directory(output.source.parent()),
                )
                .await;
            let (Some(target), Some(window)) = (picked.into_iter().next(), weak.upgrade()) else {
                return; // dialog cancelled, or window already closed
            };
            let shown_path = target.clone();
            let text = texts(&window).invoke_saving(file_name_of(&target).into());
            let written = write_in_background(&window, text, move || {
                output.save_protected(&target, &encryption)
            })
            .await;
            leave_after_writing(&window, written.is_ok(), false);
            match written {
                Ok(()) => window.notify(texts(&window).invoke_protected_saved(shown(&shown_path))),
                Err(error) => notify_nothing_written(&window, &error),
            }
        };
        if let Err(error) = slint::spawn_local(dialog) {
            eprintln!("failed to spawn encrypt dialog task: {error}");
        }
    });
}

fn wire_ocr(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // The page in view, or every page still lacking a text layer.
    let weak = window.as_weak();
    let state_page = state.clone();
    let cache_page = cache.clone();
    window.on_ocr_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_page, Need::Change) {
            return;
        }
        let page = {
            let state_ref = state_page.borrow();
            let current = state_ref.original_page(state_ref.current_page());
            state_ref.ocr_candidates().into_iter().filter(|&page| page == current).collect()
        };
        start_ocr(&window, &state_page, &cache_page, page);
    });

    let weak = window.as_weak();
    let state_batch = state.clone();
    let cache_batch = cache.clone();
    window.on_ocr_batch_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_batch, Need::Change) {
            return;
        }
        let candidates = state_batch.borrow().ocr_candidates();
        start_ocr(&window, &state_batch, &cache_batch, candidates);
    });

    // Toolbar "Cancel" while a batch runs: drop the job. Pages already
    // recognized stay staged; the in-flight page finishes on its worker
    // thread and its send lands nowhere.
    let weak = window.as_weak();
    let cache_cancel = cache.clone();
    let state_cancel = state.clone();
    window.on_ocr_batch_cancel_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if cache_cancel.borrow_mut().batch_ocr.take().is_none() {
            return;
        }
        window.notify(texts(&window).invoke_ocr_cancelled());
        refresh_batch_ui(&window, &state_cancel, &cache_cancel);
    });

    // Language picker next to the OCR button: toggling a pack updates
    // the persisted selection and the spec shown on the button.
    let weak = window.as_weak();
    window.on_ocr_language_toggled(move |code| {
        let Some(window) = weak.upgrade() else { return };
        state.borrow_mut().toggle_ocr_language(&code);
        refresh_ocr_languages(&window, &state);
    });
}

/// Starts recognizing those pages, unless a recognition is under way. See
/// [`BatchOcr`] for the threading model; between pages the UI stays live
/// (modulo the per-page rasterization hitch).
fn start_ocr(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, pages: Vec<usize>) {
    if pages.is_empty() || cache.borrow().batch_ocr.is_some() {
        return;
    }
    let (sender, receiver) = mpsc::channel();
    let mut batch = BatchOcr {
        total: pages.len(),
        queue: pages.into(),
        done: 0,
        words: 0,
        skipped: 0,
        failed: 0,
        problem: slint::SharedString::default(),
        spec: state.borrow().ocr_languages().spec(),
        sender,
        receiver,
        poll: Timer::default(),
    };
    // The cache owns the timer (through the batch), so the poll closure holds
    // it weakly — same no-cycle rule as the debounce timers.
    let poll_window = window.as_weak();
    let poll_state = state.clone();
    let poll_cache = Rc::downgrade(cache);
    batch.poll.start(TimerMode::Repeated, BATCH_OCR_POLL, move || {
        if let (Some(window), Some(cache)) = (poll_window.upgrade(), poll_cache.upgrade()) {
            poll_batch_results(&window, &poll_state, &cache);
        }
    });
    dispatch_next_batch_page(window, state, &mut batch);
    cache.borrow_mut().batch_ocr = Some(batch);
    refresh_batch_ui(window, state, cache);
}

/// Rasterizes the next queued page (UI thread — Poppler) and hands the
/// pixels to a worker thread for recognition. Pages that left the
/// pending set mid-batch (deleted) or fail to render are counted as
/// skipped and the next one is tried; at most one worker runs at a time.
fn dispatch_next_batch_page(window: &AppWindow, state: &SharedAppState, batch: &mut BatchOcr) {
    let scale = OCR_DPI / 72.0;
    while let Some(original) = batch.queue.pop_front() {
        let rendered = {
            let state_ref = state.borrow();
            let Some(document) = state_ref.document() else {
                // No document means nothing left to recognize.
                batch.done += 1 + batch.queue.len();
                batch.skipped += 1 + batch.queue.len();
                batch.queue.clear();
                return;
            };
            if state_ref.order_position(original).is_none()
                || state_ref.has_ocr_text_for(original)
            {
                batch.done += 1;
                batch.skipped += 1;
                continue;
            }
            // Page space, no view rotation — same contract as the
            // per-page OCR path.
            document.render_page(original, scale, Rotation::R0)
        };
        match rendered {
            Ok(page) => {
                let sender = batch.sender.clone();
                let spec = batch.spec.clone();
                std::thread::spawn(move || {
                    let words = match pdf_ocr::recognize(&page, scale, &spec) {
                        Err(pdf_ocr::OcrError::Init { .. }) if spec != "eng" => {
                            pdf_ocr::recognize(&page, scale, "eng")
                        }
                        result => result,
                    };
                    // Before the next page is drawn: one picture at a time.
                    drop(page);
                    // A failed send means the batch was cancelled.
                    let _ = sender.send((original, words));
                });
                return;
            }
            Err(error) => {
                batch.done += 1;
                batch.skipped += 1;
                batch.failed += 1;
                batch.problem = reason(&texts(window), &error);
            }
        }
    }
}

/// Collects finished batch pages (poll timer): stages their text, keeps
/// the pipeline fed and closes the job out when the last page lands.
fn poll_batch_results(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    // Take the job out while working on it — staging borrows the state,
    // and a nested cache borrow from a refresh must not conflict.
    let Some(mut batch) = cache.borrow_mut().batch_ocr.take() else {
        return;
    };
    let mut progressed = false;
    while let Ok((original, outcome)) = batch.receiver.try_recv() {
        batch.done += 1;
        progressed = true;
        match outcome {
            Ok(words) if !words.is_empty() => {
                let mut state_mut = state.borrow_mut();
                // The page may have been deleted while its worker ran.
                if state_mut.order_position(original).is_some() {
                    batch.words += words.len();
                    state_mut.add_ocr_text(pdf_core::PageText {
                        page: original,
                        words,
                    });
                } else {
                    batch.skipped += 1;
                }
            }
            Ok(_) => batch.skipped += 1,  // no readable text
            Err(error) => {
                batch.skipped += 1;
                batch.failed += 1;
                batch.problem = ocr_reason(&texts(window), &error);
            }
        }
        dispatch_next_batch_page(window, state, &mut batch);
    }
    // All done without any news: not one page could be drawn.
    if !progressed && batch.done < batch.total {
        cache.borrow_mut().batch_ocr = Some(batch);
        return;
    }

    let finished = batch.done >= batch.total;
    // Whole sentences, one after another.
    let words = texts(window);
    let mut summary = Vec::new();
    if batch.words > 0 {
        summary.push(words.invoke_ocr_done((batch.total - batch.skipped) as i32));
    }
    let without_text = (batch.skipped - batch.failed) as i32;
    if without_text > 0 && batch.words > 0 {
        summary.push(words.invoke_ocr_without_text(without_text));
    } else if batch.words == 0 && batch.failed == 0 {
        summary.push(words.invoke_ocr_nothing());
    }
    if batch.failed > 0 {
        summary.push(words.invoke_ocr_failed(batch.failed as i32, batch.problem.clone()));
    }
    let summary = summary.join(" ");
    let failed = batch.failed > 0;
    cache.borrow_mut().batch_ocr = (!finished).then_some(batch);

    // Staged layers changed: sync Save As…, the current page's OCR ✓ and
    // the batch controls (progress label, or back to idle).
    update_current_page_indicator(window, state, cache);
    refresh_batch_ui(window, state, cache);
    if finished {
        if failed {
            window.notify_error(summary);
        } else {
            window.notify(summary);
        }
    }
}

/// Syncs the toolbar's batch-OCR controls: whether "OCR all" applies,
/// whether a job is running, and its progress label.
fn refresh_batch_ui(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    refresh_edit_state(window, state);
    let cache_ref = cache.borrow();
    match &cache_ref.batch_ocr {
        Some(batch) => {
            window.set_ocr_batch_running(true);
            window.set_ocr_batch_progress(
                texts(window).invoke_ocr_progress((batch.done + 1).min(batch.total) as i32, batch.total as i32),
            );
            window.set_ocr_batch_fraction(batch.done as f32 / batch.total.max(1) as f32);
        }
        None => {
            window.set_ocr_batch_running(false);
            window.set_has_ocr_candidates(!state.borrow().ocr_candidates().is_empty());
        }
    }
}

/// Rebuilds the language-picker model and the spec label from the state
/// (installed packs from the tessdata scan; selection persisted).
fn refresh_ocr_languages(window: &AppWindow, state: &SharedAppState) {
    let state_ref = state.borrow();
    let languages = state_ref.ocr_languages();
    let rows: Vec<OcrLanguage> = languages
        .available()
        .iter()
        .map(|code| OcrLanguage {
            code: code.as_str().into(),
            selected: languages.is_selected(code),
        })
        .collect();
    window.set_ocr_languages(ModelRc::from(Rc::new(VecModel::from(rows))));
}

fn wire_merge(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // Toolbar "Merge…": append other PDFs after this document and write
    // the result as a new file, which is then opened (like "Save As…").
    // Pending edits ride along — the merged copy is the current view plus
    // the appended files.
    let weak = window.as_weak();
    window.on_merge_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state, Need::Everything) {
            return;
        }
        commit_text_box(&window, &state, &cache);
        // Snapshot synchronously: no state borrows may live across await.
        let (output, suggested) = {
            let Some(output) = Output::of(&state.borrow()) else { return };
            let stem = stem_of(&window, &output.source);
            (output, format!("{}.pdf", texts(&window).invoke_copy_name(CopyKind::Merged, stem)))
        };

        let weak = window.as_weak();
        let state = state.clone();
        let cache = cache.clone();
        let dialog = async move {
            let Some(window) = weak.upgrade() else { return };
            let words = texts(&window);
            let desktop = cache.borrow().desktop.clone();
            let files = desktop
                .pick(
                    FilePick::open_files(words.invoke_merge_title())
                        .with_filter(words.invoke_pdf_files(), &["pdf"])
                        .with_directory(output.source.parent()),
                )
                .await;
            if files.is_empty() {
                return; // dialog cancelled or empty selection
            }
            let count = files.len();
            if let Err(error) = output.may_be_followed_by(&files) {
                window.notify_error(reason(&words, &error));
                return;
            }
            let (mut protection, mut signatures) = {
                let state_ref = state.borrow();
                let document = state_ref.document();
                (
                    document.is_some_and(|document| document.protection().is_some()),
                    document.is_some_and(Document::has_signatures_to_lose),
                )
            };
            for file in &files {
                // (One that needs a password can't be added, which is said then.)
                protection |= matches!(pdf_write::protection(file, None), Ok(Some(_)));
                signatures |= pdf_write::is_signed(file);
            }
            if (protection || signatures)
                && ask_loss(&window, &cache, LossStep::Merge, protection, signatures).await != 1
            {
                return;
            }

            let target = desktop
                .pick(
                    FilePick::save_file(words.invoke_save_merged_title())
                        .with_filter(words.invoke_pdf_files(), &["pdf"])
                        .with_file_name(suggested)
                        .with_directory(output.source.parent()),
                )
                .await;
            let (Some(merged), Some(window)) = (target.into_iter().next(), weak.upgrade()) else {
                return; // dialog cancelled, or window already closed
            };

            let shown_path = merged.clone();
            let text = texts(&window).invoke_saving(file_name_of(&merged).into());
            let written = write_in_background(&window, text, move || {
                output.followed_by(files).save_open(&merged)
            })
            .await;
            if leave_after_writing(&window, written.is_ok(), true) {
                return;
            }
            match written {
                Ok(()) => {
                    // Continue reading in the merged result.
                    open_document_at(&window, &state, &cache, &shown_path);
                    window.notify(texts(&window).invoke_merged(count as i32, shown(&shown_path)));
                }
                Err(error) => notify_nothing_written(&window, &error),
            }
        };
        if let Err(error) = slint::spawn_local(dialog) {
            eprintln!("failed to spawn merge dialog task: {error}");
        }
    });
}

fn wire_export(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // Toolbar "Export…" / Ctrl+E: save the current page as a PNG/JPEG
    // image, as it is on screen, changes not saved yet included.
    let weak = window.as_weak();
    window.on_export_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state, Need::Copy) {
            return;
        }
        commit_text_box(&window, &state, &cache);
        // Snapshot synchronously: no state borrows may live across await.
        // The page is pinned at click time — "export *this* page". The
        // label uses the display position (what the page indicator shows);
        // the render needs the original index behind it.
        let (label, original, output, suggested) = {
            let state_ref = state.borrow();
            let Some(output) = Output::of(&state_ref) else { return };
            let stem = stem_of(&window, &output.source);
            let position = state_ref.current_page();
            (
                position + 1,
                state_ref.original_page(position),
                output,
                format!("{}.png", texts(&window).invoke_page_name(stem, position as i32 + 1)),
            )
        };

        let weak = window.as_weak();
        let (state, cache) = (state.clone(), cache.clone());
        let dialog = async move {
            let Some(window) = weak.upgrade() else { return };
            if !may_lose(&window, &state, &cache, LossStep::Export).await {
                return;
            }
            let words = texts(&window);
            let desktop = cache.borrow().desktop.clone();
            let picked = desktop
                .pick(
                    FilePick::save_file(words.invoke_export_title())
                        .with_filter(words.invoke_png_files(), &["png"])
                        .with_filter(words.invoke_jpeg_files(), &["jpg", "jpeg"])
                        .with_file_name(suggested)
                        .with_directory(output.source.parent()),
                )
                .await;
            let (Some(picked), Some(window)) = (picked.into_iter().next(), weak.upgrade()) else {
                return; // dialog cancelled, or window already closed
            };

            let (target, format) = export::resolve_target(&picked);
            let text = texts(&window).invoke_saving(file_name_of(&target).into());
            let written = target.clone();
            let result = write_in_background(&window, text, move || {
                output.picture(original).and_then(|page| export::export_page(page, &written, format))
            })
            .await;
            leave_after_writing(&window, result.is_ok(), false);
            match result {
                Ok(()) => window.notify(texts(&window).invoke_page_exported(label as i32, shown(&target))),
                Err(error @ AppError::Pdf(pdf_core::PdfError::OutOfMemory { .. })) => window.notify_error(
                    texts(&window).invoke_not_exported(label as i32, reason(&texts(&window), &error)),
                ),
                Err(error) => notify_nothing_written(&window, &error),
            }
        };
        if let Err(error) = slint::spawn_local(dialog) {
            eprintln!("failed to spawn export dialog task: {error}");
        }
    });
}

/// Thickness of a pending underline / strike-through, as a fraction of the
/// line's height, and its floor in points (tiny text still gets a visible
/// line). Close to what viewers draw for the saved annotation.
const MARKUP_LINE_THICKNESS: f64 = 0.07;
const MARKUP_LINE_MIN_THICKNESS: f64 = 0.75;

/// The part of `rect` (one line fragment, in page space) a pending markup
/// of `kind` paints: all of it for a highlight, a thin strip along the
/// bottom for an underline, the same strip through the middle for a
/// strike-through.
fn markup_overlay_rect(kind: pdf_core::MarkupKind, rect: pdf_core::PageRect) -> pdf_core::PageRect {
    let thickness = (rect.height * MARKUP_LINE_THICKNESS)
        .max(MARKUP_LINE_MIN_THICKNESS)
        .min(rect.height);
    let y = match kind {
        pdf_core::MarkupKind::Highlight => return rect,
        pdf_core::MarkupKind::Underline => rect.y + rect.height - thickness,
        pdf_core::MarkupKind::StrikeOut => rect.y + (rect.height - thickness) / 2.0,
    };
    pdf_core::PageRect {
        y,
        height: thickness,
        ..rect
    }
}

/// Syncs the markup tool's settings to the toolbar: the active kind (its
/// position in `MARKUP_KINDS`), that kind's palette and the selected entry.
fn refresh_markup_settings(window: &AppWindow, state: &SharedAppState) {
    let state_ref = state.borrow();
    let settings = state_ref.markup_settings();
    let kind = settings.kind();
    let kind_index = MARKUP_KINDS.iter().position(|&known| known == kind).unwrap_or(0);
    // The pointer badge shows the kind in the colour it will be made in.
    let color = settings.color(kind);
    window.set_markup_color(slint::Color::from_rgb_u8(color.r, color.g, color.b));
    window.set_markup_kind(i32::try_from(kind_index).unwrap_or(0));
    if let Some(palette) = changed_palette(window, &window.get_markup_palette(), palette(kind)) {
        window.set_markup_palette(palette);
    }
    window.set_markup_color_index(i32::try_from(settings.color_index(kind)).unwrap_or(0));
}

/// Recomputes what the pending markup and the search matches do to the pages,
/// at the current scale.
fn rebuild_pending_highlights(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let state_ref = state.borrow();
    let cache_ref = cache.borrow();

    let Some(document) = state_ref.document() else {
        window.set_pending_line_rects(Default::default());
        window.set_pending_highlight_patches(Default::default());
        return;
    };
    let scale = cache_ref.scale;
    let mut lines = Vec::new();
    // By page: a page's highlights multiply with each other too.
    let mut inks: BTreeMap<usize, Vec<Ink>> = BTreeMap::new();
    for markup in state_ref.pending_markups() {
        let (Some(position), Ok(page_size)) =
            (state_ref.order_position(markup.page), document.page_size(markup.page))
        else {
            continue;
        };
        // Stored in unrotated page space, and a line is cut out there, where
        // "bottom" still means under the text; drawn as the page is turned.
        let rotation = state_ref.page_rotation(markup.page);
        let rects = markup
            .rects
            .iter()
            .map(|&rect| rotation.apply_to_rect(markup_overlay_rect(markup.kind, rect), page_size));
        if markup.kind == pdf_core::MarkupKind::Highlight {
            let size = rotation.apply_to_size(page_size);
            let rects = rects.map(|rect| fraction_of(rect, size)).collect();
            inks.entry(position).or_default().push(Ink { rects, color: markup.color });
        } else {
            let placement = cache_ref.layout.placement(position);
            let color = slint::Color::from_rgb_u8(markup.color.r, markup.color.g, markup.color.b);
            lines.extend(rects.map(|rect| MarkupRect {
                x: (placement.x + rect.x * scale) as f32,
                y: (placement.y + rect.y * scale) as f32,
                width: (rect.width * scale) as f32,
                height: (rect.height * scale) as f32,
                color,
            }));
        }
    }

    let theme = window.global::<crate::Theme>();
    let color_of = |color: slint::Color| pdf_core::Rgb::new(color.red(), color.green(), color.blue());
    let (hit_color, current_color) =
        (color_of(theme.get_page_hit()), color_of(theme.get_page_hit_current()));
    let current = state_ref.current_hit_index();
    for (index, hit) in state_ref.search_hits().iter().enumerate() {
        let (Some(position), Ok(page_size)) =
            (state_ref.order_position(hit.page), document.page_size(hit.page))
        else {
            continue;
        };
        let rotation = state_ref.page_rotation(hit.page);
        let rect = rotation.apply_to_rect(hit.rect, page_size);
        let rects = vec![fraction_of(rect, rotation.apply_to_size(page_size))];
        let color = if Some(index) == current { current_color } else { hit_color };
        inks.entry(position).or_default().push(Ink { rects, color });
    }

    let mut patches = Vec::new();
    for (position, inks) in inks {
        // Without a picture the page is not near the screen, or about to get
        // one, and then this runs again.
        let picture = cache_ref.slots.row_data(position).and_then(|slot| slot.image.to_rgba8());
        let Some(picture) = picture.filter(|picture| picture.width() > 0) else { continue };
        let placement = cache_ref.layout.placement(position);
        patches.extend(crate::multiply::patches(&picture, &inks).into_iter().map(|patch| PagePatch {
            x: (placement.x + patch.place.x * placement.width) as f32,
            y: (placement.y + patch.place.y * placement.height) as f32,
            width: (patch.place.width * placement.width) as f32,
            height: (patch.place.height * placement.height) as f32,
            image: Image::from_rgba8(patch.picture),
        }));
    }
    window.set_pending_line_rects(ModelRc::from(Rc::new(VecModel::from(lines))));
    window.set_pending_highlight_patches(ModelRc::from(Rc::new(VecModel::from(patches))));
}

/// A rectangle of a page of that size, as fractions of it.
fn fraction_of(rect: pdf_core::PageRect, (across, down): (f64, f64)) -> pdf_core::PageRect {
    pdf_core::PageRect {
        x: rect.x / across,
        y: rect.y / down,
        width: rect.width / across,
        height: rect.height / down,
    }
}

fn wire_spread(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // The toolbar's checkable "Dual" button flipped `dual-mode`; mirror it
    // into the state and relayout around the current page.
    let weak = window.as_weak();
    window.on_spread_toggle_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        let mode = if window.get_dual_mode() {
            SpreadMode::Dual
        } else {
            SpreadMode::Single
        };
        state.borrow_mut().set_spread_mode(mode);
        if state.borrow().document().is_none() {
            return;
        }
        relayout_at_current_page(&window, &state, &cache);
    });
}

fn wire_rotation(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // Toolbar ⟲/⟳ and Ctrl+←/→: turn pages a quarter turn — the current
    // page while reading, the whole selection while organizing.
    // Non-destructive: "Save As…" bakes the per-page rotation into a copy.
    let weak = window.as_weak();
    let state_cw = state.clone();
    let cache_cw = cache.clone();
    window.on_rotate_clockwise_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_cw, Need::Pages) {
            return;
        }
        rotate_target_pages(&window, &state_cw, &cache_cw, true);
    });

    let weak = window.as_weak();
    window.on_rotate_counter_clockwise_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state, Need::Pages) {
            return;
        }
        rotate_target_pages(&window, &state, &cache, false);
    });
}

/// Rotates the pages the current mode targets: the selection in organizer
/// mode (no-op when empty), otherwise the current page.
fn rotate_target_pages(
    window: &AppWindow,
    state: &SharedAppState,
    cache: &SharedViewCache,
    clockwise: bool,
) {
    let organizing = window.get_organizer();
    {
        let mut state_ref = state.borrow_mut();
        if state_ref.document().is_none() {
            return;
        }
        // Which *original* pages to turn.
        let originals: Vec<usize> = if organizing {
            state_ref
                .organizer_selection()
                .iter()
                .map(|&position| state_ref.original_page(position))
                .collect()
        } else {
            vec![state_ref.original_page(state_ref.current_page())]
        };
        if originals.is_empty() {
            return; // organizer with nothing selected
        }
        state_ref.rotate_pages(&originals, clockwise);
    }
    if organizing {
        // The grid and the reading view underneath both follow.
        organizer_page_set_changed(window, state, cache);
    } else {
        rotation_changed(window, state, cache);
    }
}

/// Rebuilds everything whose geometry depends on the rotation: the page
/// column, the thumbnails (their aspect ratio changed) and, when
/// presenting, the presented page.
fn rotation_changed(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    refresh_view(window, state, cache);
    refresh_thumbnails(window, state, cache);
    if window.get_presentation() {
        update_presentation_page(window, state);
    } else {
        scroll_to_current_page(window, state, cache);
    }
}

fn wire_presentation(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // Toolbar "Present" / F5 toggles; Esc leaves (see wire_selection).
    let weak = window.as_weak();
    window.on_presentation_toggle_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if state.borrow().document().is_none() {
            return;
        }
        if window.get_presentation() {
            exit_presentation(&window, &state, &cache);
        } else {
            window.set_presentation(true);
            window.window().set_fullscreen(true);
            update_presentation_page(&window, &state);
        }
    });
}

/// Leaves presentation mode and hands the view back to the page column,
/// scrolled to wherever the presentation ended up.
fn exit_presentation(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    window.set_presentation(false);
    window.window().set_fullscreen(false);
    scroll_to_current_page(window, state, cache);
}

/// Renders the current page at screen-fit scale into the presentation
/// overlay. No cache: one page at a time, and Poppler is fast enough here.
fn update_presentation_page(window: &AppWindow, state: &SharedAppState) {
    let state_ref = state.borrow();
    let Some(document) = state_ref.document() else {
        return;
    };
    // The current page is a display position; render its original.
    let original = state_ref.original_page(state_ref.current_page());
    let Ok((page_width, page_height)) = state_ref.rotated_page_size(original) else {
        return;
    };
    // Pixels of the screen: the overlay shows the picture one to one.
    let size = window.window().size();
    let scale = (f64::from(size.width) / page_width).min(f64::from(size.height) / page_height)
        * (1.0 - 1e-9);
    match document.render_page(original, scale, state_ref.page_rotation(original)) {
        Ok(rendered) => {
            let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                &rendered.pixels,
                rendered.width,
                rendered.height,
            );
            window.set_presentation_image(Image::from_rgba8(buffer));
        }
        Err(error) => window.notify_error(texts(window).invoke_not_drawn(reason(&texts(window), &error))),
    }
}

fn wire_organizer(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // Toolbar "Organize" / F8: a large multi-select thumbnail grid over
    // the reading view (the PDF Arranger experience). Reorder, delete and
    // extract act on the selection; everything stays a live preview of the
    // pending page order — "Save As…" writes it, "Reset" undoes it.
    let weak = window.as_weak();
    let state_toggle = state.clone();
    let cache_toggle = cache.clone();
    window.on_organizer_toggle_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if state_toggle.borrow().document().is_none() {
            return;
        }
        if window.get_organizer() {
            exit_organizer(&window, &state_toggle, &cache_toggle);
        } else {
            enter_organizer(&window, &state_toggle, &cache_toggle);
        }
    });

    // Cell click: select with plain / Ctrl / Shift semantics.
    let weak = window.as_weak();
    let state_click = state.clone();
    let cache_click = cache.clone();
    window.on_grid_cell_clicked(move |index, ctrl, shift| {
        let Some(window) = weak.upgrade() else { return };
        if index < 0 {
            return;
        }
        state_click
            .borrow_mut()
            .organizer_click(index as usize, ctrl, shift);
        window.set_grid_cursor(state_click.borrow().organizer_cursor() as i32);
        refresh_grid_selection(&window, &state_click, &cache_click);
    });

    // Double-click: open that page in the reading view.
    let weak = window.as_weak();
    let state_open = state.clone();
    let cache_open = cache.clone();
    window.on_grid_cell_activated(move |index| {
        let Some(window) = weak.upgrade() else { return };
        if index < 0 {
            return;
        }
        state_open.borrow_mut().set_current_page(index as usize);
        exit_organizer(&window, &state_open, &cache_open);
    });

    // Reorder drag start: remember the picked-up cell, dim it.
    let weak = window.as_weak();
    let cache_start = cache.clone();
    let state_start = state.clone();
    window.on_grid_reorder_started(move |index| {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_start, Need::Pages) {
            return;
        }
        if index < 0 {
            return;
        }
        let index = index as usize;
        if index >= cache_start.borrow().grid_layout.len() {
            return;
        }
        cache_start.borrow_mut().grid_drag = Some((index, index));
        let selection_moves = state_start.borrow().organizer_selection().contains(&index);
        window.set_grid_selection_dragged(selection_moves);
        window.set_dragged_grid_cell(index as i32);
    });

    // Reorder drag move: find the insertion gap and draw its indicator.
    let weak = window.as_weak();
    let cache_move = cache.clone();
    let state_drag = state.clone();
    window.on_grid_reorder_moved(move |x, y| {
        let Some(window) = weak.upgrade() else { return };
        let mut cache_ref = cache_move.borrow_mut();
        let Some((from, _)) = cache_ref.grid_drag else {
            return;
        };
        let target = cache_ref
            .grid_layout
            .insert_position(f64::from(x), f64::from(y));
        cache_ref.grid_drag = Some((from, target));
        // No line where dropping would change nothing.
        let state_ref = state_drag.borrow();
        if !state_ref.can_move_pages(&dragged_pages(&state_ref, from), target) {
            window.set_grid_drop_x(-1.0);
        } else if let Some((ix, iy, ih)) = cache_ref.grid_layout.indicator(target, f64::from(x)) {
            window.set_grid_drop_x(ix as f32);
            window.set_grid_drop_y(iy as f32);
            window.set_grid_drop_height(ih as f32);
        }
    });

    // Escape: the drag never happened.
    let weak = window.as_weak();
    let cache_cancel = cache.clone();
    window.on_grid_reorder_cancelled(move || {
        let Some(window) = weak.upgrade() else { return };
        cache_cancel.borrow_mut().grid_drag = None;
        window.set_dragged_grid_cell(-1);
        window.set_grid_drop_x(-1.0);
    });

    // Reorder drop: move the dragged cell — or the whole selection if the
    // dragged cell is part of it — before the target position.
    let weak = window.as_weak();
    let state_drop = state.clone();
    let cache_drop = cache.clone();
    window.on_grid_reorder_dropped(move || {
        let Some(window) = weak.upgrade() else { return };
        let drag = cache_drop.borrow_mut().grid_drag.take();
        window.set_dragged_grid_cell(-1);
        window.set_grid_drop_x(-1.0);
        let Some((from, to)) = drag else { return };
        {
            let mut state_ref = state_drop.borrow_mut();
            let positions = dragged_pages(&state_ref, from);
            if !state_ref.move_pages(&positions, to) {
                return; // dropped back where it was
            }
            state_ref.resync_search_order();
        }
        organizer_page_set_changed(&window, &state_drop, &cache_drop);
    });

    // Grid scroll: render newly exposed cells (debounced like the canvas).
    let weak = window.as_weak();
    let state_scroll = state.clone();
    let cache_weak = Rc::downgrade(&cache);
    window.on_grid_scrolled(move || {
        let (Some(window), Some(cache)) = (weak.upgrade(), cache_weak.upgrade()) else {
            return;
        };
        // A drag at the edge scrolls without a pause: draw on the way.
        if window.get_dragged_grid_cell() >= 0 && cache.borrow().grid_render_timer.running() {
            return;
        }
        let weak_timer = window.as_weak();
        let state_timer = state_scroll.clone();
        let cache_timer = Rc::downgrade(&cache);
        cache.borrow().grid_render_timer.start(
            TimerMode::SingleShot,
            SCROLL_RENDER_DEBOUNCE,
            move || {
                let (Some(window), Some(cache)) = (weak_timer.upgrade(), cache_timer.upgrade())
                else {
                    return;
                };
                render_visible_grid(&window, &state_timer, &cache);
            },
        );
    });

    // "Select all" (Ctrl+A while organizing).
    let weak = window.as_weak();
    let state_all = state.clone();
    let cache_all = cache.clone();
    window.on_organizer_select_all_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        state_all.borrow_mut().organizer_select_all();
        refresh_grid_selection(&window, &state_all, &cache_all);
    });

    // "Delete" (Delete key): drop the whole selection from the view.
    let weak = window.as_weak();
    let state_delete = state.clone();
    let cache_delete = cache.clone();
    window.on_organizer_delete_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_delete, Need::Pages) {
            return;
        }
        let (selected, pages) = {
            let state_ref = state_delete.borrow();
            (state_ref.organizer_selection().len(), state_ref.page_count())
        };
        if selected > 0 && selected == pages {
            window.invoke_refuse_deleting_all();
            return;
        }
        let deleted = state_delete.borrow_mut().delete_selected_pages();
        if deleted == 0 {
            return;
        }
        organizer_page_set_changed(&window, &state_delete, &cache_delete);
        window.invoke_pages_deleted(deleted as i32);
    });

    wire_organizer_keys(window, state.clone(), cache.clone());

    // "Move to…": what dragging does, by number.
    let weak = window.as_weak();
    let state_move = state.clone();
    let cache_move_to = cache.clone();
    window.on_organizer_move_to_requested(move |first| {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state_move, Need::Pages) {
            return;
        }
        let moved = {
            let mut state_ref = state_move.borrow_mut();
            let moved = state_ref.move_selection_to(usize::try_from(first - 1).unwrap_or(0));
            state_ref.resync_search_order();
            moved
        };
        if moved {
            organizer_page_set_changed(&window, &state_move, &cache_move_to);
            show_grid_cursor(&window, &state_move, &cache_move_to);
        }
    });

    // The size of the pages in the grid.
    let cache_extract = cache.clone();
    let weak = window.as_weak();
    let state_size = state.clone();
    window.on_grid_page_size_changed(move || {
        let Some(window) = weak.upgrade() else { return };
        refresh_organizer(&window, &state_size, &cache);
        show_grid_cursor(&window, &state_size, &cache);
    });

    // "Extract…": save the selected pages (display order) as a new PDF.
    wire_organizer_extract(window, state, cache_extract);
}

/// The keyboard in the grid: the arrows move over the pages, Space selects,
/// Shift extends and Enter opens.
fn wire_organizer_keys(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    let weak = window.as_weak();
    let state_step = state.clone();
    let cache_step = cache.clone();
    window.on_grid_step(move |step, extend| {
        let Some(window) = weak.upgrade() else { return };
        let position = {
            let layout = &cache_step.borrow().grid_layout;
            let cursor = state_step.borrow().organizer_cursor();
            // Page Up and Page Down go as many rows as are in sight.
            let rows = layout.cells().get(cursor).map_or(1, |cell| {
                (f64::from(window.get_organizer_height()) / (cell.height + ORGANIZER_NUMBER_HEIGHT + ORGANIZER_SPACING)) as usize
            });
            let (step, times) = match step {
                0 => (GridStep::Left, 1),
                1 => (GridStep::Right, 1),
                2 => (GridStep::Up, 1),
                3 => (GridStep::Down, 1),
                4 => (GridStep::First, 1),
                5 => (GridStep::Last, 1),
                6 => (GridStep::Up, rows.max(1)),
                _ => (GridStep::Down, rows.max(1)),
            };
            (0..times).fold(cursor, |position, _| layout.step(position, step))
        };
        state_step.borrow_mut().move_organizer_cursor(position, extend);
        refresh_grid_selection(&window, &state_step, &cache_step);
        show_grid_cursor(&window, &state_step, &cache_step);
    });

    let weak = window.as_weak();
    let state_toggle = state.clone();
    let cache_toggle = cache.clone();
    window.on_grid_toggle(move || {
        let Some(window) = weak.upgrade() else { return };
        let cursor = state_toggle.borrow().organizer_cursor();
        state_toggle.borrow_mut().organizer_click(cursor, true, false);
        refresh_grid_selection(&window, &state_toggle, &cache_toggle);
        show_grid_cursor(&window, &state_toggle, &cache_toggle);
    });

    let weak = window.as_weak();
    let state_open = state.clone();
    window.on_grid_open(move || {
        let Some(window) = weak.upgrade() else { return };
        let cursor = state_open.borrow().organizer_cursor();
        window.invoke_grid_cell_activated(cursor as i32);
    });

    // A context menu is about the selection: the page it opens on joins in,
    // alone, unless it was already part of it.
    let weak = window.as_weak();
    let state_context = state.clone();
    let cache_context = cache.clone();
    window.on_grid_context(move |index| {
        let Some(window) = weak.upgrade() else { return };
        {
            let mut state_ref = state_context.borrow_mut();
            let position = usize::try_from(index).unwrap_or(state_ref.organizer_cursor());
            if index < 0 && !state_ref.organizer_selection().is_empty() {
                return;
            }
            if !state_ref.organizer_selection().contains(&position) {
                state_ref.organizer_click(position, false, false);
            }
        }
        refresh_grid_selection(&window, &state_context, &cache_context);
    });

    let weak = window.as_weak();
    window.on_organizer_clear_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        state.borrow_mut().clear_organizer_selection();
        refresh_grid_selection(&window, &state, &cache);
    });
}

/// Brings the page the keys act on into sight.
fn show_grid_cursor(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let cursor = state.borrow().organizer_cursor();
    let scroll = -f64::from(window.get_grid_scroll_y());
    let view_height = f64::from(window.get_organizer_height());
    let shown = cache.borrow().grid_layout.scroll_to_show(cursor, scroll, view_height);
    if shown != scroll {
        window.set_grid_scroll_y(-shown as f32);
    }
    window.set_grid_cursor(cursor as i32);
}

/// Extraction of the organizer selection: the selected pages, in display
/// order, written as a standalone PDF (the open document is untouched, so
/// the copy is not opened — like the single-page "Extract…").
fn wire_organizer_extract(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    let weak = window.as_weak();
    window.on_organizer_extract_requested(move || {
        let Some(window) = weak.upgrade() else { return };
        if refused(&window, &state, Need::Everything) {
            return;
        }
        commit_text_box(&window, &state, &cache);
        // Snapshot synchronously: no state borrows may live across await.
        let (output, count, suggested) = {
            let state_ref = state.borrow();
            let Some(output) = Output::of(&state_ref) else { return };
            let selection = state_ref.organizer_selection();
            if selection.is_empty() {
                return;
            }
            // Display positions → original indices, in display order.
            let originals: Vec<usize> = selection
                .iter()
                .map(|&position| state_ref.original_page(position))
                .collect();
            let stem = stem_of(&window, &output.source);
            let count = originals.len();
            (
                output.only(originals),
                count,
                format!("{}.pdf", texts(&window).invoke_pages_name(stem, count as i32)),
            )
        };

        let weak = window.as_weak();
        let (state, cache) = (state.clone(), cache.clone());
        let dialog = async move {
            let Some(window) = weak.upgrade() else { return };
            if !may_lose(&window, &state, &cache, LossStep::Extract).await {
                return;
            }
            let words = texts(&window);
            let desktop = cache.borrow().desktop.clone();
            let picked = desktop
                .pick(
                    FilePick::save_file(words.invoke_extract_title(count as i32))
                        .with_filter(words.invoke_pdf_files(), &["pdf"])
                        .with_file_name(suggested)
                        .with_directory(output.source.parent()),
                )
                .await;
            let (Some(target), Some(window)) = (picked.into_iter().next(), weak.upgrade()) else {
                return; // dialog cancelled, or window already closed
            };

            let shown_path = target.clone();
            let text = texts(&window).invoke_saving(file_name_of(&target).into());
            let written = write_in_background(&window, text, move || {
                output.save_open_apart(&target)
            })
            .await;
            leave_after_writing(&window, written.is_ok(), false);
            match written {
                Ok(()) => window.notify(texts(&window).invoke_pages_extracted(count as i32, shown(&shown_path))),
                Err(error) => notify_nothing_written(&window, &error),
            }
        };
        if let Err(error) = slint::spawn_local(dialog) {
            eprintln!("failed to spawn organizer extract dialog task: {error}");
        }
    });
}

/// What a drag that picked up the page at `from` carries: the whole selection
/// when the page is part of it.
fn dragged_pages(state: &AppState, from: usize) -> Vec<usize> {
    let selection = state.organizer_selection();
    if selection.contains(&from) {
        selection.iter().copied().collect()
    } else {
        vec![from]
    }
}

/// Enters organizer mode: fresh selection, the page being read in sight.
fn enter_organizer(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    {
        let mut state_ref = state.borrow_mut();
        state_ref.clear_organizer_selection();
        let current = state_ref.current_page();
        state_ref.move_organizer_cursor(current, false);
    }
    window.set_organizer(true);
    window.set_grid_scroll_y(0.0);
    window.set_dragged_grid_cell(-1);
    window.set_grid_drop_x(-1.0);
    refresh_organizer(window, state, cache);
    show_grid_cursor(window, state, cache);
    window.invoke_focus_document();
}

/// Leaves organizer mode and hands the view back to the reading column,
/// anchored on the page the user last touched.
fn exit_organizer(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    window.set_organizer(false);
    cache.borrow_mut().grid_drag = None;
    // The reading view stayed in sync through the edits; just re-anchor.
    scroll_to_current_page(window, state, cache);
    update_current_page_indicator(window, state, cache);
}

/// A page-set edit made from the organizer: refresh the grid *and* the
/// reading view underneath (thumbnails, bookmarks, OCR work list) so
/// leaving the mode is instant and consistent.
fn organizer_page_set_changed(
    window: &AppWindow,
    state: &SharedAppState,
    cache: &SharedViewCache,
) {
    refresh_organizer(window, state, cache);
    refresh_view(window, state, cache);
    refresh_thumbnails(window, state, cache);
    refresh_bookmarks(window, state);
    refresh_batch_ui(window, state, cache);
}

/// Rebuilds the organizer grid from the pending page order: cell layout,
/// placeholders, selection flags and content size, then lazily renders
/// the visible cells.
fn refresh_organizer(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    {
        let state_ref = state.borrow();
        let mut cache_ref = cache.borrow_mut();
        let cache_ref = &mut *cache_ref;
        if state_ref.document().is_none() {
            cache_ref.grid_layout = GridLayout::default();
            cache_ref.grid_jobs.reset(&mut cache_ref.grid_rendered);
            cache_ref.grid.set_vec(Vec::new());
            return;
        }
        // At the same size, a page that stays in its cell keeps its picture.
        let pixel_ratio = f64::from(window.window().scale_factor());
        let cell_width = grid_page_size(window).width();
        let keep_image =
            cache_ref.grid_jobs.relayout(slot_keys(&state_ref), cell_width * pixel_ratio, &mut cache_ref.grid_rendered);
        let available_width = f64::from(window.get_organizer_width());
        let layout = GridLayout::compute(&state_ref.display_page_sizes(), cell_width, available_width, pixel_ratio);
        let selection = state_ref.organizer_selection();
        let cells: Vec<GridCell> = layout
            .cells()
            .iter()
            .enumerate()
            .map(|(index, cell)| GridCell {
                x: cell.x as f32,
                y: cell.y as f32,
                width: cell.width as f32,
                height: cell.height as f32,
                image: carried_image(&keep_image, index, |old| cache_ref.grid.row_data(old).map(|cell| cell.image)),
                selected: selection.contains(&index),
            })
            .collect();
        window.set_grid_content_width(layout.content_width() as f32);
        window.set_grid_content_height(layout.total_height() as f32);
        window.set_organizer_selection_count(selection.len() as i32);
        window.set_grid_first_selected(selection.first().map_or(0, |&first| first as i32 + 1));
        cache_ref.grid_layout = layout;
        // Before the pages: the one with the focus takes it as it appears.
        window.set_grid_cursor(state_ref.organizer_cursor() as i32);
        cache_ref.grid.set_vec(cells);
    }
    render_visible_grid(window, state, cache);
}

/// Updates only the selection tint/count on the existing grid cells — no
/// relayout or re-render (selection changes are frequent).
fn refresh_grid_selection(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let state_ref = state.borrow();
    let cache_ref = cache.borrow();
    let selection = state_ref.organizer_selection();
    for index in 0..cache_ref.grid.row_count() {
        if let Some(mut cell) = cache_ref.grid.row_data(index) {
            let selected = selection.contains(&index);
            if cell.selected != selected {
                cell.selected = selected;
                cache_ref.grid.set_row_data(index, cell);
            }
        }
    }
    window.set_organizer_selection_count(selection.len() as i32);
    window.set_grid_first_selected(selection.first().map_or(0, |&first| first as i32 + 1));
}

/// Renders grid cells within the visible band (± margin) and evicts the
/// ones scrolled far away — the thumbnail-column pattern, in a grid.
fn render_visible_grid(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let scroll_top = -f64::from(window.get_grid_scroll_y());
    let view_height = f64::from(window.get_organizer_height());

    let state_ref = state.borrow();
    if state_ref.document().is_none() {
        return;
    }
    let mut cache_ref = cache.borrow_mut();
    if cache_ref.grid_layout.is_empty() {
        return;
    }

    let cache_ref = &mut *cache_ref;
    let visible = cache_ref.grid_layout.visible_range(scroll_top, view_height);
    let keep = visible.start.saturating_sub(THUMB_RENDER_MARGIN)
        ..(visible.end + THUMB_RENDER_MARGIN).min(cache_ref.grid_layout.len());

    cache_ref.worker.retain(RenderTarget::Grid, |request| keep.contains(&request.slot));
    let (wanted, evicted) = cache_ref.grid_jobs.plan(&mut cache_ref.grid_rendered, &visible, &keep);
    for index in wanted {
        let original = state_ref.original_page(index);
        let Ok((page_width, _)) = state_ref.rotated_page_size(original) else {
            cache_ref.grid_jobs.pending.remove(&index);
            continue;
        };
        cache_ref.worker.request(RenderRequest {
            target: RenderTarget::Grid,
            generation: cache_ref.grid_jobs.generation,
            slot: index,
            page: original,
            scale: scale_for_width(cache_ref.grid_jobs.scale, page_width),
            rotation: state_ref.page_rotation(original),
            region: None,
        });
    }
    for index in evicted {
        if let Some(mut cell) = cache_ref.grid.row_data(index) {
            cell.image = Image::default();
            cache_ref.grid.set_row_data(index, cell);
        }
    }
}

/// What each slot of the pending view shows, in display order: the page
/// and its rotation. Two layouts with equal keys show the same pictures.
fn slot_keys(state: &AppState) -> Vec<SlotKey> {
    state
        .page_order()
        .iter()
        .map(|&original| (original, state.page_rotation(original)))
        .collect()
}

/// The image slot `index` starts a new layout with: the one its page had
/// in the previous layout — `sources` is [`RenderTracker::relayout`]'s
/// answer, `previous` reads the old model — or a blank placeholder.
fn carried_image(
    sources: &[Option<usize>],
    index: usize,
    previous: impl Fn(usize) -> Option<Image>,
) -> Image {
    sources
        .get(index)
        .copied()
        .flatten()
        .and_then(previous)
        .unwrap_or_default()
}

/// Collects what the render thread finished and puts the pixels in their
/// slots. Runs on the UI thread, woken by the worker (`render-ready`).
/// Outcomes nobody waits for any more — a superseded layout, a page that
/// scrolled away — are dropped.
fn deliver_renders(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let mut page_changed = false;
    loop {
        let Some(RenderOutcome { request, result }) = cache.borrow().worker.try_recv() else {
            break;
        };
        let mut cache_ref = cache.borrow_mut();
        let cache_ref = &mut *cache_ref;
        if request.target == RenderTarget::Preview {
            deliver_link_preview(window, cache_ref, request.generation, result);
            continue;
        }
        let (tracker, rendered) = match request.target {
            // Handled above; kept so the match stays exhaustive without a
            // wildcard that would hide a future target.
            RenderTarget::Preview => continue,
            RenderTarget::Canvas => (&mut cache_ref.canvas_jobs, &mut cache_ref.rendered),
            RenderTarget::Thumbnail => (&mut cache_ref.thumb_jobs, &mut cache_ref.thumb_rendered),
            RenderTarget::Grid => (&mut cache_ref.grid_jobs, &mut cache_ref.grid_rendered),
        };
        if !tracker.accept(request.generation, request.slot, request.scale) {
            continue;
        }
        let page = match result {
            Ok(page) => page,
            Err(error) => {
                window.notify_error(texts(window).invoke_not_drawn(reason(&texts(window), &AppError::Pdf(error))));
                continue;
            }
        };
        let image = Image::from_rgba8(page);
        tracker.stale.remove(&request.slot);
        rendered.insert(request.slot);
        match request.target {
            RenderTarget::Preview => {}
            RenderTarget::Canvas | RenderTarget::Thumbnail => {
                let model = if request.target == RenderTarget::Canvas {
                    &cache_ref.slots
                } else {
                    &cache_ref.thumbs
                };
                if let Some(mut slot) = model.row_data(request.slot) {
                    slot.image = image;
                    model.set_row_data(request.slot, slot);
                }
                page_changed |= request.target == RenderTarget::Canvas;
            }
            RenderTarget::Grid => {
                if let Some(mut cell) = cache_ref.grid.row_data(request.slot) {
                    cell.image = image;
                    cache_ref.grid.set_row_data(request.slot, cell);
                }
            }
        }
    }
    // Highlights are drawn from the picture of their page.
    if page_changed && !state.borrow().pending_markups().is_empty() {
        rebuild_pending_highlights(window, state, cache);
    }
}

fn wire_scrolling(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // Live part on every scroll event: just the page indicator (arithmetic).
    // Rendering is debounced so flinging over many pages never blocks on
    // Poppler. Weak cache reference: see wire_thumbnails.
    let weak = window.as_weak();
    let state_scroll = state.clone();
    let cache_weak = Rc::downgrade(&cache);
    window.on_scrolled(move || {
        let (Some(window), Some(cache)) = (weak.upgrade(), cache_weak.upgrade()) else {
            return;
        };
        // Pages lowered to clear the search bar take their usual place as
        // soon as that can be done without moving them on screen.
        let lowered = window.get_page_lowered();
        if lowered > 0.0 && -window.get_scroll_y() >= lowered {
            window.set_page_lowered(0.0);
            window.set_scroll_y(window.get_scroll_y() + lowered);
        }
        update_current_page_indicator(&window, &state_scroll, &cache);
        // The content moved under the pointer: whatever it rested on is not
        // there any more. (The next pointer move finds the new link.)
        clear_link_hover(&window, &cache);

        let weak = window.as_weak();
        let state = state_scroll.clone();
        let cache_for_timer = cache_weak.clone();
        cache.borrow().render_timer.start(
            TimerMode::SingleShot,
            SCROLL_RENDER_DEBOUNCE,
            move || {
                let (Some(window), Some(cache)) = (weak.upgrade(), cache_for_timer.upgrade())
                else {
                    return;
                };
                render_visible(&window, &state, &cache);
            },
        );
    });

    // Arrow-key scrolling: clamp to the document and set the position; the
    // viewport-y change then drives the indicator + debounced render like
    // any other scroll.
    let weak = window.as_weak();
    let cache_step = cache.clone();
    window.on_scroll_step_requested(move |direction| {
        let Some(window) = weak.upgrade() else { return };
        let target = {
            let cache_ref = cache_step.borrow();
            if cache_ref.layout.is_empty() {
                return;
            }
            let (_, canvas_height) = canvas_size(&window);
            let max_scroll = (cache_ref.layout.total_height() - canvas_height).max(0.0);
            (-window.get_scroll_y() as f64 + f64::from(direction) * SCROLL_STEP)
                .clamp(0.0, max_scroll)
        };
        window.set_scroll_y(-target as f32);
    });

    // On resize, fit modes relayout at the new scale; manual zoom only needs
    // newly exposed pages rendered.
    let weak = window.as_weak();
    window.on_canvas_resized(move || {
        let Some(window) = weak.upgrade() else { return };
        let needs_refresh = {
            let state_ref = state.borrow();
            if state_ref.document().is_none() {
                return;
            }
            if cache.borrow().pixel_ratio != f64::from(window.window().scale_factor()) {
                true // on another monitor: its pixels are of another size
            } else if matches!(state_ref.zoom_mode(), ZoomMode::Manual(_)) {
                false // manual zoom is viewport-independent
            } else {
                let on_screen = cache.borrow().scale;
                match state_ref.effective_scale(canvas_size(&window)) {
                    Ok(Some(new_scale)) => {
                        (new_scale - on_screen).abs() > on_screen * SCALE_EPSILON
                    }
                    _ => false,
                }
            }
        };
        let new_screen = cache.borrow().pixel_ratio != f64::from(window.window().scale_factor());
        if needs_refresh {
            refresh_view(&window, &state, &cache);
            uncover_edited_line(&window, &state, &cache);
        } else {
            uncover_edited_line(&window, &state, &cache);
            render_visible(&window, &state, &cache);
        }
        if new_screen {
            refresh_thumbnails(&window, &state, &cache);
        }
        // The sidebar height follows the window height, so a resize can
        // expose new thumbnails too.
        render_visible_thumbnails(&window, &state, &cache);
        // Entering/leaving fullscreen also lands here: keep the presented
        // page rendered at the new screen size.
        if window.get_presentation() {
            update_presentation_page(&window, &state);
        }
        // The organizer grid's column count depends on the width.
        if window.get_organizer() {
            refresh_organizer(&window, &state, &cache);
        }
    });
}

/// Viewport size of the page canvas in logical pixels.
fn canvas_size(window: &AppWindow) -> (f64, f64) {
    (
        window.get_canvas_width() as f64,
        window.get_canvas_height() as f64,
    )
}

/// Rebuilds the page column for the current document and zoom: recomputes the
/// layout, resets all slots to placeholders, then renders the visible ones.
fn refresh_view(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    // Zoom, an edit, a relayout: positions on screen mean something else now.
    clear_link_hover(window, cache);
    if matches!(cache.borrow().arranging, Some(Arranging::NewTextBox { .. })) {
        stop_arranging(window, cache);
    }
    if cache.borrow().software_renderer {
        let longest = SOFTWARE_LONGEST_SIDE / f64::from(window.window().scale_factor());
        state.borrow_mut().set_longest_side(longest);
    }
    {
        let state_ref = state.borrow();
        let Some(document) = state_ref.document() else {
            let mut cache_ref = cache.borrow_mut();
            let cache_ref = &mut *cache_ref;
            cache_ref.layout = PageLayout::default();
            cache_ref.canvas_jobs.reset(&mut cache_ref.rendered);
            cache_ref.slots.set_vec(Vec::new());
            window.set_page_count(0);
            window.set_content_width(0.0);
            window.set_content_height(0.0);
            window.set_has_unsaved_edits(false);
            return;
        };

        let scale = match state_ref.effective_scale(canvas_size(window)) {
            Ok(Some(scale)) => scale,
            Ok(None) => return,
            Err(error) => {
                window.notify_error(texts(window).invoke_not_drawn(reason(&texts(window), &error)));
                return;
            }
        };

        // Display order: the canvas previews the pending page order live.
        let pixel_ratio = f64::from(window.window().scale_factor());
        let layout = PageLayout::compute(
            &state_ref.display_page_sizes(),
            scale,
            PAGE_SPACING,
            state_ref.spread_mode(),
            pixel_ratio,
        );
        let mut cache_ref = cache.borrow_mut();
        let cache_ref = &mut *cache_ref;
        // Pages that are still the same page keep their picture: untouched
        // when the scale is unchanged too (an edit that only moved overlays
        // must not re-rasterize anything), stretched until re-rendered
        // otherwise (zooming).
        let keep_image =
            cache_ref.canvas_jobs.relayout(slot_keys(&state_ref), scale * pixel_ratio, &mut cache_ref.rendered);
        let slots: Vec<PageSlot> = layout
            .placements()
            .iter()
            .enumerate()
            .map(|(index, placement)| PageSlot {
                x: placement.x as f32,
                y: placement.y as f32,
                width: placement.width as f32,
                height: placement.height as f32,
                image: carried_image(&keep_image, index, |old| cache_ref.slots.row_data(old).map(|slot| slot.image)),
            })
            .collect();

        window.set_content_width(layout.content_width() as f32);
        window.set_content_height(layout.total_height() as f32);

        cache_ref.layout = layout;
        cache_ref.scale = scale;
        cache_ref.pixel_ratio = pixel_ratio;
        cache_ref.slots.set_vec(slots);

        window.set_document_name(document.file_name().into());
        window.set_page_count(state_ref.page_count() as i32);
        window.set_zoom_percent(percent_of_scale(scale).round() as i32);
        // Drives the toolbar's "Save As…" enablement alongside pending
        // highlights; refresh_view is the single choke point for both
        // rotating and opening (which resets the rotation).
        window.set_can_undo(state_ref.can_undo());
        window.set_can_redo(state_ref.can_redo());
        window.set_has_unsaved_edits(state_ref.has_unsaved_edits());
    }
    if let Err(error) = sync_text_edits(window, state, cache) {
        window.notify_error(texts(window).invoke_not_drawn(reason(&texts(window), &error)));
    }
    // Pending annotation deletions (and their undo) show by hiding the
    // annotation natively; the affected pages are re-rendered below.
    if sync_hidden_annotations(state, cache) {
        render_visible_thumbnails(window, state, cache);
        if window.get_organizer() {
            render_visible_grid(window, state, cache);
        }
    }
    render_visible(window, state, cache);
    refresh_annotation_selection(window, state, cache);
    // Page tops and rect sizes depend on the scale; keep overlays in sync.
    rebuild_search_highlights(window, state, cache);
    rebuild_selection_overlay(window, state, cache);
    rebuild_free_text_overlay(window, state, cache);
    rebuild_stamp_overlay(window, state, cache);
    refresh_active_stamp(window, state, cache);
    refresh_image_selection(window, state, cache);
    rebuild_image_previews(window, state, cache);
    refresh_form_widgets(window, state, cache);
}

/// Syncs the search bar and the edge of the current match with the active
/// search; its colours go in with the pending highlights.
fn rebuild_search_highlights(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    {
        let state_ref = state.borrow();
        let cache_ref = cache.borrow();
        let hits = state_ref.search_hits();
        let current = state_ref.current_hit_index();
        let edge = current.and_then(|index| {
            let hit = &hits[index];
            // Hit rects live in unrotated page space; the overlay is drawn in
            // the page's own rotated view, on its slot in the display order.
            let page_size = state_ref.document()?.page_size(hit.page).ok()?;
            let rect = state_ref.page_rotation(hit.page).apply_to_rect(hit.rect, page_size);
            let placement = cache_ref.layout.placement(state_ref.order_position(hit.page)?);
            Some(SearchHighlight {
                x: (placement.x + rect.x * cache_ref.scale) as f32,
                y: (placement.y + rect.y * cache_ref.scale) as f32,
                width: (rect.width * cache_ref.scale) as f32,
                height: (rect.height * cache_ref.scale) as f32,
            })
        });
        window.set_search_current(current.map_or(0, |index| index + 1) as i32);
        window.set_search_total(hits.len() as i32);
        window.set_search_capped(state_ref.search_capped());
        window.set_search_missed(false);
        window.set_search_active(!hits.is_empty());
        window.set_search_highlights(ModelRc::from(Rc::new(VecModel::from_iter(edge))));
    }
    rebuild_pending_highlights(window, state, cache);
}

/// Scrolls the main view so the current search hit sits near its middle,
/// never under the search bar.
fn scroll_to_current_hit(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    /// Room left between the bar and the hit.
    const MARGIN: f64 = 12.0;
    let (scroll_y, scroll_x, lowered) = {
        let state_ref = state.borrow();
        let cache_ref = cache.borrow();
        let Some(current) = state_ref.current_hit_index() else {
            return;
        };
        let hit = &state_ref.search_hits()[current];
        let (canvas_width, canvas_height) = canvas_size(window);
        // The hit rect is in unrotated page space; work on its view spot.
        let rect = match state_ref.document().and_then(|document| {
            document.page_size(hit.page).ok()
        }) {
            Some(page_size) => state_ref.page_rotation(hit.page).apply_to_rect(hit.rect, page_size),
            None => hit.rect,
        };
        let Some(position) = state_ref.order_position(hit.page) else {
            return; // the hit's page is deleted from the pending view
        };
        let scale = cache_ref.scale;
        let placement = cache_ref.layout.placement(position);
        let top = placement.y + rect.y * scale;
        let max_scroll = (cache_ref.layout.total_height() - canvas_height).max(0.0);
        let scroll_y = (top + rect.height * scale / 2.0 - canvas_height / 2.0).clamp(0.0, max_scroll);

        // Sideways only when the hit is out of sight.
        let left = cache_ref.content_offset(canvas_width) + placement.x + rect.x * scale;
        let right = left + rect.width * scale;
        let max_scroll = (cache_ref.layout.content_width() - canvas_width).max(0.0);
        let mut scroll_x = (-f64::from(window.get_scroll_x())).clamp(0.0, max_scroll);
        if left < scroll_x || right > scroll_x + canvas_width {
            scroll_x = ((left + right - canvas_width) / 2.0).clamp(0.0, max_scroll);
        }

        let covered = right - scroll_x > f64::from(window.get_search_cover_left()) - MARGIN
            && left - scroll_x < f64::from(window.get_search_cover_right()) + MARGIN;
        let (scroll_y, lowered) = if covered {
            clear_of_cover(scroll_y, top, f64::from(window.get_search_cover_bottom()) + MARGIN)
        } else {
            (scroll_y, 0.0)
        };
        (scroll_y, scroll_x, lowered)
    };
    window.set_page_lowered(lowered as f32);
    window.set_scroll_y(-scroll_y as f32);
    window.set_scroll_x(-scroll_x as f32);
    render_visible(window, state, cache);
}

/// Renders pages inside the visible range (± [`RENDER_MARGIN`]) that are not
/// rendered yet, evicts the ones that scrolled far away, and re-derives the
/// current page from the viewport center.
fn render_visible(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let scroll_top = -window.get_scroll_y() as f64;
    let (_, canvas_height) = canvas_size(window);

    {
        let state_ref = state.borrow();
        if state_ref.document().is_none() {
            return;
        }
        let mut cache_ref = cache.borrow_mut();
        if cache_ref.layout.is_empty() {
            return;
        }

        let cache_ref = &mut *cache_ref;
        let visible = cache_ref.layout.visible_range(scroll_top, canvas_height);
        let keep = visible.start.saturating_sub(RENDER_MARGIN)
            ..(visible.end + RENDER_MARGIN).min(cache_ref.layout.len());

        // The page being read gets all its pixels; the ones around it fewer
        // if it is large, or a few plans would take gigabytes.
        let reading = cache_ref.layout.most_visible(scroll_top, canvas_height);
        let (scale, pixel_ratio) = (cache_ref.scale, cache_ref.pixel_ratio);
        let mut reduced = HashSet::new();
        let scales: HashMap<usize, f64> = keep
            .clone()
            .filter_map(|slot| {
                let size = state_ref.rotated_page_size(state_ref.original_page(slot)).ok()?;
                let full = raster_scale(size, scale, pixel_ratio);
                let nearby = nearby_raster_scale(size, scale, pixel_ratio);
                if slot == reading {
                    return Some((slot, full));
                }
                if nearby < full {
                    reduced.insert(slot);
                }
                Some((slot, nearby))
            })
            .collect();
        cache_ref.canvas_jobs.adjust(&mut cache_ref.rendered, &scales);
        cache_ref.worker.retain(RenderTarget::Canvas, |request| {
            scales.get(&request.slot) == Some(&request.scale)
        });
        let (mut wanted, evicted) = cache_ref.canvas_jobs.plan(&mut cache_ref.rendered, &visible, &keep);
        // First the pages that hold more than their share now: their memory
        // is needed for the one being read.
        let shown = &cache_ref.canvas_jobs.shown;
        wanted.sort_by_key(|slot| {
            !(reduced.contains(slot) && shown.get(slot) > scales.get(slot))
        });
        for index in wanted {
            // Slot `index` is a display position; render the page the
            // pending order puts there.
            let original = state_ref.original_page(index);
            let Some(&scale) = scales.get(&index) else {
                cache_ref.canvas_jobs.pending.remove(&index);
                continue;
            };
            cache_ref.worker.request(RenderRequest {
                target: RenderTarget::Canvas,
                generation: cache_ref.canvas_jobs.generation,
                slot: index,
                page: original,
                scale,
                rotation: state_ref.page_rotation(original),
                region: None,
            });
        }
        for index in evicted {
            if let Some(mut slot) = cache_ref.slots.row_data(index) {
                slot.image = Image::default();
                cache_ref.slots.set_row_data(index, slot);
            }
        }
    }

    update_current_page_indicator(window, state, cache);
    let current = state.borrow().current_page();
    keep_current_thumbnail_visible(window, state, cache, current);
}

/// Derives the current page from the viewport center and reflects it in the
/// state and the toolbar indicator. Cheap: no rendering involved.
fn update_current_page_indicator(
    window: &AppWindow,
    state: &SharedAppState,
    cache: &SharedViewCache,
) {
    let current = {
        let cache_ref = cache.borrow();
        if cache_ref.layout.is_empty() {
            return;
        }
        let (_, canvas_height) = canvas_size(window);
        let center = -window.get_scroll_y() as f64 + canvas_height / 2.0;
        cache_ref.layout.page_at(center)
    };
    state.borrow_mut().set_current_page(current);
    window.set_current_page(current as i32 + 1);
    // The toolbar star and scan indicator track the page shown; every
    // page change ends here.
    let state_ref = state.borrow();
    window.set_current_bookmarked(state_ref.current_page_bookmarked());
    let original = state_ref.original_page(current);
    window.set_current_image_only(
        state_ref
            .document()
            .is_some_and(|document| document.is_image_only(original)),
    );
    window.set_current_ocr_done(state_ref.has_ocr_text_for(original));
}

/// Rebuilds the thumbnail column for the current document. Zoom-independent:
/// called only when the document changes.
fn refresh_thumbnails(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    {
        let state_ref = state.borrow();
        let mut cache_ref = cache.borrow_mut();
        let cache_ref = &mut *cache_ref;
        if state_ref.document().is_none() {
            cache_ref.thumb_layout = PageLayout::default();
            cache_ref.thumb_jobs.reset(&mut cache_ref.thumb_rendered);
            cache_ref.thumbs.set_vec(Vec::new());
            return;
        }
        // Zoom-independent, so a page that stays in its slot keeps its
        // thumbnail as is, on the same screen.
        let pixel_ratio = f64::from(window.window().scale_factor());
        let keep_image =
            cache_ref.thumb_jobs.relayout(slot_keys(&state_ref), pixel_ratio, &mut cache_ref.thumb_rendered);

        // Display order (like the canvas) with rotated sizes — sideways
        // rotations change the aspect ratio, so the column is rebuilt on
        // rotation and order changes too.
        let mut slots: Vec<PageSlot> = state_ref
            .display_page_sizes()
            .iter()
            .enumerate()
            .map(|(index, &(width, height))| PageSlot {
                // The panel centres them; `y` follows below.
                x: 0.0,
                y: 0.0,
                width: THUMBNAIL_WIDTH as f32,
                height: ((height * scale_for_width(THUMBNAIL_WIDTH, width) * pixel_ratio).ceil() / pixel_ratio) as f32,
                image: carried_image(&keep_image, index, |old| cache_ref.thumbs.row_data(old).map(|slot| slot.image)),
            })
            .collect();
        // Drives the toolbar's "Save As…" and "Reset" enablement alongside
        // highlights and rotation; this function runs on every page-set
        // change (moves and deletions alike).
        window.set_reordered(state_ref.pages_edited());
        cache_ref.thumb_layout = PageLayout::from_heights(
            slots.iter().map(|slot| f64::from(slot.height) + THUMBNAIL_LABEL),
            PAGE_SPACING,
        );
        for (index, slot) in slots.iter_mut().enumerate() {
            // On a whole pixel, like the pages.
            slot.y = ((cache_ref.thumb_layout.offset_of(index) * pixel_ratio).round() / pixel_ratio) as f32;
        }
        window.set_thumbnails_height(cache_ref.thumb_layout.total_height() as f32);
        cache_ref.thumbs.set_vec(slots);
    }
    render_visible_thumbnails(window, state, cache);
}

/// Renders thumbnails inside the sidebar's visible range (± margin) and
/// evicts the ones that scrolled far away.
fn render_visible_thumbnails(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let scroll_top = -window.get_thumbs_scroll_y() as f64;
    let sidebar_height = window.get_sidebar_height() as f64;

    let state_ref = state.borrow();
    if state_ref.document().is_none() {
        return;
    }
    let mut cache_ref = cache.borrow_mut();
    if cache_ref.thumb_layout.is_empty() {
        return;
    }

    let cache_ref = &mut *cache_ref;
    let visible = cache_ref.thumb_layout.visible_range(scroll_top, sidebar_height);
    let keep = visible.start.saturating_sub(THUMB_RENDER_MARGIN)
        ..(visible.end + THUMB_RENDER_MARGIN).min(cache_ref.thumb_layout.len());

    cache_ref.worker.retain(RenderTarget::Thumbnail, |request| keep.contains(&request.slot));
    let (wanted, evicted) = cache_ref.thumb_jobs.plan(&mut cache_ref.thumb_rendered, &visible, &keep);
    for index in wanted {
        // Slot `index` shows the page the pending order puts there.
        let original = state_ref.original_page(index);
        // Rotated width: the fixed thumbnail width spans the page edge
        // that is horizontal *as displayed*.
        let Ok((page_width, _)) = state_ref.rotated_page_size(original) else {
            cache_ref.thumb_jobs.pending.remove(&index);
            continue;
        };
        cache_ref.worker.request(RenderRequest {
            target: RenderTarget::Thumbnail,
            generation: cache_ref.thumb_jobs.generation,
            slot: index,
            page: original,
            scale: scale_for_width(THUMBNAIL_WIDTH, page_width) * cache_ref.thumb_jobs.scale,
            rotation: state_ref.page_rotation(original),
            region: None,
        });
    }
    for index in evicted {
        if let Some(mut slot) = cache_ref.thumbs.row_data(index) {
            slot.image = Image::default();
            cache_ref.thumbs.set_row_data(index, slot);
        }
    }
}

/// Scrolls the sidebar just enough to bring the current page's thumbnail
/// fully into view (no-op when it already is).
fn keep_current_thumbnail_visible(
    window: &AppWindow,
    state: &SharedAppState,
    cache: &SharedViewCache,
    index: usize,
) {
    let target = {
        let cache_ref = cache.borrow();
        if cache_ref.thumb_layout.is_empty() {
            return;
        }
        let top = cache_ref.thumb_layout.offset_of(index);
        let visible = cache_ref
            .thumb_layout
            .visible_range(-window.get_thumbs_scroll_y() as f64, window.get_sidebar_height() as f64);
        if visible.contains(&index) {
            return; // already in view
        }
        let max_scroll =
            (cache_ref.thumb_layout.total_height() - window.get_sidebar_height() as f64).max(0.0);
        (top - PAGE_SPACING).clamp(0.0, max_scroll)
    };
    window.set_thumbs_scroll_y(-target as f32);
    render_visible_thumbnails(window, state, cache);
}

/// Lays the pages out again, at another zoom for instance, and stays on the
/// page being read.
fn relayout_at_current_page(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    // Until the view scrolls there, another page may lie where it was.
    let current = state.borrow().current_page();
    refresh_view(window, state, cache);
    state.borrow_mut().set_current_page(current);
    scroll_to_current_page(window, state, cache);
}

/// Scrolls so the current page starts at the top of the canvas (with its
/// margin) and makes sure it is rendered.
fn scroll_to_current_page(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let target = {
        let cache_ref = cache.borrow();
        if cache_ref.layout.is_empty() {
            return;
        }
        let index = state.borrow().current_page();
        let (_, canvas_height) = canvas_size(window);
        let max_scroll = (cache_ref.layout.total_height() - canvas_height).max(0.0);
        (cache_ref.layout.offset_of(index) - PAGE_SPACING).clamp(0.0, max_scroll)
    };
    window.set_scroll_y(-target as f32);
    // The scrolled callback fires on the property change, but not when the
    // value is already equal — render explicitly to cover that case.
    render_visible(window, state, cache);
}


// ───────────────────────────── Links ─────────────────────────────

/// The page and point (the page's stored display space — where links and
/// annotations live) under viewport point `(x, y)`, only when the pointer
/// is actually **on** a page. (Selection clamps to the page edge so a drag
/// may wander; hovering must not, or the grey gutter beside a link at the
/// page's edge would count as that link.)
fn page_point_inside(
    window: &AppWindow,
    state: &AppState,
    cache: &ViewCache,
    x: f64,
    y: f64,
) -> Option<(usize, (f64, f64))> {
    let document = state.document()?;
    if cache.layout.is_empty() {
        return None;
    }
    let (canvas_width, _) = canvas_size(window);
    let offset = cache.content_offset(canvas_width);
    let position = cache.layout.page_at_point(x - offset, y);
    let original = state.original_page(position);
    let page_size = document.page_size(original).ok()?;
    let rotation = state.page_rotation(original);
    let placement = cache.layout.placement(position);
    let (view_width, view_height) = rotation.apply_to_size(page_size);
    let view_point = (
        (x - offset - placement.x) / cache.scale,
        (y - placement.y) / cache.scale,
    );
    if view_point.0 < 0.0 || view_point.1 < 0.0 || view_point.0 > view_width || view_point.1 > view_height {
        return None;
    }
    Some((original, rotation.unapply_to_point(view_point, page_size)))
}

/// The link under viewport point `(x, y)`, if any.
fn hovered_link_at(
    window: &AppWindow,
    state: &AppState,
    cache: &ViewCache,
    x: f64,
    y: f64,
) -> Option<HoveredLink> {
    let (page, point) = page_point_inside(window, state, cache, x, y)?;
    let link = state.link_at(page, point)?;
    Some(HoveredLink { page, link })
}

/// The outline drawn over a hovered link, in content coordinates.
fn link_hover_rect(state: &AppState, cache: &ViewCache, hovered: &HoveredLink) -> Option<SelectionRect> {
    let page_size = state.document()?.page_size(hovered.page).ok()?;
    let position = state.order_position(hovered.page)?;
    let rect = state
        .page_rotation(hovered.page)
        .apply_to_rect(hovered.link.rect, page_size);
    let placement = cache.layout.placement(position);
    Some(SelectionRect {
        x: (placement.x + rect.x * cache.scale) as f32,
        y: (placement.y + rect.y * cache.scale) as f32,
        width: (rect.width * cache.scale) as f32,
        height: (rect.height * cache.scale) as f32,
    })
}

/// Records what the pointer rests on. A *change* — onto another link, or
/// off one — cancels the preview of the old one, outlines the new one and
/// starts the timer that turns resting into a preview. Called on every
/// pointer move, so the unchanged case returns at once.
fn set_hovered_link(
    window: &AppWindow,
    state: &SharedAppState,
    cache: &SharedViewCache,
    hovered: Option<HoveredLink>,
) {
    if cache.borrow().link_hover == hovered {
        return;
    }
    hide_link_preview(window, cache);
    let rects: Vec<SelectionRect> = hovered
        .as_ref()
        .and_then(|hovered| link_hover_rect(&state.borrow(), &cache.borrow(), hovered))
        .into_iter()
        .collect();
    let resting = hovered.is_some();
    cache.borrow_mut().link_hover = hovered;
    window.set_link_hover_rects(ModelRc::from(Rc::new(VecModel::from(rects))));
    if !resting {
        return;
    }
    // Weak cache reference in the timer's closure: the cache owns the timer.
    let weak = window.as_weak();
    let state = state.clone();
    let cache_weak = Rc::downgrade(cache);
    cache.borrow().link_preview_timer.start(TimerMode::SingleShot, LINK_PREVIEW_DELAY, move || {
        let (Some(window), Some(cache)) = (weak.upgrade(), cache_weak.upgrade()) else {
            return;
        };
        show_link_preview(&window, &state, &cache);
    });
}

/// Cancels a preview: stops the timer, forgets any render in flight (its
/// outcome will carry an old serial and be dropped) and hides the box.
fn hide_link_preview(window: &AppWindow, cache: &SharedViewCache) {
    {
        let mut cache_ref = cache.borrow_mut();
        cache_ref.link_preview_timer.stop();
        cache_ref.link_preview_serial += 1;
        cache_ref.link_preview_pending = None;
        cache_ref.worker.retain(RenderTarget::Preview, |_| false);
    }
    window.set_link_preview_visible(false);
}

/// Ends all hovering: no link rested on, no preview, no outline, ordinary
/// cursor. Cheap when there was nothing — it runs on every scroll event.
fn clear_link_hover(window: &AppWindow, cache: &SharedViewCache) {
    let active = {
        let cache_ref = cache.borrow();
        cache_ref.link_hover.is_some() || cache_ref.link_preview_pending.is_some()
    } || window.get_link_preview_visible();
    if !active {
        return;
    }
    hide_link_preview(window, cache);
    cache.borrow_mut().link_hover = None;
    window.set_link_hover_rects(ModelRc::default());
    if window.get_hover_kind() == 3 {
        window.set_hover_kind(0);
    }
}

/// The pointer rested on a link long enough: show where it leads. A web
/// link shows its address (what a browser's status bar would); an internal
/// one asks the render thread for a picture of the destination — or, if it
/// has rendered that very area before, shows it at once.
fn show_link_preview(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let (Some(hovered), (x, y)) = ({
        let cache_ref = cache.borrow();
        (cache_ref.link_hover.clone(), cache_ref.link_hover_at)
    }) else {
        return;
    };
    window.set_link_preview_x(x as f32);
    window.set_link_preview_y(y as f32);

    let (page, view) = match &hovered.link.target {
        pdf_core::LinkTarget::Uri(uri) => {
            window.set_link_preview_caption(uri.as_str().into());
            window.set_link_preview_has_image(false);
            window.set_link_preview_visible(true);
            return;
        }
        pdf_core::LinkTarget::Page { page, view } => (*page, *view),
        pdf_core::LinkTarget::Unresolved(name) => {
            // Say why there is nothing to preview, or the feature looks
            // broken on every document whose glossary was never printed.
            window.set_link_preview_caption(
                texts(window).invoke_link_nowhere(name.into()),
            );
            window.set_link_preview_has_image(false);
            window.set_link_preview_visible(true);
            return;
        }
        pdf_core::LinkTarget::Other => return,
    };

    let state_ref = state.borrow();
    let (Some(document), Some(position)) = (state_ref.document(), state_ref.order_position(page)) else {
        return; // leads to a page that was deleted
    };
    let Ok(page_size) = document.page_size(page) else { return };
    let rotation = state_ref.page_rotation(page);
    let mut cache_ref = cache.borrow_mut();
    let geometry = crate::links::preview_geometry(page_size, rotation, view, cache_ref.scale);
    let caption: String = texts(window).invoke_page(position as i32 + 1).into();
    let pixel_ratio = f64::from(window.window().scale_factor());
    let key: PreviewKey = (
        page,
        (geometry.region.x * 10.0).round() as i32,
        (geometry.region.y * 10.0).round() as i32,
        (geometry.scale * pixel_ratio * 100.0).round() as i32,
        rotation,
    );

    if let Some(image) = cache_ref.link_previews.get(&key).cloned() {
        display_link_preview(window, image, &caption);
        return;
    }
    cache_ref.link_preview_pending = Some((key, caption));
    let generation = cache_ref.link_preview_serial;
    cache_ref.worker.request(RenderRequest {
        target: RenderTarget::Preview,
        generation,
        slot: 0,
        page,
        scale: geometry.scale * pixel_ratio,
        rotation,
        region: Some(geometry.region),
    });
}

fn display_link_preview(window: &AppWindow, image: Image, caption: &str) {
    // Rasterized for this screen: one pixel each.
    let (size, pixel_ratio) = (image.size(), window.window().scale_factor());
    window.set_link_preview_image(image);
    window.set_link_preview_width(size.width as f32 / pixel_ratio);
    window.set_link_preview_height(size.height as f32 / pixel_ratio);
    window.set_link_preview_caption(caption.into());
    window.set_link_preview_has_image(true);
    window.set_link_preview_visible(true);
}

/// A preview came back from the render thread. Shown only if it is still
/// the one wanted — the pointer may have moved on while it rendered.
fn deliver_link_preview(
    window: &AppWindow,
    cache: &mut ViewCache,
    generation: u64,
    result: Result<Picture, pdf_core::PdfError>,
) {
    if generation != cache.link_preview_serial {
        return;
    }
    let Some((key, caption)) = cache.link_preview_pending.take() else {
        return;
    };
    // A failed preview is not worth a status message: the link still works.
    let Ok(page) = result else { return };
    let image = Image::from_rgba8(page);
    if cache.link_previews.len() >= MAX_CACHED_PREVIEWS {
        cache.link_previews.clear();
    }
    cache.link_previews.insert(key, image.clone());
    display_link_preview(window, image, &caption);
}

/// A click at viewport point `(x, y)`: follows the link there, if any.
/// Returns whether there was one (the click is then used up).
fn follow_link_at(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, x: f64, y: f64) -> bool {
    let hovered = hovered_link_at(window, &state.borrow(), &cache.borrow(), x, y);
    let Some(hovered) = hovered else { return false };
    clear_link_hover(window, cache);
    follow_link(window, state, cache, &hovered.link);
    true
}

fn follow_link(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, link: &pdf_core::PdfLink) {
    match &link.target {
        pdf_core::LinkTarget::Page { page, view } => {
            jump_to_link_destination(window, state, cache, *page, *view);
        }
        pdf_core::LinkTarget::Uri(uri) => match crate::links::openable_uri(uri) {
            Ok(uri) => {
                let desktop = cache.borrow().desktop.clone();
                match desktop.open_external(ExternalTarget::Uri(uri.to_owned())) {
                    Ok(()) => window.notify(texts(window).invoke_link_opening(uri.into())),
                    Err(error) => {
                        eprintln!("could not open {uri}: {error}");
                        window.notify_error(texts(window).invoke_link_not_opened(uri.into()));
                    }
                }
            }
            Err((problem, scheme)) => {
                window.notify(texts(window).invoke_link_problem(problem, scheme.into()));
            }
        },
        pdf_core::LinkTarget::Unresolved(name) => window.notify(texts(window).invoke_link_nowhere(name.into())),
        pdf_core::LinkTarget::Other => {
            window.notify(texts(window).invoke_link_unsupported());
        }
    }
}

/// Scrolls to a link's destination, remembering where it came from so Back
/// can return.
fn jump_to_link_destination(
    window: &AppWindow,
    state: &SharedAppState,
    cache: &SharedViewCache,
    page: usize,
    view: pdf_core::LinkView,
) {
    let target = {
        let state_ref = state.borrow();
        let cache_ref = cache.borrow();
        let (Some(document), Some(position)) = (state_ref.document(), state_ref.order_position(page)) else {
            drop(cache_ref);
            drop(state_ref);
            window.notify(texts(window).invoke_link_page_deleted());
            return;
        };
        let Ok(page_size) = document.page_size(page) else { return };
        let offset = crate::links::jump_offset(page_size, state_ref.page_rotation(page), view);
        let top = cache_ref.layout.placement(position).y;
        let target = if offset > 0.0 {
            // A point on the page: leave room above it.
            top + offset * cache_ref.scale - LINK_JUMP_MARGIN
        } else {
            top - PAGE_SPACING
        };
        (position, target)
    };

    if let Some(here) = view_anchor(window, state, cache) {
        if let Some(from) = state.borrow().order_position(here.page) {
            window.invoke_offer_back(from as i32 + 1);
        }
        let mut cache_ref = cache.borrow_mut();
        cache_ref.link_back.push(here);
        if cache_ref.link_back.len() > MAX_LINK_HISTORY {
            cache_ref.link_back.remove(0);
        }
        // A new jump abandons whatever Forward would have led to.
        cache_ref.link_forward.clear();
    }
    state.borrow_mut().set_current_page(target.0);
    scroll_view_to(window, state, cache, target.1);
    refresh_link_history(window, cache);
}

/// Where the view is, as a place that survives a zoom or a relayout.
fn view_anchor(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) -> Option<ViewAnchor> {
    let cache_ref = cache.borrow();
    if cache_ref.layout.is_empty() {
        return None;
    }
    let scroll_top = -f64::from(window.get_scroll_y());
    let position = cache_ref.layout.page_at(scroll_top);
    let placement = cache_ref.layout.placement(position);
    Some(ViewAnchor {
        page: state.borrow().original_page(position),
        offset: (scroll_top - placement.y) / cache_ref.scale,
    })
}

/// Puts the view back at `anchor`; `false` when its page is gone.
fn restore_view_anchor(
    window: &AppWindow,
    state: &SharedAppState,
    cache: &SharedViewCache,
    anchor: ViewAnchor,
) -> bool {
    let Some(position) = state.borrow().order_position(anchor.page) else {
        return false;
    };
    let target = {
        let cache_ref = cache.borrow();
        if cache_ref.layout.is_empty() {
            return false;
        }
        cache_ref.layout.placement(position).y + anchor.offset * cache_ref.scale
    };
    scroll_view_to(window, state, cache, target);
    true
}

/// Scrolls so `target` (pixels from the top of the content) is at the top
/// of the viewport, kept inside the document, and brings the indicator and
/// the rendered pages up to date.
fn scroll_view_to(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, target: f64) {
    let target = {
        let cache_ref = cache.borrow();
        let (_, canvas_height) = canvas_size(window);
        target.clamp(0.0, (cache_ref.layout.total_height() - canvas_height).max(0.0))
    };
    window.set_scroll_y(-target as f32);
    // The scrolled callback fires only when the value changed; render and
    // sync explicitly to cover the case where it did not.
    render_visible(window, state, cache);
    update_current_page_indicator(window, state, cache);
}

/// Alt+Left / Alt+Right: the previous / next place in the link history.
fn step_link_history(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, forward: bool) {
    window.invoke_offer_back(0);
    loop {
        let entry = {
            let mut cache_ref = cache.borrow_mut();
            if forward {
                cache_ref.link_forward.pop()
            } else {
                cache_ref.link_back.pop()
            }
        };
        let Some(entry) = entry else { break };
        // Remember where we are for the way back (or forth) again.
        let here = view_anchor(window, state, cache);
        if restore_view_anchor(window, state, cache, entry) {
            if let Some(here) = here {
                let mut cache_ref = cache.borrow_mut();
                let other = if forward { &mut cache_ref.link_back } else { &mut cache_ref.link_forward };
                other.push(here);
            }
            break;
        }
        // That place no longer exists (its page was deleted): try the one before.
    }
    refresh_link_history(window, cache);
}

fn refresh_link_history(window: &AppWindow, cache: &SharedViewCache) {
    let cache_ref = cache.borrow();
    window.set_can_go_back(!cache_ref.link_back.is_empty());
    window.set_can_go_forward(!cache_ref.link_forward.is_empty());
}

fn wire_links(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    // The pointer left the page area.
    let weak = window.as_weak();
    let cache_left = cache.clone();
    window.on_canvas_hover_left(move || {
        if let Some(window) = weak.upgrade() {
            clear_link_hover(&window, &cache_left);
        }
    });

    for forward in [false, true] {
        let weak = window.as_weak();
        let state = state.clone();
        let cache = cache.clone();
        let step = move || {
            if let Some(window) = weak.upgrade() {
                step_link_history(&window, &state, &cache, forward);
            }
        };
        if forward {
            window.on_go_forward_requested(step);
        } else {
            window.on_go_back_requested(step);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdf_core::{MarkupKind, PageRect};

    fn keys(pages: &[usize]) -> Vec<SlotKey> {
        pages.iter().map(|&page| (page, Rotation::R0)).collect()
    }

    fn set(slots: &[usize]) -> HashSet<usize> {
        slots.iter().copied().collect()
    }

    #[test]
    fn the_page_field_takes_only_pages_of_the_document() {
        assert_eq!(typed_page(" 12 ", 40), Some(11));
        assert_eq!(typed_page("1", 40), Some(0));
        assert_eq!(typed_page("40", 40), Some(39));
        for wrong in ["", "0", "41", "-1", "1.5", "two"] {
            assert_eq!(typed_page(wrong, 40), None, "{wrong}");
        }
    }

    #[test]
    fn file_sizes_are_readable() {
        assert_eq!(file_size(512), "0.5 kB");
        assert_eq!(file_size(12_040), "12.0 kB");
        assert_eq!(file_size(20_500_000), "20.5 MB");
    }

    #[test]
    fn the_bounds_hold_every_rectangle() {
        let rect = |x, y, width, height| SelectionRect { x, y, width, height };
        assert_eq!(bounds_of(&[]), SelectionRect::default());
        assert_eq!(
            bounds_of(&[rect(10.0, 20.0, 30.0, 5.0), rect(5.0, 30.0, 10.0, 8.0)]),
            rect(5.0, 20.0, 35.0, 18.0),
        );
    }

    #[test]
    fn a_relayout_keeps_each_page_its_picture_wherever_it_lands() {
        let mut tracker = RenderTracker::default();
        let mut rendered = HashSet::new();
        assert!(tracker.relayout(keys(&[0, 1, 2, 3]), 1.0, &mut rendered).iter().all(Option::is_none));
        rendered = set(&[0, 1, 3]);

        // Same pages, same scale (an edit that only moved overlays): the
        // rendered slots stay rendered — nothing to rasterize again.
        let generation = tracker.generation;
        assert_eq!(
            tracker.relayout(keys(&[0, 1, 2, 3]), 1.0, &mut rendered),
            [Some(0), Some(1), None, Some(3)]
        );
        assert_eq!(rendered, set(&[0, 1, 3]));
        assert!(tracker.stale.is_empty());
        assert!(tracker.generation > generation, "older outcomes must be told apart");

        // Page 1 deleted: page 3 slides from slot 3 to slot 2 and brings its
        // picture along, still rendered — the pages after a deletion are
        // not rasterized again.
        assert_eq!(tracker.relayout(keys(&[0, 2, 3]), 1.0, &mut rendered), [Some(0), None, Some(3)]);
        assert_eq!(rendered, set(&[0, 2]));

        // Reordered (page 3 dragged to the front): same story.
        assert_eq!(tracker.relayout(keys(&[3, 0, 2]), 1.0, &mut rendered), [Some(2), Some(0), None]);
        assert_eq!(rendered, set(&[0, 1]));

        // Zoom: the pictures stay on screen, but only as stand-ins.
        assert_eq!(tracker.relayout(keys(&[3, 0, 2]), 2.0, &mut rendered), [Some(0), Some(1), None]);
        assert!(rendered.is_empty());
        assert_eq!(tracker.stale, set(&[0, 1]));
        // A stand-in survives further edits too, still as a stand-in.
        assert_eq!(tracker.relayout(keys(&[0, 2]), 2.0, &mut rendered), [Some(1), None]);
        assert_eq!(tracker.stale, set(&[0]));

        // A rotated page is a different picture.
        let turned = vec![(0, Rotation::R90), (2, Rotation::R0)];
        assert_eq!(tracker.relayout(turned, 2.0, &mut rendered), [None, None]);

        // A new document carries nothing over.
        rendered = set(&[0, 1]);
        tracker.reset(&mut rendered);
        assert!(rendered.is_empty() && tracker.stale.is_empty() && tracker.keys.is_empty());
    }

    #[test]
    fn a_plan_asks_once_nearest_first_and_evicts_what_scrolled_away() {
        let mut tracker = RenderTracker::default();
        let mut rendered = HashSet::new();
        tracker.relayout(keys(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]), 1.0, &mut rendered);

        // Viewing slots 4..6 with a margin of two: the middle first.
        let (wanted, evicted) = tracker.plan(&mut rendered, &(4..6), &(2..8));
        assert_eq!(wanted, [5, 4, 6, 3, 7, 2]);
        assert!(evicted.is_empty());
        // Asking again while they are pending requests nothing twice.
        assert!(tracker.plan(&mut rendered, &(4..6), &(2..8)).0.is_empty());

        // Two arrive; one of an older layout and one never asked for do not.
        let generation = tracker.generation;
        assert!(tracker.accept(generation, 5, 1.0));
        assert!(tracker.accept(generation, 4, 1.0));
        assert!(!tracker.accept(generation, 5, 1.0), "an outcome is accepted once");
        assert!(!tracker.accept(generation - 1, 6, 1.0));
        assert!(!tracker.accept(generation, 9, 1.0));
        rendered = set(&[5, 4]);
        tracker.stale = set(&[2]);

        // Scrolling down to 7..9: 4 (rendered) and 2 (stale) leave the kept
        // range and are blanked; 5 stays; pending 3 is forgotten, so a late
        // outcome for it is refused.
        let (wanted, mut evicted) = tracker.plan(&mut rendered, &(7..9), &(5..10));
        evicted.sort_unstable();
        assert_eq!(evicted, [2, 4]);
        assert_eq!(wanted, [8, 9]);
        assert_eq!(rendered, set(&[5]));
        assert!(tracker.stale.is_empty());
        assert!(!tracker.accept(generation, 3, 1.0));
        assert!(tracker.accept(generation, 6, 1.0), "still wanted: it stayed in range");
    }

    #[test]
    fn another_resolution_asks_again_and_refuses_what_was_asked_before() {
        let mut tracker = RenderTracker::default();
        let mut rendered = HashSet::new();
        tracker.relayout(keys(&[0, 1]), 1.0, &mut rendered);
        let generation = tracker.generation;
        // Reading the first page.
        let first = HashMap::from([(0, 4.0), (1, 2.0)]);
        tracker.adjust(&mut rendered, &first);
        assert_eq!(tracker.plan(&mut rendered, &(0..1), &(0..2)).0, [0, 1]);
        assert!(tracker.accept(generation, 0, 4.0));
        rendered.insert(0);

        // Now the second, whose smaller picture has not arrived yet.
        let second = HashMap::from([(0, 2.0), (1, 4.0)]);
        tracker.adjust(&mut rendered, &second);
        assert_eq!(tracker.stale, set(&[0]), "still on screen, as a stand-in");
        assert_eq!(tracker.plan(&mut rendered, &(1..2), &(0..2)).0, [1, 0]);
        assert!(!tracker.accept(generation, 1, 2.0), "asked before, at another scale");
        assert!(tracker.accept(generation, 1, 4.0));
        rendered.insert(1);

        // Nothing to do while nothing changes, not even after an edit that
        // moves the pages.
        tracker.adjust(&mut rendered, &second);
        assert!(tracker.stale.contains(&0) && rendered.contains(&1));
        tracker.relayout(keys(&[1]), 1.0, &mut rendered);
        tracker.adjust(&mut rendered, &HashMap::from([(0, 4.0)]));
        assert_eq!(rendered, set(&[0]));
    }

    #[test]
    fn a_letter_goes_to_the_next_menu_row_that_starts_with_it() {
        let titles = ["Save", "", "Export", "Print…", "Save As…"].map(str::to_owned);
        assert_eq!(next_with_letter(&titles, -1, "s"), 0);
        assert_eq!(next_with_letter(&titles, 0, "S"), 4);
        assert_eq!(next_with_letter(&titles, 4, "s"), 0, "round to the start");
        assert_eq!(next_with_letter(&titles, 3, "p"), 3, "the only one");
        assert_eq!(next_with_letter(&titles, 0, "z"), -1);
        assert_eq!(next_with_letter(&titles, 0, " "), -1);
        assert_eq!(next_with_letter(&[], -1, "s"), -1);
    }

    #[test]
    fn a_line_markup_paints_a_thin_strip_where_its_kind_belongs() {
        let line = PageRect { x: 10.0, y: 20.0, width: 80.0, height: 12.0 };

        // A highlight covers the whole fragment.
        assert_eq!(markup_overlay_rect(MarkupKind::Highlight, line), line);

        let under = markup_overlay_rect(MarkupKind::Underline, line);
        let strike = markup_overlay_rect(MarkupKind::StrikeOut, line);
        for strip in [under, strike] {
            assert_eq!((strip.x, strip.width), (line.x, line.width));
            assert!((strip.height - 12.0 * MARKUP_LINE_THICKNESS).abs() < 1e-9);
        }
        // Underline sits on the bottom edge, strike-through on the middle.
        assert!((under.y + under.height - 32.0).abs() < 1e-9);
        assert!((strike.y + strike.height / 2.0 - 26.0).abs() < 1e-9);

        // Tiny text still gets a visible line, never taller than the text.
        let tiny = PageRect { height: 2.0, ..line };
        assert_eq!(markup_overlay_rect(MarkupKind::Underline, tiny).height, MARKUP_LINE_MIN_THICKNESS);
        let hairline = PageRect { height: 0.5, ..line };
        assert_eq!(markup_overlay_rect(MarkupKind::Underline, hairline).height, 0.5);
    }

    /// A window without a screen, for tests that press what the user would.
    /// Slint keeps the platform per thread, and each test has its own.
    struct Headless(Rc<slint::platform::software_renderer::MinimalSoftwareWindow>);

    impl slint::platform::Platform for Headless {
        fn create_window_adapter(
            &self,
        ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
            Ok(self.0.clone())
        }
    }

    /// The whole interface with `document` of the corpus open.
    fn open_headless(document: &str) -> (AppWindow, SharedAppState) {
        let (window, state, _) = open_with_cache(document);
        (window, state)
    }

    fn open_with_cache(document: &str) -> (AppWindow, SharedAppState, SharedViewCache) {
        let desktop = Rc::new(crate::desktop::ScriptedDesktop::new());
        open_with_desktop(document, desktop)
    }

    fn open_with_desktop(
        document: &str,
        desktop: Rc<crate::desktop::ScriptedDesktop>,
    ) -> (AppWindow, SharedAppState, SharedViewCache) {
        let adapter = slint::platform::software_renderer::MinimalSoftwareWindow::new(
            slint::platform::software_renderer::RepaintBufferType::NewBuffer,
        );
        slint::platform::set_platform(Box::new(Headless(adapter))).unwrap();
        let window = AppWindow::new().unwrap();
        // Not the language of the computer that runs the tests.
        slint::select_bundled_translation("en").unwrap();
        window.window().set_size(slint::PhysicalSize::new(1200, 900));
        let state = SharedAppState::new(
            AppState::new(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
            )
            .into(),
        );
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus")
            .join(document);
        let cache = wire_all(&window, state.clone(), Some(path), desktop);
        (window, state, cache)
    }

    #[test]
    fn the_page_counter_follows_the_pages_of_the_pending_view() {
        let (window, state) = open_headless("three-pages.pdf");
        let shown = |window: &AppWindow| (window.get_current_page(), window.get_page_count());
        assert_eq!(shown(&window), (1, 3));

        window.invoke_thumbnail_delete_requested(0);
        assert_eq!(shown(&window), (1, 2), "deleted");
        window.invoke_undo_requested();
        assert_eq!(shown(&window), (1, 3), "undone");
        window.invoke_redo_requested();
        assert_eq!(shown(&window), (1, 2), "redone");
        window.invoke_reset_pages_requested();
        // The page in view stays in view, and is the second one again.
        assert_eq!(shown(&window), (2, 3), "reset");

        // Several at once, from the organizer.
        window.invoke_organizer_toggle_requested();
        state.borrow_mut().organizer_click(0, false, false);
        state.borrow_mut().organizer_click(1, true, false);
        window.invoke_organizer_delete_requested();
        assert_eq!(shown(&window), (1, 1), "deleted in the organizer");
        window.invoke_undo_requested();
        assert_eq!(window.get_page_count(), 3, "undone in the organizer");
    }

    #[test]
    fn undo_on_a_notice_is_only_about_what_it_says() {
        let (window, _state) = open_headless("three-pages.pdf");
        window.invoke_thumbnail_delete_requested(0);
        assert_eq!(window.get_notice(), "1 page deleted");
        window.invoke_undo_requested();
        assert_eq!(window.get_page_count(), 3);
        assert_ne!(window.get_notice(), "1 page deleted");

        window.invoke_organizer_toggle_requested();
        window.invoke_organizer_select_all_requested();
        window.invoke_organizer_delete_requested();
        assert_eq!(window.get_page_count(), 3, "never all of them");
        assert_eq!(window.get_notice(), "A document must keep at least one page.");
    }

    #[test]
    fn pages_are_selected_and_moved_without_the_mouse() {
        let (window, state) = open_headless("three-pages.pdf");
        window.invoke_organizer_toggle_requested();
        window.invoke_grid_toggle();
        assert_eq!(window.get_organizer_selection_count(), 1);
        window.invoke_organizer_move_to_requested(3);
        assert_eq!(state.borrow().page_order(), [1, 2, 0]);
        assert_eq!(window.get_grid_first_selected(), 3);
        window.invoke_grid_step(4, false);
        window.invoke_grid_step(5, true);
        assert_eq!(window.get_organizer_selection_count(), 3);
        // A context menu on a selected page keeps the selection; on another
        // it takes that one alone.
        window.invoke_grid_context(1);
        assert_eq!(window.get_organizer_selection_count(), 3);
        window.invoke_organizer_clear_requested();
        window.invoke_grid_context(1);
        assert_eq!(window.get_grid_first_selected(), 2);
    }

    #[test]
    fn a_percentage_asked_for_is_the_one_shown() {
        let (window, _state) = open_headless("text.pdf");
        for percent in [50, 75, 100, 125, 150, 200, 400, 600] {
            window.invoke_zoom_to_requested(percent);
            assert_eq!(window.get_zoom_percent(), percent);
        }
        // A point is 96/72 pixels at 100 %, give or take the whole pixel.
        window.invoke_zoom_to_requested(100);
        let slot = window.get_page_slots().row_data(0).unwrap();
        let points = crate::app::Document::open(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/text.pdf"),
        )
        .unwrap()
        .page_size(0)
        .unwrap();
        assert!((f64::from(slot.width) - points.0 * 96.0 / 72.0).abs() <= 1.0);
    }

    #[test]
    fn a_change_of_zoom_stays_on_the_page() {
        let (window, _state) = open_headless("three-pages.pdf");
        window.invoke_zoom_to_requested(200);
        window.invoke_page_entered("2".into());
        assert_eq!(window.get_current_page(), 2);
        for percent in [600, 300, 400] {
            window.invoke_zoom_to_requested(percent);
            assert_eq!(window.get_current_page(), 2, "at {percent} %");
        }
        window.invoke_fit_page_requested();
        assert_eq!(window.get_current_page(), 2);
    }

    #[test]
    fn a_screen_of_another_scale_lays_the_pages_out_again() {
        let (window, _state) = open_headless("text.pdf");
        window.show().unwrap();
        window.invoke_zoom_in_requested();
        let off_pixel = |window: &AppWindow, pixel_ratio: f32| {
            window.get_page_slots().iter().any(|slot| {
                let side = slot.height * pixel_ratio;
                (side - side.round()).abs() > 0.01
            })
        };
        slint::platform::update_timers_and_animations();
        assert!(!off_pixel(&window, 1.0));
        window
            .window()
            .dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: 1.23 });
        slint::platform::update_timers_and_animations();
        assert!(off_pixel(&window, 1.0));
        assert!(!off_pixel(&window, 1.23));
    }

    fn type_text(window: &AppWindow, text: &str) {
        for character in text.chars() {
            let text = slint::SharedString::from(character);
            window.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.clone() });
            window.window().dispatch_event(slint::platform::WindowEvent::KeyReleased { text });
        }
        slint::platform::update_timers_and_animations();
    }

    /// Selects `text` on the first page and asks to change it to `new`.
    fn ask_to_replace(window: &AppWindow, state: &super::SharedAppState, text: &str, new: &str) {
        let place = {
            let state = state.borrow();
            state.document().unwrap().find_text(0, text, Default::default()).unwrap()[0]
        };
        let middle = place.y + place.height / 2.0;
        state
            .borrow_mut()
            .update_selection(0, (place.x + 0.5, middle), (place.x + place.width - 0.5, middle))
            .unwrap();
        window.invoke_edit_text_requested();
        assert_eq!(window.get_edit_text_original().trim(), text);
        window.set_edit_text_replacement(new.into());
        window.invoke_edit_text_submitted();
    }

    /// The first page as it is on screen, and as the saved copy has it.
    fn on_screen_and_saved(state: &super::SharedAppState, name: &str) -> (Vec<u8>, Vec<u8>) {
        use pdf_core::PdfDocument;
        let state = state.borrow();
        let shown = state.document().unwrap().render_page(0, 1.5, Rotation::R0).unwrap().pixels;
        let target = std::env::temp_dir().join(format!("openpdfreader-shown-{}-{name}.pdf", std::process::id()));
        super::Output::of(&state).unwrap().save(&target).unwrap();
        let saved = pdf_render::PopplerDocument::open(&target).unwrap().render_page(0, 1.5, Rotation::R0).unwrap();
        std::fs::remove_file(target).unwrap();
        (shown, saved.pixels)
    }

    #[test]
    fn a_text_edit_is_on_screen_as_it_will_be_saved_and_can_be_undone() {
        for file in ["typeset_pdftex.pdf", "typeset_luatex.pdf", "typeset_xetex.pdf", "typeset_libreoffice.pdf"] {
            // A thread can only have one window system.
            std::thread::spawn(move || edits_twice_and_undoes(file)).join().unwrap();
        }
    }

    fn edits_twice_and_undoes(file: &str) {
        let (window, state) = open_headless(file);
        let (original, _) = on_screen_and_saved(&state, file);

        ask_to_replace(&window, &state, "Hola mundo", "Adiós mundo");
        assert_eq!(window.get_edit_text_error(), "");
        assert!(!window.get_edit_text_prompt(), "{file}");
        let (once, saved) = on_screen_and_saved(&state, file);
        assert!(once != original && once == saved, "{file}");

        // The same line again: what is selected now is the new text.
        ask_to_replace(&window, &state, "Adiós mundo", "Hola a todos");
        let (twice, saved) = on_screen_and_saved(&state, file);
        assert!(twice != once && twice == saved, "{file}");
        let line = "Hola a todos, me gusta mucho el clima hoy";
        let found = |text: &str| {
            state.borrow().document().unwrap().find_text(0, text, Default::default()).unwrap().len()
        };
        assert_eq!(found(line), 1, "{file}");

        window.invoke_undo_requested();
        assert!(on_screen_and_saved(&state, file).0 == once, "{file}");
        window.invoke_undo_requested();
        assert!(on_screen_and_saved(&state, file).0 == original, "{file}");
        assert!(!state.borrow().has_unsaved_edits());
        window.invoke_redo_requested();
        window.invoke_redo_requested();
        assert!(on_screen_and_saved(&state, file).0 == twice, "{file}");
    }

    #[test]
    fn marks_that_are_not_saved_follow_the_line_that_moves() {
        let (window, state) = open_headless("typeset_pdftex.pdf");
        let place = |text: &str| {
            state.borrow().document().unwrap().find_text(0, text, Default::default()).unwrap()[0]
        };
        let before = place("clima");
        let middle = before.y + before.height / 2.0;
        state
            .borrow_mut()
            .update_selection(0, (before.x + 0.5, middle), (before.x + before.width - 0.5, middle))
            .unwrap();
        assert!(state.borrow_mut().mark_current_selection(MarkupKind::Highlight));
        let mark = || state.borrow().pending_markups()[0].rects[0];
        let gap = mark().x - before.x;

        ask_to_replace(&window, &state, "gusta", "gustaba");
        let after = place("clima");
        assert!(after.x > before.x + 5.0);
        assert!((mark().x - after.x - gap).abs() < 0.3, "{:?} {after:?}", mark());
        window.invoke_undo_requested();
        assert!((mark().x - before.x - gap).abs() < 0.01);
    }

    #[test]
    fn the_alignment_can_be_seen_on_the_page_before_choosing_it() {
        for file in ["aligned_pdftex.pdf", "aligned_libreoffice.pdf"] {
            // A thread can only have one window system.
            std::thread::spawn(move || tries_alignments(file)).join().unwrap();
        }
    }

    fn tries_alignments(file: &str) {
        let (window, state) = open_headless(file);
        let shown = || state.borrow().document().unwrap().render_page(0, 1.5, Rotation::R0).unwrap().pixels;
        let original = shown();
        let select = |text: &str| {
            let place = state.borrow().document().unwrap().find_text(0, text, Default::default()).unwrap()[0];
            let middle = place.y + place.height / 2.0;
            let (from, to) = ((place.x + 0.5, middle), (place.x + place.width - 0.5, middle));
            state.borrow_mut().update_selection(0, from, to).unwrap();
            window.invoke_edit_text_requested();
        };
        let end = || {
            let state = state.borrow();
            let place = state.document().unwrap().find_text(0, "en el centro", Default::default()).unwrap()[0];
            place.x + place.width
        };

        // The one it has is chosen already.
        select("título");
        assert_eq!(window.get_edit_text_alignment(), 1, "{file}");
        assert!(!window.get_edit_text_preview_off());
        window.set_edit_text_replacement("cartel nuevo".into());
        let before = end();
        let mut looks = Vec::new();
        for alignment in [0, 1, 2] {
            window.invoke_edit_text_alignment_selected(alignment);
            assert_eq!(window.get_edit_text_alignment(), alignment);
            looks.push((shown(), end() - before));
            // Nothing is made yet, nor would be saved.
            assert!(state.borrow().pending_text_edits().is_empty() && !state.borrow().has_unsaved_edits());
            assert!(!state.borrow().can_undo());
        }
        assert!((looks[1].1 - looks[0].1 / 2.0).abs() < 0.1 && looks[2].1.abs() < 0.1 && looks[0].1 > 10.0, "{file}");
        window.invoke_edit_text_cancelled();
        assert!(shown() == original && !window.get_edit_text_prompt(), "{file}");

        // What is made is what was seen.
        select("título");
        window.set_edit_text_replacement("cartel nuevo".into());
        window.invoke_edit_text_submitted();
        if window.get_edit_text_prompt() {
            // (In another font.)
            window.invoke_edit_text_submitted();
        }
        assert!(shown() == looks[1].0 && !state.borrow().has_trial_text_edit(), "{file}");
        assert_eq!(on_screen_and_saved(&state, file).1, looks[1].0, "{file}");
        window.invoke_undo_requested();
        assert!(shown() == original, "{file}");

        // Justified it does not fit: the way out is there.
        select("valles");
        assert_eq!(window.get_edit_text_alignment(), 3, "{file}");
        window.set_edit_text_replacement("valles y bosques lejanos".into());
        window.invoke_edit_text_submitted();
        assert!(window.get_edit_text_offer_left() && window.get_edit_text_error() != "", "{file}");
        window.invoke_edit_text_alignment_selected(0);
        assert!(!window.get_edit_text_offer_left() && window.get_edit_text_error() == "", "{file}");
        assert!(window.get_edit_text_margin_warning() && shown() != original, "{file}");
        window.invoke_edit_text_cancelled();
        assert!(shown() == original, "{file}");
    }

    #[test]
    fn what_a_text_edit_would_spoil_is_said_before_making_it() {
        let (window, state) = open_headless("typeset_pdftex.pdf");
        // Over the text of the next column.
        ask_to_replace(&window, &state, "columna izquierda", "columna de la parte izquierda");
        assert!(window.get_edit_text_prompt() && window.get_edit_text_overlap_warning());
        assert!(state.borrow().pending_text_edits().is_empty());
        window.invoke_edit_text_cancelled();
        assert!(!window.get_edit_text_overlap_warning());

        // Past the margin, and then the second time is a yes.
        let long = "Hola a todas las personas que han venido a pasar la tarde con sus familias";
        ask_to_replace(&window, &state, "Hola mundo", long);
        assert!(window.get_edit_text_margin_warning() && !window.get_edit_text_overlap_warning());
        assert!(state.borrow().pending_text_edits().is_empty());
        window.invoke_edit_text_submitted();
        assert_eq!(state.borrow().pending_text_edits().len(), 1);
        assert!(!window.get_edit_text_prompt() && !window.get_edit_text_margin_warning());
    }

    #[test]
    fn changing_the_replacement_takes_back_the_font_warning() {
        // Its font exists nowhere.
        let (window, state) = open_headless("system_font.pdf");
        window.show().unwrap();
        window.window().dispatch_event(slint::platform::WindowEvent::WindowActiveChanged(true));
        let (from, to) = ((0.0, 0.0), (1000.0, 1000.0));
        state.borrow_mut().update_selection(1, from, to).unwrap();
        window.invoke_edit_text_requested();
        slint::platform::update_timers_and_animations();
        assert!(window.get_edit_text_prompt());

        // The font lacks these letters: a warning first.
        window.set_edit_text_replacement("ver".into());
        slint::platform::update_timers_and_animations();
        window.invoke_edit_text_submitted();
        assert!(window.get_edit_text_fallback_warning());
        assert_eq!(window.get_edit_text_missing(), "v, e, r");
        assert!(!window.get_edit_text_font().is_empty());
        assert_eq!(state.borrow().pending_text_edits().len(), 0);

        // Another text is another question, which nobody has answered yet.
        type_text(&window, "s");
        assert_eq!(window.get_edit_text_replacement(), "sver");
        assert!(!window.get_edit_text_fallback_warning());
        window.invoke_edit_text_submitted();
        assert!(window.get_edit_text_fallback_warning());
        assert_eq!(state.borrow().pending_text_edits().len(), 0);

        // The same text, submitted twice, is a yes.
        window.invoke_edit_text_submitted();
        assert_eq!(state.borrow().pending_text_edits().len(), 1);
        assert!(!window.get_edit_text_prompt());
        window.hide().unwrap();
    }

    #[test]
    fn an_equivalent_font_is_said_but_needs_no_second_yes() {
        // Its font is Helvetica, with four letters.
        let (window, state) = open_headless("ligature.pdf");
        let ask = |new: &str| {
            state.borrow_mut().update_selection(0, (0.0, 0.0), (1000.0, 1000.0)).unwrap();
            window.invoke_edit_text_requested();
            window.set_edit_text_replacement(new.into());
        };
        // The preview says it first.
        ask("ver");
        window.invoke_edit_text_alignment_selected(0);
        assert!(window.get_edit_text_equal_font() && !window.get_edit_text_fallback_warning());
        assert_eq!((window.get_edit_text_missing(), window.get_edit_text_font()), ("v, e".into(), "Helvetica".into()));
        window.invoke_edit_text_submitted();
        assert_eq!(state.borrow().pending_text_edits().len(), 1);
        assert!(!window.get_edit_text_prompt() && !window.get_edit_text_equal_font());
        assert_eq!(window.get_notice(), "");
        window.invoke_undo_requested();

        // Without a preview, a notice says it when it is done.
        ask("ver");
        window.invoke_edit_text_submitted();
        assert_eq!(state.borrow().pending_text_edits().len(), 1);
        assert!(window.get_notice().contains("v, e") && window.get_notice().contains("Helvetica"));
    }

    #[test]
    fn the_replace_dialog_never_covers_a_title() {
        replace_dialog_is_clear_of("letters_classic.pdf", "mina", 0.0);
    }

    #[test]
    fn the_replace_dialog_never_covers_a_line_in_the_middle() {
        replace_dialog_is_clear_of("letters_classic.pdf", "lima", 0.0);
    }

    #[test]
    fn the_replace_dialog_never_covers_the_last_line_of_the_document() {
        replace_dialog_is_clear_of("aligned_pdftex.pdf", "grave", 10_000.0);
    }

    /// Scrolled `down`, in windows of several sizes.
    fn replace_dialog_is_clear_of(name: &str, word: &str, down: f32) {
        let page = 0;
        let (window, state, cache) = open_with_cache(name);
        window.show().unwrap();
        for (width, height) in [(900.0, 480.0), (900.0, 700.0), (1400.0, 900.0)] {
            let case = format!("{word}, {width}x{height}");
            window.window().set_size(slint::LogicalSize::new(width, height));
            slint::platform::update_timers_and_animations();
            window.invoke_canvas_resized();
            window.invoke_fit_width_requested();
            let least = window.get_canvas_height() - window.get_content_height();
            window.set_scroll_y((-down).max(least.min(0.0)));
            let rect = state.borrow().document().unwrap().find_text(page, word, Default::default()).unwrap()[0];
            let middle = rect.y + rect.height / 2.0;
            let (from, to) = ((rect.x + 0.5, middle), (rect.x + rect.width - 0.5, middle));
            state.borrow_mut().update_selection(page, from, to).unwrap();
            let before = (window.get_scroll_y(), window.get_page_lowered());

            // Where the line and the dialog are, from the top of the window.
            let check = |when: &str| {
                // The dialog is laid out when the window hears of something.
                for _ in 0..3 {
                    let position = slint::LogicalPosition::new(1.0, 1.0);
                    window.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
                    slint::platform::update_timers_and_animations();
                }
                let line = bounds_of(&selected_rects(&state, &cache));
                let top = window.get_pages_top() + window.get_page_lowered() + window.get_scroll_y() + line.y;
                let dialog = window.get_edit_text_height();
                assert!(dialog > 100.0, "{case}, {when}");
                let from = if window.get_edit_text_place() == 1 { 20.0 } else { height - 20.0 - dialog };
                let clear = top + line.height <= from || top >= from + dialog;
                assert!(clear, "{case}, {when}: {top} under {from}, {dialog} tall");
                assert!(top >= 76.0 && top + line.height <= height, "{case}, {when}: {top} out of sight");
            };
            window.invoke_edit_text_requested();
            check("open");
            window.set_edit_text_replacement(format!("{word}kg").into());
            window.invoke_edit_text_alignment_selected(0);
            assert!(state.borrow().has_trial_text_edit(), "{case}");
            check("previewed");
            window.invoke_edit_text_cancelled();
            assert_eq!((window.get_scroll_y(), window.get_page_lowered()), before, "{case}");
        }
        window.hide().unwrap();
    }

    #[test]
    fn closing_before_the_preview_leaves_nothing_behind() {
        let (window, state, cache) = open_with_cache("ligature.pdf");
        window.show().unwrap();
        state.borrow_mut().update_selection(0, (0.0, 0.0), (1000.0, 1000.0)).unwrap();
        window.invoke_edit_text_requested();
        // One on the page, and another one that waits.
        window.set_edit_text_replacement("ver".into());
        window.invoke_edit_text_alignment_selected(2);
        assert!(state.borrow().has_trial_text_edit());
        window.set_edit_text_replacement("sver".into());
        window.invoke_edit_text_changed();

        // The thread that draws has to end before the program does.
        let (state_left, cache_left) = (Rc::downgrade(&state), Rc::downgrade(&cache));
        window.hide().unwrap();
        drop((window, state, cache));
        assert!(state_left.upgrade().is_none() && cache_left.upgrade().is_none());
    }

    /// Fills in the protection dialog, saves a copy as it says, and returns
    /// what qpdf tells of that copy when given `password`.
    fn protected_copy(window: &AppWindow, name: &str, password: &str) -> String {
        let encryption = super::asked_encryption(window).unwrap();
        let target = std::env::temp_dir().join(format!("openpdfreader-protect-{}-{name}.pdf", std::process::id()));
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/text.pdf");
        pdf_write::save_encrypted(&source, &target, &Default::default(), &encryption).unwrap();
        let output = std::process::Command::new("qpdf")
            .arg("--show-encryption")
            .arg(format!("--password={password}"))
            .arg(&target)
            .output()
            .unwrap();
        std::fs::remove_file(target).unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr)
    }

    #[test]
    fn with_any_limit_the_permissions_password_is_the_owner_of_the_file() {
        let (window, _state) = open_headless("text.pdf");
        type Allow = fn(&AppWindow, bool);
        let limits: [(&str, Allow, &str); 5] = [
            ("print", |window, on| window.set_encrypt_allow_print(on), "print low resolution: not allowed"),
            ("copy", |window, on| window.set_encrypt_allow_copy(on), "extract for any purpose: not allowed"),
            ("modify", |window, on| window.set_encrypt_allow_modify(on), "modify other: not allowed"),
            ("annotate", |window, on| window.set_encrypt_allow_annotate(on), "modify annotations: not allowed"),
            ("forms", |window, on| {
                window.set_encrypt_allow_annotate(on);
                window.set_encrypt_allow_forms(on);
            }, "modify forms: not allowed"),
        ];
        // With a password to open, and without.
        for open in ["abrir", ""] {
            for (name, allow, limit) in limits {
                window.invoke_encrypt_requested();
                window.set_encrypt_open_password(open.into());
                window.set_encrypt_open_confirm(open.into());
                allow(&window, false);

                // Not without it, nor with the one that everybody has.
                assert!(super::asked_encryption(&window).is_err(), "{name}: no password");
                window.set_encrypt_owner_password("permisos".into());
                assert!(super::asked_encryption(&window).is_err(), "{name}: not repeated");
                window.set_encrypt_owner_password(open.into());
                window.set_encrypt_owner_confirm(open.into());
                assert!(super::asked_encryption(&window).is_err(), "{name}: the same one");

                window.set_encrypt_owner_password("permisos".into());
                window.set_encrypt_owner_confirm("permisos".into());
                let owner = protected_copy(&window, name, "permisos");
                assert!(owner.contains("Supplied password is owner password"), "{name}: {owner}");
                assert!(!owner.contains("Supplied password is user password"), "{name}: {owner}");
                assert!(owner.contains(limit), "{name}: {owner}");
                let user = protected_copy(&window, name, open);
                assert!(user.contains("Supplied password is user password"), "{name}: {user}");
                assert!(!user.contains("Supplied password is owner password"), "{name}: {user}");
                assert!(user.contains(limit), "{name}: {user}");
                let nobody = protected_copy(&window, name, "otra");
                assert!(!nobody.contains("Supplied password is"), "{name}: {nobody}");
            }
        }
    }

    /// A signature the engines have looked at.
    fn signature(
        signature_status: pdf_core::SignatureStatus,
        certificate_status: pdf_core::CertificateStatus,
        coverage: pdf_core::SignatureCoverage,
    ) -> pdf_core::SignatureField {
        pdf_core::SignatureField {
            field_name: None,
            signer_name: None,
            signed_at: None,
            signature_status,
            coverage,
            certificate_status,
            certificate: None,
        }
    }

    #[test]
    fn the_warning_about_a_signature_comes_first() {
        use pdf_core::{CertificateStatus as Cert, SignatureCoverage as Covers, SignatureStatus as Sig};
        let (window, _state) = open_headless("text.pdf");
        let says = |status, certificate, coverage| {
            crate::texts::signature_status(&super::texts(&window), &signature(status, certificate, coverage))
        };
        let whole = "The document has not changed since it was signed.";
        for (certificate, warning) in [
            (Cert::UntrustedIssuer, "Certificate not trusted."),
            (Cert::UnknownIssuer, "Certificate not trusted."),
            (Cert::Expired, "Certificate expired."),
            (Cert::NotVerified, "Certificate not checked."),
            (Cert::GenericError, "Certificate not checked."),
            (Cert::Unknown, "Certificate not checked."),
            (Cert::Trusted, "Certificate trusted, but not checked for revocation."),
        ] {
            assert_eq!(says(Sig::Valid, certificate, Covers::WholeFile), (format!("{warning} {whole}").into(), 1));
            for coverage in [Covers::Part, Covers::Unknown] {
                let (text, kind) = says(Sig::Valid, certificate, coverage);
                assert!(text.starts_with(warning) && !text.contains(whole) && kind == 1, "{text}");
            }
        }
        for coverage in [Covers::WholeFile, Covers::Part, Covers::Unknown] {
            let (text, kind) = says(Sig::Valid, Cert::Revoked, coverage);
            assert_eq!(text, "Certificate revoked. Don't rely on this signature without confirming it.");
            assert_eq!(kind, 2);
        }
        // Whatever the certificate, a signature that does not match says
        // nothing good of the document.
        for status in [
            Sig::Invalid, Sig::DigestMismatch, Sig::DecodingError, Sig::GenericError, Sig::NotFound,
            Sig::NotVerified, Sig::Unknown,
        ] {
            let (text, kind) = says(status, Cert::Trusted, Covers::WholeFile);
            assert!(!text.contains("has not changed") && kind != 0, "{text}");
        }
    }

    #[test]
    fn signed_files_say_what_was_really_checked() {
        // One window for each thread.
        let rows = |name: &'static str| -> Vec<(String, i32)> {
            let read = move || {
                let (window, _state) = open_headless(name);
                // Whom to ask is said when the signature may be good.
                assert_eq!(window.get_signatures_unconfirmed(), name != "signed_broken.pdf");
                window.get_signatures().iter().map(|row| (row.status.into(), row.kind)).collect()
            };
            with_signatures(read)
        };
        let untrusted = "Certificate not trusted.";
        let same = format!("{untrusted} The document has not changed since it was signed.");
        let part = format!(
            "{untrusted} The signature does not cover the whole document: the rest may have been added or changed later."
        );
        assert_eq!(rows("signed.pdf"), [(same.clone(), 1)]);
        assert_eq!(rows("signed_added.pdf"), [(part.clone(), 1)]);
        assert_eq!(rows("signed_gap.pdf"), [(part.clone(), 1)]);
        let mut twice = rows("signed_twice.pdf");
        twice.sort();
        assert_eq!(twice, [(same, 1), (part, 1)]);
        assert_eq!(rows("signed_broken.pdf"), [("The document was changed after it was signed".into(), 2)]);
    }

    #[test]
    fn a_closed_window_lets_go_of_its_document_and_its_thread() {
        let (window, state, cache) = open_with_cache("text.pdf");
        let (state_left, cache_left) = (Rc::downgrade(&state), Rc::downgrade(&cache));
        drop((window, state, cache));
        assert_eq!((state_left.strong_count(), cache_left.strong_count()), (0, 0));
    }

    /// Runs a test with signed documents. NSS takes only one user at a time,
    /// and a window goes away, with its document, when its thread ends: that is
    /// waited for.
    fn with_signatures<T: Send + 'static>(test: impl FnOnce() -> T + Send + 'static) -> T {
        static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        std::thread::spawn(test).join().unwrap()
    }

    /// Runs a task that waits for work done in the background.
    fn wait(task: impl std::future::Future<Output = ()>) {
        struct Unpark(std::thread::Thread);
        impl std::task::Wake for Unpark {
            fn wake(self: std::sync::Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = std::sync::Arc::new(Unpark(std::thread::current())).into();
        let mut task = std::pin::pin!(task);
        while task.as_mut().poll(&mut std::task::Context::from_waker(&waker)).is_pending() {
            std::thread::park_timeout(std::time::Duration::from_secs(1));
        }
    }

    /// The window with a copy of a document of the corpus, in a folder of its
    /// own that goes away with the first value.
    fn open_copy(name: &str) -> (crate::outputs::PrivateFolder, std::path::PathBuf, AppWindow, SharedAppState, SharedViewCache) {
        let (window, state, cache) = open_with_cache("text.pdf");
        let folder = crate::outputs::PrivateFolder::new("bindings-test").unwrap();
        let path = folder.file();
        std::fs::copy(corpus_file(name), &path).unwrap();
        open_document_at(&window, &state, &cache, &path);
        (folder, path, window, state, cache)
    }

    fn corpus_file(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus").join(name)
    }

    fn open_path(state: &SharedAppState) -> std::path::PathBuf {
        state.borrow().document().unwrap().path().to_path_buf()
    }

    #[test]
    fn opening_another_document_asks_about_the_changes() {
        let (_folder, path, window, state, cache) = open_copy("text.pdf");
        let other = corpus_file("outline.pdf").canonicalize().unwrap();
        let ask = || {
            window.set_close_prompt(false);
            leave_document(&window, &state, &cache, Leaving::Open(other.clone()));
        };
        let untouched = |why: &str| {
            assert_eq!(open_path(&state), path, "{why}");
            assert!(state.borrow().has_unsaved_edits(), "{why}");
            assert!(cache.borrow().leaving.is_none(), "{why}");
        };

        // Nothing to lose, nothing to ask.
        ask();
        assert!(!window.get_close_prompt());
        assert_eq!(open_path(&state), other);
        open_document_at(&window, &state, &cache, &path);

        state.borrow_mut().rotate_pages(&[0], true);
        ask();
        assert!(window.get_close_prompt());
        assert_eq!(window.get_close_next(), "outline.pdf");
        assert_eq!(open_path(&state), path);
        cache.borrow_mut().leaving = None;
        untouched("cancelled");

        // It cannot be written: a folder has its name.
        ask();
        let before = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        wait(save_in_place(window.clone_strong(), state.clone(), cache.clone()));
        untouched("not saved");
        std::fs::write(&path, &before).unwrap();
        ask();
        wait(save_copy(window.clone_strong(), state.clone(), cache.clone(), path.join("no/copy.pdf")));
        untouched("no copy");

        // Discarded for one that does not open: there is nothing to discard for.
        leave_now(&window, &state, &cache, Leaving::Open(path.with_file_name("gone.pdf")));
        untouched("the other one is gone");

        // Saved, and then the other one.
        ask();
        wait(save_in_place(window.clone_strong(), state.clone(), cache.clone()));
        assert_eq!(open_path(&state), other);
        assert_ne!(std::fs::read(&path).unwrap(), before);

        // Saved somewhere else.
        open_document_at(&window, &state, &cache, &path);
        state.borrow_mut().rotate_pages(&[0], true);
        let saved = std::fs::read(&path).unwrap();
        let copy = path.with_file_name("other-copy.pdf");
        ask();
        wait(save_copy(window.clone_strong(), state.clone(), cache.clone(), copy.clone()));
        assert_eq!(open_path(&state), other);
        assert!(copy.exists() && std::fs::read(&path).unwrap() == saved);
    }

    #[test]
    fn the_question_is_asked_from_the_recent_list_and_answered_with_its_buttons() {
        let (window, state) = open_headless("text.pdf");
        let click = || window.invoke_recent_file_clicked(0);
        state.borrow_mut().rotate_pages(&[0], true);
        click();
        assert!(window.get_close_prompt());
        window.invoke_close_cancel();
        assert!(!window.get_close_prompt() && state.borrow().has_unsaved_edits());
        click();
        window.invoke_close_discard();
        assert!(!window.get_close_prompt() && !state.borrow().has_unsaved_edits());
    }

    #[test]
    fn what_would_spoil_a_signature_warns_first() {
        with_signatures(what_would_spoil_a_signature_warns);
    }

    fn what_would_spoil_a_signature_warns() {
        let (_folder, path, window, state, cache) = open_copy("signed.pdf");
        let before = std::fs::read(&path).unwrap();
        let statuses = |window: &AppWindow| -> Vec<String> {
            window.get_signatures().iter().map(|row| row.status.into()).collect()
        };
        let valid = statuses(&window);
        assert!(valid[0].contains("has not changed"), "{valid:?}");

        // Not changed: the copy is the same file, and the signature holds.
        let copy = path.with_file_name("same.pdf");
        wait(save_copy(window.clone_strong(), state.clone(), cache.clone(), copy.clone()));
        assert_eq!(std::fs::read(&copy).unwrap(), before);
        assert_eq!((open_path(&state), statuses(&window)), (copy, valid));

        open_document_at(&window, &state, &cache, &path);
        state.borrow_mut().rotate_pages(&[0], true);
        for (ask, step) in [(ask_save as fn(&AppWindow, &SharedAppState, &SharedViewCache), SignedStep::Save), (ask_save_as, SignedStep::SaveAs)] {
            ask(&window, &state, &cache);
            assert_eq!(window.get_signed_step(), step);
            window.set_signed_step(SignedStep::None);
        }
        // A copy, but not over the signed original.
        wait(save_copy(window.clone_strong(), state.clone(), cache.clone(), path.clone()));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(state.borrow().has_unsaved_edits());
        let changed = path.with_file_name("changed.pdf");
        wait(save_copy(window.clone_strong(), state.clone(), cache.clone(), changed.clone()));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(open_path(&state), changed);
        assert_eq!(statuses(&window), ["The signature is not valid"]);
        assert_eq!(window.get_signatures().row_data(0).unwrap().signer, "Unknown signer");

        // Nothing left to lose.
        state.borrow_mut().rotate_pages(&[0], true);
        assert!(!signatures_to_lose(&state));
    }

    #[test]
    fn protecting_a_signed_document_warns_first() {
        with_signatures(protecting_a_signed_document_warns);
    }

    fn protecting_a_signed_document_warns() {
        let (window, _state) = open_headless("signed.pdf");
        window.invoke_encrypt_requested();
        assert_eq!(window.get_signed_step(), SignedStep::Protect);
        assert!(!window.get_encrypt_prompt());
        window.invoke_signed_cancel();
        assert!(window.get_signed_step() == SignedStep::None && !window.get_encrypt_prompt());
        window.invoke_encrypt_requested();
        window.invoke_signed_copy();
        assert!(window.get_signed_step() == SignedStep::None && window.get_encrypt_prompt());
    }

    /// A copy of the corpus document `name` protected by qpdf as `how` says.
    fn protected_document(name: &str, how: &[&str]) -> (crate::outputs::PrivateFolder, std::path::PathBuf) {
        let folder = crate::outputs::PrivateFolder::new("bindings-test").unwrap();
        let path = folder.file();
        let done = std::process::Command::new("qpdf")
            .args(["--allow-weak-crypto", "--encrypt"])
            .args(how)
            .arg("--")
            .args([&corpus_file(name), &path])
            .status()
            .unwrap();
        assert!(done.success());
        (folder, path)
    }

    fn encryption_told(path: &Path, password: &str) -> String {
        let password = format!("--password={password}");
        let told = std::process::Command::new("qpdf").args(["--show-encryption", &password]).arg(path).output().unwrap();
        String::from_utf8(told.stdout).unwrap()
    }

    #[test]
    fn saving_keeps_the_password_and_says_when_the_protection_is_weak() {
        let (window, state, cache) = open_with_cache("minimal.pdf");
        for (how, weak) in [(["abrir", "otra", "256", "--print=none"].as_slice(), false), (&["abrir", "otra", "40"], true)] {
            let (_folder, path) = protected_document("text.pdf", how);
            let before = encryption_told(&path, "abrir");
            install_document(&window, &state, &cache, Document::open_with_password(&path, "abrir").unwrap());
            assert_eq!(window.get_weak_protection(), weak);

            ask_to_replace(&window, &state, "Hello world", "Hello lord");
            if window.get_edit_text_prompt() {
                window.invoke_edit_text_submitted();
            }
            assert_eq!(state.borrow().pending_text_edits().len(), 1);
            wait(save_in_place(window.clone_strong(), state.clone(), cache.clone()));
            assert!(!state.borrow().has_unsaved_edits());
            assert_eq!(encryption_told(&path, "abrir"), before);

            state.borrow_mut().rotate_pages(&[0], true);
            let copy = path.with_file_name("other.pdf");
            wait(save_copy(window.clone_strong(), state.clone(), cache.clone(), copy.clone()));
            assert_eq!(encryption_told(&copy, "abrir"), before);
            assert!(Document::open(&copy).is_err());
            assert_eq!(state.borrow().document().unwrap().find_text(0, "Hello lord", Default::default()).unwrap().len(), 1);
        }
    }

    /// Lets `task` go on until it asks what may be lost, gives `answer`, and
    /// returns what it comes to with whether it asked at all.
    fn answering<T>(window: &AppWindow, answer: i32, task: impl std::future::Future<Output = T>) -> (T, Option<(LossStep, bool, bool)>) {
        let mut task = std::pin::pin!(task);
        let mut asked = None;
        let started = std::time::Instant::now();
        loop {
            let mut context = std::task::Context::from_waker(std::task::Waker::noop());
            if let std::task::Poll::Ready(result) = task.as_mut().poll(&mut context) {
                return (result, asked);
            }
            if window.get_loss_step() != LossStep::None {
                assert!(asked.is_none());
                asked = Some((window.get_loss_step(), window.get_loss_protection(), window.get_loss_signatures()));
                window.invoke_loss_answered(answer);
            }
            assert!(started.elapsed() < Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn what_a_new_file_will_lack_is_said_before_making_it() {
        let (window, state, cache) = open_with_cache("text.pdf");
        let (_folder, limited) = protected_document("text.pdf", &["", "otra", "256", "--extract=n"]);
        let locked = corpus_file("encrypted.pdf");
        let asked = |document: Document, step: LossStep, answer: i32| {
            install_document(&window, &state, &cache, document);
            answering(&window, answer, may_lose(&window, &state, &cache, step))
        };
        let (extract, export) = (LossStep::Extract, LossStep::Export);
        assert_eq!(asked(Document::open(&corpus_file("text.pdf")).unwrap(), extract, 0), (true, None));
        for (answer, goes_on) in [(1, true), (0, false)] {
            let open = || Document::open_with_password(&locked, "secret").unwrap();
            assert_eq!(asked(open(), extract, answer), (goes_on, Some((extract, true, false))));
            assert_eq!(asked(open(), export, answer), (goes_on, Some((export, true, false))));
            // Without a password to open, but with limits.
            assert_eq!(asked(Document::open(&limited).unwrap(), extract, answer), (goes_on, Some((extract, true, false))));
            let signed = || Document::open(&corpus_file("signed.pdf")).unwrap();
            assert_eq!(asked(signed(), extract, answer), (goes_on, Some((extract, false, true))));
            assert_eq!(asked(signed(), export, answer), (true, None));
        }
    }

    #[test]
    fn a_protection_that_cannot_be_kept_is_for_the_user_to_say() {
        let (window, state, cache) = open_with_cache("minimal.pdf");
        for (answer, expected) in [(0, "RC4"), (1, "AESv2"), (2, "File is not encrypted")] {
            // qpdf reads this encryption but doesn't write it.
            let (_folder, path) = protected_document("text.pdf", &["abrir", "otra", "128", "--force-V4"]);
            install_document(&window, &state, &cache, Document::open_with_password(&path, "abrir").unwrap());
            state.borrow_mut().rotate_pages(&[0], true);
            let ((), asked) = answering(&window, answer, save_in_place(window.clone_strong(), state.clone(), cache.clone()));
            assert_eq!(asked, Some((LossStep::SaveOtherMethod, true, false)));
            assert!(encryption_told(&path, "abrir").contains(expected), "{answer}");
            assert_eq!(state.borrow().has_unsaved_edits(), answer == 0);
        }
    }

    #[test]
    fn a_text_edit_of_a_protected_document_is_shown_without_a_file() {
        let (window, state) = open_headless("minimal.pdf");
        let _ = &window;
        let mut document = Document::open_with_password(&corpus_file("encrypted.pdf"), "secret").unwrap();
        let edit = pdf_core::TextEdit { original: "Hello world".into(), replacement: "Hello lord".into(), ..Default::default() };
        assert!(document.show_text_edits(vec![edit]).unwrap());
        let (shown, password) = document.shown_file();
        assert!(password.is_none());
        #[cfg(target_os = "linux")]
        assert!(std::fs::read_link(&shown).unwrap().to_string_lossy().contains("memfd:"));
        #[cfg(unix)]
        let identity = crate::app::file_identity(&shown);
        drop(document);
        #[cfg(unix)]
        assert!(identity.is_some() && crate::app::file_identity(&shown) != identity);
        drop(state);
    }

    #[test]
    fn a_plain_copy_of_a_protected_document_is_as_protected() {
        let (_folder, path, window, state, cache) = open_copy("encrypted.pdf");
        install_document(&window, &state, &cache, Document::open_with_password(&path, "secret").unwrap());
        let copy = path.with_file_name("same.pdf");
        wait(save_copy(window.clone_strong(), state.clone(), cache.clone(), copy.clone()));
        assert_eq!(std::fs::read(&copy).unwrap(), std::fs::read(&path).unwrap());
        assert_eq!(open_path(&state), copy);
    }

    #[test]
    fn the_image_saved_is_the_one_that_is_seen() {
        let folder = crate::outputs::PrivateFolder::new("image-test").unwrap();
        let document = Document::open(&corpus_file("images.pdf")).unwrap();
        let picture = pdf_write::list_images(document.path(), None).unwrap().remove(0);
        let new = folder.file().with_file_name("new.png");
        // Half red, half see-through.
        image::RgbaImage::from_fn(6, 4, |x, _| if x < 3 { image::Rgba([200, 0, 0, 255]) } else { image::Rgba([0, 0, 0, 0]) })
            .save(&new)
            .unwrap();
        let save = |replacement: Option<&Path>, name: &str| {
            let (target, format) = export::resolve_target(&folder.file().with_file_name(name));
            save_image(&document, picture.page, picture.rect, replacement, &target, format).unwrap();
            image::open(target).unwrap().to_rgba8()
        };
        let old = save(None, "old.png");
        assert_eq!(old.dimensions(), (picture.width, picture.height));
        assert!(save(Some(&new), "seen.png") == image::open(&new).unwrap().to_rgba8());
        // On paper, which is white, where there is no transparency.
        let jpeg = save(Some(&new), "seen.jpg");
        assert!(jpeg.get_pixel(0, 1)[0] > 150 && jpeg.get_pixel(5, 1).0.iter().all(|&value| value > 200));
    }

    #[test]
    fn wired_desktop_side_effects_go_through_the_desktop_trait() {
        let desktop = Rc::new(crate::desktop::ScriptedDesktop::new());
        let (window, state, cache) = open_with_desktop("three-pages.pdf", desktop.clone());

        window.invoke_open_folder_requested();
        let expected_folder = state
            .borrow()
            .document()
            .unwrap()
            .path()
            .parent()
            .unwrap()
            .to_path_buf();

        let uri = "https://example.org/spec";
        let link = pdf_core::PdfLink {
            rect: pdf_core::PageRect { x: 0.0, y: 0.0, width: 10.0, height: 10.0 },
            target: pdf_core::LinkTarget::Uri(uri.to_owned()),
        };
        follow_link(&window, &state, &cache, &link);

        assert_eq!(
            desktop.take_calls(),
            vec![
                crate::desktop::DesktopCall::OpenExternal(ExternalTarget::Folder(expected_folder)),
                crate::desktop::DesktopCall::OpenExternal(ExternalTarget::Uri(uri.to_owned())),
            ]
        );
    }
}
