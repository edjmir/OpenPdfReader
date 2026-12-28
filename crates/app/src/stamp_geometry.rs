//! Where a stamp goes when it is placed or resized. Pure geometry; every
//! rectangle keeps the picture's proportions — a signature is never
//! stretched.

use pdf_core::PageRect;

/// The box (points) a plain click fits the picture into: about the size of
/// a signature line.
const DEFAULT_SIZE: (f64, f64) = (150.0, 75.0);

/// A drag shorter than this on both axes (points) counts as a click.
const MIN_DRAG: f64 = 12.0;

/// Longest side below which a stamp is no longer shrunk, in points.
const MIN_SIDE: f64 = 10.0;

/// The size a click gives a picture of `aspect` (width ÷ height).
pub fn default_stamp_size(aspect: f64) -> (f64, f64) {
    let width = DEFAULT_SIZE.0.min(DEFAULT_SIZE.1 * aspect);
    (width, width / aspect)
}

/// The rectangle for a press at `start` and a release at `end`, both in the
/// page's view space (`view_size` large). A drag grows the picture from the
/// press towards the pointer, covering the dragged box; a click centres one
/// of the default size on the pointer. Always inside the page.
pub fn stamp_view_rect(
    start: (f64, f64),
    end: (f64, f64),
    view_size: (f64, f64),
    aspect: f64,
) -> PageRect {
    let (dragged_width, dragged_height) = ((end.0 - start.0).abs(), (end.1 - start.1).abs());
    let rect = if dragged_width < MIN_DRAG && dragged_height < MIN_DRAG {
        let (width, height) = default_stamp_size(aspect);
        PageRect {
            x: start.0 - width / 2.0,
            y: start.1 - height / 2.0,
            width,
            height,
        }
    } else {
        let width = dragged_width.max(dragged_height * aspect);
        let height = width / aspect;
        PageRect {
            x: if end.0 < start.0 { start.0 - width } else { start.0 },
            y: if end.1 < start.1 { start.1 - height } else { start.1 },
            width,
            height,
        }
    };
    fit_proportionally(rect, view_size)
}

/// `rect` made `factor` times as large around its centre, inside the page
/// and never vanishingly small.
pub fn scaled_stamp(rect: PageRect, factor: f64, page_size: (f64, f64)) -> PageRect {
    let factor = factor.max((MIN_SIDE / rect.width.max(rect.height)).min(1.0));
    let (width, height) = (rect.width * factor, rect.height * factor);
    fit_proportionally(
        PageRect {
            x: rect.x + (rect.width - width) / 2.0,
            y: rect.y + (rect.height - height) / 2.0,
            width,
            height,
        },
        page_size,
    )
}

/// Moves `rect` inside a view, shrinking it — both sides alike — when it is
/// larger than the view.
fn fit_proportionally(rect: PageRect, (view_width, view_height): (f64, f64)) -> PageRect {
    let shrink = (view_width / rect.width).min(view_height / rect.height).min(1.0);
    let (width, height) = (rect.width * shrink, rect.height * shrink);
    PageRect {
        x: rect.x.min(view_width - width).max(0.0),
        y: rect.y.min(view_height - height).max(0.0),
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

    #[test]
    fn a_click_centres_the_default_size_and_keeps_the_proportions() {
        // A wide signature is bound by the width, a tall one by the height.
        assert_eq!(default_stamp_size(3.0), (150.0, 50.0));
        assert_eq!(default_stamp_size(0.5), (37.5, 75.0));
        assert_eq!(
            stamp_view_rect((300.0, 400.0), (303.0, 398.0), PAGE, 3.0),
            rect(225.0, 375.0, 150.0, 50.0)
        );
        // Near a corner it is pulled back inside.
        assert_eq!(
            stamp_view_rect((595.0, 2.0), (595.0, 2.0), PAGE, 3.0),
            rect(450.0, 0.0, 150.0, 50.0)
        );
    }

    #[test]
    fn a_drag_covers_the_dragged_box_towards_the_pointer() {
        let right_down = stamp_view_rect((100.0, 100.0), (300.0, 110.0), PAGE, 2.0);
        assert_eq!(right_down, rect(100.0, 100.0, 200.0, 100.0));
        // Mostly vertical: the height decides.
        let tall = stamp_view_rect((100.0, 100.0), (105.0, 200.0), PAGE, 2.0);
        assert_eq!(tall, rect(100.0, 100.0, 200.0, 100.0));
        // Up and to the left, the press stays the opposite corner.
        let up_left = stamp_view_rect((300.0, 300.0), (100.0, 290.0), PAGE, 2.0);
        assert_eq!(up_left, rect(100.0, 200.0, 200.0, 100.0));
    }

    #[test]
    fn a_stamp_larger_than_the_page_shrinks_without_distortion() {
        let small_page = (100.0, 100.0);
        let placed = stamp_view_rect((0.0, 0.0), (90.0, 90.0), small_page, 4.0);
        assert_eq!(placed, rect(0.0, 0.0, 100.0, 25.0));
    }

    #[test]
    fn resizing_keeps_the_centre_and_stops_before_vanishing() {
        let start = rect(200.0, 200.0, 100.0, 50.0);
        assert_eq!(scaled_stamp(start, 2.0, PAGE), rect(150.0, 175.0, 200.0, 100.0));
        let tiny = scaled_stamp(start, 0.001, PAGE);
        assert_eq!((tiny.width, tiny.height), (10.0, 5.0));
        // Already below the limit: shrinking further does nothing.
        assert_eq!(scaled_stamp(rect(5.0, 5.0, 4.0, 2.0), 0.5, PAGE), rect(5.0, 5.0, 4.0, 2.0));
    }
}
