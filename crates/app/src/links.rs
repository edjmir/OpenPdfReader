//! Following links: what a destination preview shows, where a click lands,
//! and which web addresses may be opened.
//!
//! Pure functions and one process launch — no UI types — so the rules can be
//! tested without a window. `bindings.rs` does the wiring.

use pdf_core::{LinkView, PageRect, Rotation};

use crate::LinkProblem;

/// Size (logical pixels) of the box a destination preview is shown in.
pub const PREVIEW_WIDTH: f64 = 420.0;
pub const PREVIEW_HEIGHT: f64 = 190.0;
/// The largest box when a link asks for the whole page (`/Fit`).
pub const PAGE_PREVIEW_LIMIT: (f64, f64) = (420.0, 300.0);

/// Previews are rendered at the reading zoom, but never smaller than this
/// (unreadable) or larger than that (slow, and pointlessly sharp).
const MIN_PREVIEW_SCALE: f64 = 1.0;
const MAX_PREVIEW_SCALE: f64 = 2.0;

/// The smallest scale at which a whole page is still worth showing in the
/// preview box. A 16:9 slide fits at about 0.9 and reads fine; an A4 page
/// would be shrunk to a third, where nothing can be read — a window onto
/// its top is more useful there.
const MIN_WHOLE_PAGE_SCALE: f64 = 0.55;

/// A destination this close to (or above) the top edge of its page means
/// "go to that page", not "go to that spot": LaTeX/Beamer put every slide's
/// anchor a point or two above the top edge.
const TOP_EDGE: f64 = 1.0;

/// Context shown left of and above the destination point, in points: the
/// point usually sits at a line's top-left, and a preview that starts exactly
/// there looks cropped.
const LEFT_CONTEXT: f64 = 8.0;
const TOP_CONTEXT: f64 = 14.0;

/// What to render for a destination preview.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreviewGeometry {
    /// The part of the destination page to show: points, top-left origin,
    /// in the page as displayed under its own view rotation.
    pub region: PageRect,
    /// Pixels per point to render it at.
    pub scale: f64,
}

/// The part of a destination page a preview should show.
///
/// `page_size` is the page's unrotated size, `rotation` the view rotation
/// it is currently shown under, `view_scale` the reading zoom.
pub fn preview_geometry(
    page_size: (f64, f64),
    rotation: Rotation,
    view: LinkView,
    view_scale: f64,
) -> PreviewGeometry {
    let (view_width, view_height) = rotation.apply_to_size(page_size);

    // A page-level destination ("Fit", no position, or a point on the top
    // edge): the whole page, shrunk (or grown, a little) to fit the box —
    // when that is still readable. Otherwise the top of the page, below.
    let (_, anchor_y) = anchor_in_view(page_size, rotation, view);
    let page_level = matches!(view, LinkView::WholePage | LinkView::Top) || anchor_y <= TOP_EDGE;
    if page_level {
        let scale = (PAGE_PREVIEW_LIMIT.0 / view_width)
            .min(PAGE_PREVIEW_LIMIT.1 / view_height)
            .min(MAX_PREVIEW_SCALE);
        if scale >= MIN_WHOLE_PAGE_SCALE {
            return PreviewGeometry {
                region: PageRect { x: 0.0, y: 0.0, width: view_width, height: view_height },
                scale,
            };
        }
    }

    // Otherwise a box-sized window onto the page, starting at the point.
    let scale = view_scale.clamp(MIN_PREVIEW_SCALE, MAX_PREVIEW_SCALE);
    let width = (PREVIEW_WIDTH / scale).min(view_width);
    let height = (PREVIEW_HEIGHT / scale).min(view_height);
    let (anchor_x, anchor_y) = anchor_in_view(page_size, rotation, view);
    let x = if anchor_x <= 0.5 { 0.0 } else { anchor_x - LEFT_CONTEXT };
    let y = if anchor_y <= 0.5 { 0.0 } else { anchor_y - TOP_CONTEXT };
    PreviewGeometry {
        // Shifted back inside the page rather than clipped, so the preview
        // is always a full box where the page has room for one.
        region: PageRect {
            x: x.clamp(0.0, (view_width - width).max(0.0)),
            y: y.clamp(0.0, (view_height - height).max(0.0)),
            width,
            height,
        },
        scale,
    }
}

/// How far down the destination page (view space, points) a jump should
/// start: the link's point, or 0 for a page-level destination.
pub fn jump_offset(page_size: (f64, f64), rotation: Rotation, view: LinkView) -> f64 {
    anchor_in_view(page_size, rotation, view).1
}

/// The destination point mapped from the page's stored space into the
/// space it is displayed in under `rotation`; the page's origin when the
/// link names no point.
fn anchor_in_view(page_size: (f64, f64), rotation: Rotation, view: LinkView) -> (f64, f64) {
    match view {
        LinkView::At { x, y } => {
            let point = rotation.apply_to_rect(PageRect { x, y, width: 0.0, height: 0.0 }, page_size);
            (point.x, point.y)
        }
        LinkView::Top | LinkView::WholePage => (0.0, 0.0),
    }
}

/// Longest address that will be opened: far beyond any real link, short of
/// anything built to overflow something.
const MAX_URI_LENGTH: usize = 2048;

/// The schemes a link may open. A PDF can put *any* address in a link —
/// `file:`, `javascript:`, a custom scheme a program on this machine
/// handles — and a click must never run what the document's author chose.
/// Web and mail links are what readers expect to work.
const OPENABLE_SCHEMES: [&str; 3] = ["http", "https", "mailto"];

/// `uri` ready to open, or why it will not be, with its
/// scheme if that is the reason.
pub fn openable_uri(uri: &str) -> Result<&str, (LinkProblem, String)> {
    let refused = |problem| Err((problem, String::new()));
    let uri = uri.trim();
    if uri.is_empty() {
        return refused(LinkProblem::NoAddress);
    }
    if uri.len() > MAX_URI_LENGTH {
        return refused(LinkProblem::Long);
    }
    if uri.chars().any(|character| character.is_whitespace() || character.is_control()) {
        return refused(LinkProblem::Malformed);
    }
    let scheme = uri
        .split_once(':')
        .map(|(scheme, _)| scheme.to_ascii_lowercase())
        .unwrap_or_default();
    if OPENABLE_SCHEMES.contains(&scheme.as_str()) {
        Ok(uri)
    } else if scheme.is_empty() {
        refused(LinkProblem::NoScheme)
    } else {
        Err((LinkProblem::Scheme, scheme))
    }
}

/// Hands `uri` to the desktop's default handler. `uri` must have passed
/// [`openable_uri`] — in particular it starts with a letter, so it can never
/// be read as an option by the program it is passed to.
pub fn open_uri(uri: &str) -> std::io::Result<()> {
    open_with_desktop(uri.as_ref())
}

/// Shows a folder in the file manager. Only for folders the app itself
/// knows: a document has no say in this.
pub fn open_folder(folder: &std::path::Path) -> std::io::Result<()> {
    if !folder.is_dir() {
        return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
    }
    open_with_desktop(folder.as_os_str())
}

fn open_with_desktop(what: &std::ffi::OsStr) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(windows)]
    let mut command = {
        let mut command = std::process::Command::new("rundll32");
        command.arg("url.dll,FileProtocolHandler");
        command
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut command = std::process::Command::new("xdg-open");

    let mut child = command.arg(what).spawn()?;
    // Reap it when it exits (the opener hands off and returns at once), so
    // it does not linger as a zombie for the life of the app.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: (f64, f64) = (600.0, 800.0);

    #[test]
    fn a_point_destination_shows_a_box_sized_window_starting_just_above_it() {
        // Reading at 100% (below the preview floor of 1.0 → 1.0 anyway).
        let geometry = preview_geometry(PAGE, Rotation::R0, LinkView::At { x: 100.0, y: 300.0 }, 1.0);
        assert_eq!(geometry.scale, 1.0);
        assert_eq!(geometry.region, PageRect { x: 92.0, y: 286.0, width: 420.0, height: 190.0 });

        // At the left edge there is nothing to show to the left.
        let geometry = preview_geometry(PAGE, Rotation::R0, LinkView::At { x: 0.0, y: 300.0 }, 1.0);
        assert_eq!(geometry.region.x, 0.0);
    }

    #[test]
    fn the_window_is_pulled_back_inside_the_page_instead_of_being_cut() {
        // Near the bottom-right corner: still a full box, ending at the edge.
        let geometry = preview_geometry(PAGE, Rotation::R0, LinkView::At { x: 590.0, y: 790.0 }, 1.0);
        assert_eq!(geometry.region, PageRect { x: 180.0, y: 610.0, width: 420.0, height: 190.0 });

        // A page smaller than the box is shown entire.
        let geometry = preview_geometry((200.0, 100.0), Rotation::R0, LinkView::At { x: 50.0, y: 50.0 }, 1.0);
        assert_eq!(geometry.region, PageRect { x: 0.0, y: 0.0, width: 200.0, height: 100.0 });
    }

    #[test]
    fn the_preview_scale_follows_the_reading_zoom_within_limits() {
        let at = LinkView::At { x: 100.0, y: 300.0 };
        assert_eq!(preview_geometry(PAGE, Rotation::R0, at, 0.3).scale, 1.0);
        assert_eq!(preview_geometry(PAGE, Rotation::R0, at, 1.5).scale, 1.5);
        let zoomed = preview_geometry(PAGE, Rotation::R0, at, 5.0);
        assert_eq!(zoomed.scale, 2.0);
        // Twice the scale, half the points: the box stays the same size.
        assert_eq!((zoomed.region.width, zoomed.region.height), (210.0, 95.0));
    }

    #[test]
    fn a_page_level_destination_shows_the_top_or_the_whole_page() {
        // A tall text page cannot be shown whole at a readable size: its top.
        let top = preview_geometry(PAGE, Rotation::R0, LinkView::Top, 1.0);
        assert_eq!(top.region, PageRect { x: 0.0, y: 0.0, width: 420.0, height: 190.0 });
        let fit = preview_geometry(PAGE, Rotation::R0, LinkView::WholePage, 1.0);
        assert_eq!(fit.region, top.region);

        // /Fit on a 4:3 slide: the whole thing, scaled into 420x300.
        let slide = preview_geometry((400.0, 300.0), Rotation::R0, LinkView::WholePage, 2.0);
        assert_eq!(slide.region, PageRect { x: 0.0, y: 0.0, width: 400.0, height: 300.0 });
        assert!((slide.scale - 1.0).abs() < 1e-9, "300pt tall into 300px: {}", slide.scale);
        // A destination on a slide's top edge (what Beamer writes for every
        // slide: a point a hair above it) is a jump to that slide — the whole
        // slide, not a corner of it. The same point on an A4 page is not.
        let beamer = preview_geometry((454.0, 283.0), Rotation::R0, LinkView::At { x: 27.0, y: -1.0 }, 2.0);
        assert_eq!(beamer.region, PageRect { x: 0.0, y: 0.0, width: 454.0, height: 283.0 });
        assert!(beamer.scale > 0.9 && beamer.scale < 1.0, "{}", beamer.scale);
        let a4 = preview_geometry(PAGE, Rotation::R0, LinkView::At { x: 27.0, y: -1.0 }, 1.0);
        assert_eq!(a4.region.height, 190.0);
        // A point further down a slide is a spot on it: a window there.
        let spot = preview_geometry((454.0, 283.0), Rotation::R0, LinkView::At { x: 27.0, y: 200.0 }, 2.0);
        assert_eq!(spot.region, PageRect { x: 19.0, y: 186.0, width: 210.0, height: 95.0 });
        // A small page is not blown up past the cap.
        let small = preview_geometry((100.0, 50.0), Rotation::R0, LinkView::WholePage, 1.0);
        assert_eq!(small.scale, 2.0);
    }

    #[test]
    fn a_turned_page_is_previewed_and_jumped_to_in_its_displayed_space() {
        // (30, 60) on a 200x100 page, turned a quarter clockwise, is at
        // (100-60, 30) = (40, 30) of the 100x200 view.
        let at = LinkView::At { x: 30.0, y: 60.0 };
        assert_eq!(jump_offset((200.0, 100.0), Rotation::R90, at), 30.0);
        assert_eq!(jump_offset((200.0, 100.0), Rotation::R0, at), 60.0);
        // Page-level destinations start at the top.
        assert_eq!(jump_offset((200.0, 100.0), Rotation::R90, LinkView::Top), 0.0);
        assert_eq!(jump_offset((200.0, 100.0), Rotation::R90, LinkView::WholePage), 0.0);

        let geometry = preview_geometry((200.0, 100.0), Rotation::R90, at, 2.0);
        // The view is 100 wide: the window can be no wider.
        assert_eq!(geometry.region.width, 100.0);
        assert_eq!(geometry.region.x, 0.0);
    }

    #[test]
    fn only_web_and_mail_links_are_ever_opened() {
        for good in ["https://example.org/a?b=1&c=2#d", "HTTP://EXAMPLE.ORG", "mailto:someone@example.org", "  https://example.org/ "] {
            assert_eq!(openable_uri(good), Ok(good.trim()), "{good}");
        }
        for (bad, why) in [
            ("file:///etc/passwd", LinkProblem::Scheme),
            ("javascript:alert(1)", LinkProblem::Scheme),
            ("ftp://example.org/x", LinkProblem::Scheme),
            ("smb://host/share", LinkProblem::Scheme),
            ("steam://run/1", LinkProblem::Scheme),
            ("-rf", LinkProblem::NoScheme),
            ("example.org/page", LinkProblem::NoScheme),
            ("", LinkProblem::NoAddress),
            ("https://example.org/a b", LinkProblem::Malformed),
            ("https://example.org/a\nb", LinkProblem::Malformed),
        ] {
            let (problem, scheme) = openable_uri(bad).unwrap_err();
            assert_eq!(problem, why, "{bad}");
            assert!(bad.starts_with(&scheme), "{bad}: {scheme}");
        }
        assert!(openable_uri(&format!("https://example.org/{}", "a".repeat(3000))).is_err());
        // Whatever passes can never start with '-', so it cannot be taken
        // for an option by the program it is handed to.
        assert!(!openable_uri("https://x").unwrap().starts_with('-'));
    }
}
