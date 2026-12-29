//! The handles around a selected text box or stamp: where they sit, which
//! one is under the pointer, and the rectangle a drag on one gives. Pure
//! geometry.

use pdf_core::PageRect;

use crate::app::fit_in_view;

/// A side shorter than this (pixels) gets no handle in its middle: the
/// corners are close enough, and three in a row would cover the box.
const MIN_SIDE_FOR_MIDDLE: f64 = 40.0;

/// How far from a handle's centre (pixels) a press still takes hold of it.
const REACH: f64 = 8.0;

/// The narrowest a text box can be made, in points.
const MIN_TEXT_WIDTH: f64 = 24.0;

/// The shortest longest-side of a stamp, in points.
const MIN_STAMP_SIDE: f64 = 10.0;

/// Slack when asking whether a box is exactly as tall as its text (points).
const SNUG: f64 = 0.5;

/// One handle, as the direction it pulls: -1 left / up, 1 right / down, 0
/// for an axis it leaves alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handle {
    pub x: i8,
    pub y: i8,
}

impl Handle {
    /// The same handle seen from a frame `degrees` further clockwise.
    pub fn seen_after_turning(self, degrees: i64) -> Self {
        let mut handle = self;
        for _ in 0..degrees.rem_euclid(360) / 90 {
            handle = Self {
                x: handle.y,
                y: -handle.x,
            };
        }
        handle
    }
}

/// The handles of `rect` (pixels) and where their centres are. A stamp keeps
/// its proportions, so it only has the corners.
pub fn handles(rect: PageRect, corners_only: bool) -> Vec<(Handle, (f64, f64))> {
    let mut found = Vec::with_capacity(8);
    for y in [-1i8, 0, 1] {
        for x in [-1i8, 0, 1] {
            let shown = match (x, y) {
                (0, 0) => false,
                (0, _) => !corners_only && rect.width >= MIN_SIDE_FOR_MIDDLE,
                (_, 0) => !corners_only && rect.height >= MIN_SIDE_FOR_MIDDLE,
                _ => true,
            };
            if shown {
                let centre = (
                    rect.x + rect.width * f64::from(x + 1) / 2.0,
                    rect.y + rect.height * f64::from(y + 1) / 2.0,
                );
                found.push((Handle { x, y }, centre));
            }
        }
    }
    found
}

/// The handle under `point`. Handles reach outwards more than inwards on a
/// small box, so that its middle can still be dragged to move it.
pub fn handle_at(rect: PageRect, corners_only: bool, point: (f64, f64)) -> Option<Handle> {
    let within = |offset: f64, direction: i8, side: f64| match direction {
        0 => offset.abs() <= REACH,
        _ => {
            let outwards = offset * f64::from(direction);
            outwards <= REACH && -outwards <= REACH.min(side / 4.0)
        }
    };
    handles(rect, corners_only)
        .into_iter()
        .find(|&(handle, (x, y))| {
            within(point.0 - x, handle.x, rect.width) && within(point.1 - y, handle.y, rect.height)
        })
        .map(|(handle, _)| handle)
}

/// Moves the edges of an extent (`start`, `end`) that `direction` pulls.
fn pulled(start: f64, end: f64, direction: i8, delta: f64) -> (f64, f64) {
    match direction {
        -1 => (start + delta, end),
        1 => (start, end + delta),
        _ => (start, end),
    }
}

/// The text box `origin` after dragging `handle` by `delta`, in the frame its
/// text reads in, on a page `view_size` large there. `text_height` gives the
/// height the text needs at a width: the box is never shorter than that. A
/// box exactly as tall as its text stays so when only its width changes.
/// `None` when the text would not fit on the page.
pub fn resized_text_box(
    origin: PageRect,
    handle: Handle,
    delta: (f64, f64),
    view_size: (f64, f64),
    text_height: impl Fn(f64) -> f64,
) -> Option<PageRect> {
    let (left, right) = pulled(origin.x, origin.x + origin.width, handle.x, delta.0);
    let (left, right) = (left.max(0.0), right.min(view_size.0));
    let narrowest = MIN_TEXT_WIDTH.min(origin.width);
    let width = (right - left).max(narrowest);
    let left = if handle.x < 0 { right - width } else { left };

    let (top, bottom) = pulled(origin.y, origin.y + origin.height, handle.y, delta.1);
    let (top, bottom) = (top.max(0.0), bottom.min(view_size.1));
    let needed = text_height(width);
    if needed > view_size.1 {
        return None;
    }
    let snug = handle.y == 0 && (origin.height - text_height(origin.width)).abs() < SNUG;
    let height = if snug { needed } else { (bottom - top).max(needed) };
    let top = if handle.y < 0 { bottom - height } else { top };
    Some(fit_in_view(
        PageRect {
            x: left,
            y: top,
            width,
            height,
        },
        view_size,
    ))
}

/// The stamp `origin` after dragging its corner `handle` by `delta`: the
/// opposite corner stays put, the proportions too, and it stays on the page.
pub fn resized_stamp(
    origin: PageRect,
    handle: Handle,
    delta: (f64, f64),
    view_size: (f64, f64),
) -> PageRect {
    let (right, bottom) = (origin.x + origin.width, origin.y + origin.height);
    let wanted = ((origin.width + delta.0 * f64::from(handle.x)) / origin.width)
        .max((origin.height + delta.1 * f64::from(handle.y)) / origin.height);
    let room_x = if handle.x < 0 { right } else { view_size.0 - origin.x };
    let room_y = if handle.y < 0 { bottom } else { view_size.1 - origin.y };
    let largest = (room_x / origin.width).min(room_y / origin.height);
    let smallest = (MIN_STAMP_SIDE / origin.width.max(origin.height)).min(1.0);
    let factor = wanted.min(largest).max(smallest);
    let (width, height) = (origin.width * factor, origin.height * factor);
    PageRect {
        x: if handle.x < 0 { right - width } else { origin.x },
        y: if handle.y < 0 { bottom - height } else { origin.y },
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: (f64, f64) = (600.0, 800.0);

    fn rect(x: f64, y: f64, width: f64, height: f64) -> PageRect {
        PageRect { x, y, width, height }
    }

    /// Text that takes 2000 square points, in lines 10 points high.
    fn text(width: f64) -> f64 {
        (200.0 / width).ceil() * 10.0
    }

    #[test]
    fn a_large_box_has_eight_handles_a_flat_one_six_and_a_stamp_four() {
        assert_eq!(handles(rect(0.0, 0.0, 100.0, 100.0), false).len(), 8);
        assert_eq!(handles(rect(0.0, 0.0, 100.0, 18.0), false).len(), 6);
        assert_eq!(handles(rect(0.0, 0.0, 100.0, 100.0), true).len(), 4);
    }

    #[test]
    fn the_middle_of_a_flat_box_still_moves_it() {
        let flat = rect(100.0, 100.0, 200.0, 16.0);
        assert_eq!(handle_at(flat, false, (150.0, 108.0)), None);
        assert_eq!(handle_at(flat, false, (101.0, 108.0)), None);
        assert_eq!(handle_at(flat, false, (303.0, 118.0)), Some(Handle { x: 1, y: 1 }));
        assert_eq!(handle_at(flat, false, (320.0, 118.0)), None);
    }

    #[test]
    fn narrowing_a_snug_box_grows_it_downwards_and_widening_undoes_it() {
        let origin = rect(100.0, 100.0, 200.0, 10.0);
        let right = Handle { x: 1, y: 0 };
        let narrow = resized_text_box(origin, right, (-100.0, 50.0), PAGE, text).unwrap();
        assert_eq!(narrow, rect(100.0, 100.0, 100.0, 20.0));
        let wide = resized_text_box(narrow, right, (100.0, 0.0), PAGE, text).unwrap();
        assert_eq!(wide, origin);
    }

    #[test]
    fn a_roomy_box_keeps_its_height_and_never_cuts_its_text() {
        let origin = rect(100.0, 100.0, 200.0, 60.0);
        let side = resized_text_box(origin, Handle { x: -1, y: 0 }, (100.0, 0.0), PAGE, text).unwrap();
        assert_eq!(side, rect(200.0, 100.0, 100.0, 60.0));
        // Pulling the top edge down stops at the text; the bottom stays.
        let top = resized_text_box(origin, Handle { x: 0, y: -1 }, (0.0, 90.0), PAGE, text).unwrap();
        assert_eq!(top, rect(100.0, 150.0, 200.0, 10.0));
        // Pulling the left edge past the right one stops at the minimum.
        let thin = resized_text_box(origin, Handle { x: -1, y: 0 }, (900.0, 0.0), PAGE, text).unwrap();
        assert_eq!((thin.x, thin.width), (276.0, 24.0));
    }

    #[test]
    fn a_text_box_stays_on_the_page() {
        let origin = rect(100.0, 780.0, 200.0, 10.0);
        let narrow = resized_text_box(origin, Handle { x: 1, y: 0 }, (-150.0, 0.0), PAGE, text).unwrap();
        assert_eq!(narrow, rect(100.0, 760.0, 50.0, 40.0));
        let tall = |_: f64| 900.0;
        assert_eq!(resized_text_box(origin, Handle { x: 1, y: 0 }, (-10.0, 0.0), PAGE, tall), None);
    }

    #[test]
    fn a_stamp_keeps_its_proportions_and_its_opposite_corner() {
        let origin = rect(200.0, 200.0, 100.0, 50.0);
        let grown = resized_stamp(origin, Handle { x: -1, y: -1 }, (-100.0, 0.0), PAGE);
        assert_eq!(grown, rect(100.0, 150.0, 200.0, 100.0));
        let huge = resized_stamp(origin, Handle { x: 1, y: 1 }, (5000.0, 5000.0), PAGE);
        assert_eq!(huge, rect(200.0, 200.0, 400.0, 200.0));
        let tiny = resized_stamp(origin, Handle { x: 1, y: 1 }, (-500.0, -500.0), PAGE);
        assert_eq!(tiny, rect(200.0, 200.0, 10.0, 5.0));
    }

    #[test]
    fn a_handle_follows_the_page_when_it_is_turned() {
        // The page turned a quarter clockwise since the box was typed: what
        // is now the right edge is the box's top.
        let right = Handle { x: 1, y: 0 };
        assert_eq!(right.seen_after_turning(90), Handle { x: 0, y: -1 });
        assert_eq!(right.seen_after_turning(-90), Handle { x: 0, y: 1 });
        assert_eq!(right.seen_after_turning(180), Handle { x: -1, y: 0 });
    }
}
