//! What the keyboard does with the things on a page: going from one
//! annotation or picture to the next, placing a text box or a stamp, and
//! moving them.

use super::*;

/// How much one press of Alt+Shift+arrow changes a size, in points.
const SIZE_STEP: f64 = 8.0;
/// How far one press of an arrow moves something, in points; and with Shift.
const ARROW_STEP: f64 = 4.0;
const LONG_ARROW_STEP: f64 = 40.0;
/// Room left around what is brought into sight, in pixels.
const SIGHT_MARGIN: f64 = 24.0;

/// What the arrows are moving.
pub(super) enum Arranging {
    /// The place of a text box, before anything is typed: its page, that
    /// page's display position and its top left corner in the view.
    NewTextBox { page: usize, position: usize, corner: (f64, f64) },
    /// The selected text box or stamp. `started`: the undo step for moving it
    /// is there already.
    Selected { started: bool },
}

pub(super) fn wire_page_items(window: &AppWindow, state: SharedAppState, cache: SharedViewCache) {
    let weak = window.as_weak();
    let (state_step, cache_step) = (state.clone(), cache.clone());
    window.on_item_step(move |by| {
        if let Some(window) = weak.upgrade() {
            step_item(&window, &state_step, &cache_step, by > 0);
        }
    });
    let weak = window.as_weak();
    let (state_place, cache_place) = (state.clone(), cache.clone());
    window.on_place_by_key(move || {
        if let Some(window) = weak.upgrade() {
            place_by_key(&window, &state_place, &cache_place);
        }
    });
    let weak = window.as_weak();
    let cache_selected = cache.clone();
    window.on_arrange_selected(move || {
        let Some(window) = weak.upgrade() else { return };
        if window.get_annotation_movable() {
            start(&window, &cache_selected, Arranging::Selected { started: false });
        }
    });
    let weak = window.as_weak();
    let (state_move, cache_move) = (state.clone(), cache.clone());
    window.on_arrange_step(move |right, down, far| {
        if let Some(window) = weak.upgrade() {
            let step = if far { LONG_ARROW_STEP } else { ARROW_STEP };
            let by = (f64::from(right) * step, f64::from(down) * step);
            arrange_step(&window, &state_move, &cache_move, by);
        }
    });
    let weak = window.as_weak();
    let (state_size, cache_size) = (state.clone(), cache.clone());
    window.on_arrange_resize(move |right, down| {
        if let Some(window) = weak.upgrade() {
            resize_selected(&window, &state_size, &cache_size, (right, down));
        }
    });
    let weak = window.as_weak();
    let (state_end, cache_end) = (state, cache.clone());
    window.on_arrange_end(move |go_on| {
        if let Some(window) = weak.upgrade() {
            arrange_end(&window, &state_end, &cache_end, go_on);
        }
    });
    let weak = window.as_weak();
    window.on_arrange_left(move || {
        if let Some(window) = weak.upgrade() {
            stop_arranging(&window, &cache);
        }
    });
}

/// Selects the next (or previous) annotation, or picture with the image tool,
/// and brings it into sight. The other tools give way to Select, whose
/// options are those of the annotation.
fn step_item(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, forward: bool) {
    stop_arranging(window, cache);
    let words = texts(window);
    if state.borrow().tool() == Tool::PickImage {
        let Some((index, count)) = state.borrow_mut().step_image(forward) else {
            window.notify(words.invoke_no_images());
            return;
        };
        refresh_image_selection(window, state, cache);
        let page = state.borrow().selected_image().map(|image| image.page);
        bring_into_sight(window, state, cache, &window.get_image_selection_rects());
        say_selected(window, state, 5, page, index, count);
        return;
    }
    if !state.borrow().has_annotations() {
        window.notify(words.invoke_no_annotations());
        return;
    }
    // Before anything is selected: changing tool drops it.
    let before = state.borrow().selected_annotation();
    select_tool(window, state, cache, Tool::SelectText);
    state.borrow_mut().set_selected_annotation(before);
    state.borrow_mut().clear_selection();
    rebuild_selection_overlay(window, state, cache);
    let Some((index, count)) = state.borrow_mut().step_annotation(forward) else {
        return;
    };
    refresh_annotation_selection(window, state, cache);
    bring_into_sight(window, state, cache, &window.get_annotation_selection());
    let (kind, page) = {
        let state_ref = state.borrow();
        let target = state_ref.selected_annotation();
        let kind = match target.and_then(|target| state_ref.annotation_kind(target)) {
            Some(pdf_core::AnnotationKind::Markup(pdf_core::MarkupKind::Highlight)) => 0,
            Some(pdf_core::AnnotationKind::Markup(pdf_core::MarkupKind::Underline)) => 1,
            Some(pdf_core::AnnotationKind::Markup(pdf_core::MarkupKind::StrikeOut)) => 2,
            Some(pdf_core::AnnotationKind::FreeText) => 3,
            _ => 4,
        };
        let page = target.and_then(|target| state_ref.annotation_rects(target)).map(|(page, _)| page);
        (kind, page)
    };
    say_selected(window, state, kind, page, index, count);
}

fn say_selected(
    window: &AppWindow,
    state: &SharedAppState,
    kind: i32,
    page: Option<usize>,
    index: usize,
    count: usize,
) {
    let position = page.and_then(|page| state.borrow().order_position(page)).unwrap_or(0);
    window.set_selected_item(texts(window).invoke_selected_item(
        kind,
        position as i32 + 1,
        index as i32 + 1,
        count as i32,
    ));
}

/// Scrolls as little as shows all of `rects` (content pixels), or their
/// beginning when they are larger than the view.
fn bring_into_sight(
    window: &AppWindow,
    state: &SharedAppState,
    cache: &SharedViewCache,
    rects: &ModelRc<SelectionRect>,
) {
    let rects: Vec<SelectionRect> = rects.iter().collect();
    if rects.is_empty() {
        return;
    }
    let bounds = bounds_of(&rects);
    let (canvas_width, canvas_height) = canvas_size(window);
    let (offset, width, height) = {
        let cache_ref = cache.borrow();
        (cache_ref.content_offset(canvas_width), cache_ref.layout.content_width(), cache_ref.layout.total_height())
    };
    let along = |shown: f64, room: f64, start: f64, length: f64, all: f64| {
        let furthest = start - SIGHT_MARGIN;
        let nearest = (start + length + SIGHT_MARGIN - room).min(furthest);
        shown.clamp(nearest, furthest).clamp(0.0, (all - room).max(0.0))
    };
    let scroll_x = along(
        -f64::from(window.get_scroll_x()),
        canvas_width,
        offset + f64::from(bounds.x),
        f64::from(bounds.width),
        width,
    );
    let scroll_y = along(
        -f64::from(window.get_scroll_y()),
        canvas_height,
        f64::from(bounds.y),
        f64::from(bounds.height),
        height,
    );
    window.set_scroll_x(-scroll_x as f32);
    scroll_view_to(window, state, cache, scroll_y);
}

fn start(window: &AppWindow, cache: &SharedViewCache, what: Arranging) {
    let words = texts(window);
    let (phase, help) = match what {
        Arranging::NewTextBox { .. } => (1, words.invoke_placing_text()),
        Arranging::Selected { .. } => (2, words.invoke_moving_item()),
    };
    cache.borrow_mut().arranging = Some(what);
    window.set_arranging(phase);
    window.notify(help);
}

/// The arrows are for scrolling again. A text box without a word is gone;
/// what was moved stays where it is.
pub(super) fn stop_arranging(window: &AppWindow, cache: &SharedViewCache) {
    if matches!(cache.borrow_mut().arranging.take(), Some(Arranging::NewTextBox { .. })) {
        window.set_textbox_outline(ModelRc::default());
    }
    if window.get_arranging() != 0 {
        window.set_arranging(0);
        window.notify("");
    }
}

/// Puts a text box or a stamp in the middle of what is in sight.
fn place_by_key(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache) {
    let (width, height) = canvas_size(window);
    let middle = (
        width / 2.0 - f64::from(window.get_scroll_x()),
        height / 2.0 - f64::from(window.get_scroll_y()),
    );
    let place = text_box_point(window, &state.borrow(), &cache.borrow(), None, middle.0, middle.1);
    let Some((position, page, point)) = place else { return };
    let tool = state.borrow().tool();
    if tool == Tool::Stamp {
        cache.borrow_mut().stamp_drag =
            Some(TextBoxDrag { page, position, start: point, end: point, closing: false });
        stamp_released(window, state, cache);
        if state.borrow().selected_annotation().is_some() {
            start(window, cache, Arranging::Selected { started: true });
        }
    } else if tool == Tool::TextBox {
        let corner = {
            let state_ref = state.borrow();
            let Some(rect) = new_text_box(&state_ref, page, point, point) else { return };
            let centred = pdf_core::PageRect {
                x: point.0 - rect.width / 2.0,
                y: point.1 - rect.height / 2.0,
                ..rect
            };
            let Some(rect) = view_size(&state_ref, page).map(|size| fit_in_view(centred, size)) else { return };
            (rect.x, rect.y)
        };
        start(window, cache, Arranging::NewTextBox { page, position, corner });
        arrange_step(window, state, cache, (0.0, 0.0));
    }
}

/// The size of a page as it is turned now, in points.
fn view_size(state: &AppState, page: usize) -> Option<(f64, f64)> {
    let page_size = state.document()?.page_size(page).ok()?;
    Some(state.page_rotation(page).apply_to_size(page_size))
}

fn arrange_step(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, by: (f64, f64)) {
    let place = match cache.borrow().arranging {
        Some(Arranging::NewTextBox { page, position, corner }) => Some((page, position, corner)),
        Some(Arranging::Selected { .. }) => None,
        None => return,
    };
    let Some((page, position, corner)) = place else {
        move_selected(window, state, cache, by);
        return;
    };
    let corner = (corner.0 + by.0, corner.1 + by.1);
    let Some(rect) = new_text_box(&state.borrow(), page, corner, corner) else { return };
    let outline = {
        let mut cache_ref = cache.borrow_mut();
        cache_ref.arranging = Some(Arranging::NewTextBox { page, position, corner: (rect.x, rect.y) });
        let (placement, scale) = (cache_ref.layout.placement(position), cache_ref.scale);
        SelectionRect {
            x: (placement.x + rect.x * scale) as f32,
            y: (placement.y + rect.y * scale) as f32,
            width: (rect.width * scale) as f32,
            height: (rect.height * scale) as f32,
        }
    };
    let outline = ModelRc::from(Rc::new(VecModel::from(vec![outline])));
    window.set_textbox_outline(outline.clone());
    bring_into_sight(window, state, cache, &outline);
}

/// Moves the selected text box or stamp, inside its page and as it is seen.
fn move_selected(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, by: (f64, f64)) {
    let moved = {
        let state_ref = state.borrow();
        let place = state_ref.selected_annotation().and_then(|target| state_ref.annotation_rects(target));
        place.and_then(|(page, rects)| {
            let page_size = state_ref.document()?.page_size(page).ok()?;
            let rotation = state_ref.page_rotation(page);
            let seen = rotation.apply_to_rect(*rects.first()?, page_size);
            let seen = pdf_core::PageRect { x: seen.x + by.0, y: seen.y + by.1, ..seen };
            let seen = fit_in_view(seen, rotation.apply_to_size(page_size));
            Some(view_rect_to_page(seen, page_size, rotation))
        })
    };
    match moved {
        Some(rect) => put_selected(window, state, cache, rect),
        None => stop_arranging(window, cache),
    }
}

/// Gives the selected text box or stamp its new place, `rect`. The first time
/// since it was selected, that is an undo step.
fn put_selected(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, rect: pdf_core::PageRect) {
    let started = matches!(cache.borrow().arranging, Some(Arranging::Selected { started: true }));
    let target = if started {
        state.borrow().selected_annotation()
    } else {
        state.borrow_mut().begin_move_selected()
    };
    let Some(target) = target else {
        stop_arranging(window, cache);
        return;
    };
    cache.borrow_mut().arranging = Some(Arranging::Selected { started: true });
    state.borrow_mut().move_pending(target, rect);
    if started {
        rebuild_free_text_overlay(window, state, cache);
        rebuild_stamp_overlay(window, state, cache);
        refresh_annotation_selection(window, state, cache);
    } else {
        // One from the file has just become a pending copy: hide the original.
        refresh_view(window, state, cache);
    }
    refresh_edit_state(window, state);
    bring_into_sight(window, state, cache, &window.get_annotation_selection());
}

/// Pulls the right or the bottom edge, as they are seen, of the selected text
/// box or stamp. A series of presses is one undo step, moves included.
fn resize_selected(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, (right, down): (i32, i32)) {
    let resized = {
        let state_ref = state.borrow();
        state_ref.selected_annotation().and_then(|target| {
            let (page, rects) = state_ref.annotation_rects(target)?;
            let rect = *rects.first()?;
            let page_size = state_ref.document()?.page_size(page).ok()?;
            let view = state_ref.page_rotation(page);
            let text = state_ref.free_text_of(target);
            // The lines of a box run along its own direction, wherever the
            // page has been turned since.
            let frame = text.as_ref().map_or(view, |text| text.rotation);
            let size = frame.apply_to_size(page_size);
            let origin = frame.apply_to_rect(rect, page_size);
            let grows = right + down > 0;
            let resized = match text {
                Some(text) => {
                    let handle = Handle { x: i8::from(right != 0), y: i8::from(down != 0) }
                        .seen_after_turning(view.degrees() - frame.degrees());
                    let step = if grows { SIZE_STEP } else { -SIZE_STEP };
                    let pull = (f64::from(handle.x) * step, f64::from(handle.y) * step);
                    let fonts = state_ref.text_fonts();
                    resized_text_box(origin, handle, pull, size, |width| {
                        fonts.layout(&text.text, &text.runs, text.font_size, width).height()
                    })?
                }
                // It keeps its proportions, so both edges move.
                None => {
                    let step = if grows { SIZE_STEP } else { -SIZE_STEP };
                    let pull = (step, step * origin.height / origin.width);
                    resized_stamp(origin, Handle { x: 1, y: 1 }, pull, size)
                }
            };
            Some(view_rect_to_page(resized, page_size, frame)).filter(|&resized| resized != rect)
        })
    };
    // As large or as small as it can be.
    let Some(rect) = resized else { return };
    let started = matches!(cache.borrow().arranging, Some(Arranging::Selected { started: true }));
    if !started {
        start(window, cache, Arranging::Selected { started: false });
    }
    put_selected(window, state, cache, rect);
}

/// Enter (`go_on`) or Escape. A place for a text box becomes the box to type
/// in, or nothing. What was moved is left there; Escape also lets go of it.
fn arrange_end(window: &AppWindow, state: &SharedAppState, cache: &SharedViewCache, go_on: bool) {
    let place = match cache.borrow().arranging {
        Some(Arranging::NewTextBox { page, position, corner }) => Some((page, position, corner)),
        _ => None,
    };
    stop_arranging(window, cache);
    match place {
        Some((page, position, corner)) if go_on => {
            cache.borrow_mut().text_box_drag =
                Some(TextBoxDrag { page, position, start: corner, end: corner, closing: false });
            text_box_released(window, state, cache);
        }
        Some(_) => {}
        None => {
            if !go_on && state.borrow_mut().clear_annotation_selection() {
                refresh_annotation_selection(window, state, cache);
            }
        }
    }
}
