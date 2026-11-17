//! Links as Poppler reports them, converted to the project's conventions,
//! and region rendering — both checked against `tests/corpus/links.pdf`.

use std::path::{Path, PathBuf};

use pdf_core::{LinkTarget, LinkView, PageRect, PdfDocument, PdfLink, Rotation};
use pdf_render::PopplerDocument;

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name)
}

fn open() -> PopplerDocument {
    PopplerDocument::open(&corpus("links.pdf")).unwrap()
}

/// The link of page 1 whose area starts at `(x, y)` (top-left, points).
fn link_at(links: &[PdfLink], x: f64, y: f64) -> &PdfLink {
    links
        .iter()
        .find(|link| (link.rect.x - x).abs() < 0.01 && (link.rect.y - y).abs() < 0.01)
        .unwrap_or_else(|| panic!("no link at ({x}, {y}) in {links:#?}"))
}

#[test]
fn every_link_of_a_page_is_listed_with_its_area_in_top_left_points() {
    let links = open().links(0).unwrap();
    assert_eq!(links.len(), 10, "{links:#?}");
    // /Rect [10 70 60 90] on a 100pt-high page → x 10, y 100-90 = 10.
    let first = link_at(&links, 10.0, 10.0);
    assert_eq!((first.rect.width, first.rect.height), (50.0, 20.0));
    // In the order the file lists them (the first link of page 1 comes first).
    assert_eq!(links[0].rect, first.rect);
    // Pages without links list none.
    assert!(open().links(1).unwrap().is_empty());
    assert!(open().links(9).is_err());
}

#[test]
fn internal_links_name_their_page_and_what_to_show_of_it() {
    let links = open().links(0).unwrap();
    let target = |x: f64, y: f64| link_at(&links, x, y).target.clone();

    // /XYZ 30 40: the point (30, 100-40 = 60) of page 2.
    assert_eq!(target(10.0, 10.0), LinkTarget::Page { page: 1, view: LinkView::At { x: 30.0, y: 60.0 } });
    // A *named* destination resolves through the name table, to page 3.
    assert_eq!(target(70.0, 10.0), LinkTarget::Page { page: 2, view: LinkView::At { x: 20.0, y: 50.0 } });
    // /Fit shows the whole page.
    assert_eq!(target(10.0, 40.0), LinkTarget::Page { page: 1, view: LinkView::WholePage });
    // /FitH 25: only the top edge is named — y = 100-25, x is free.
    assert_eq!(target(70.0, 40.0), LinkTarget::Page { page: 2, view: LinkView::At { x: 0.0, y: 75.0 } });
    // /XYZ null null null names no position at all.
    assert_eq!(target(130.0, 40.0), LinkTarget::Page { page: 1, view: LinkView::Top });
    // /XYZ null 70 null: a top without a left — the bit that tells them
    // apart is the one this module reads out of a C bitfield.
    assert_eq!(target(130.0, 70.0), LinkTarget::Page { page: 1, view: LinkView::At { x: 0.0, y: 30.0 } });
}

#[test]
fn web_links_are_returned_as_written_and_other_actions_are_not_followable() {
    let links = open().links(0).unwrap();
    assert_eq!(
        link_at(&links, 130.0, 10.0).target,
        LinkTarget::Uri("https://example.org/a?b=1".to_owned())
    );
    // A Launch action is listed (so the area can be told from text) but
    // carries no target we would follow.
    assert_eq!(link_at(&links, 10.0, 70.0).target, LinkTarget::Other);
    // A jump to a named destination nobody defined is *not* the same thing:
    // it is a link within the document that leads nowhere, and says which
    // name it was looking for.
    assert_eq!(link_at(&links, 193.0, 0.0).target, LinkTarget::Unresolved("nowhere".to_owned()));
}

#[test]
fn a_destination_on_a_sideways_page_shows_the_page_instead_of_a_wrong_point() {
    let links = open().links(0).unwrap();
    // The link to page 4 (stored /Rotate 90) names (10, 20), a point in the
    // unrotated space that cannot be placed without the stored turn.
    assert_eq!(
        link_at(&links, 70.0, 70.0).target,
        LinkTarget::Page { page: 3, view: LinkView::Top }
    );
    // And the link *on* that page leads back to page 1 as usual — and its
    // area is already in the displayed (turned) page: /Rect [10 10 50 40]
    // on the unrotated 200x100 page is 30x40 at (10, 10) on the 100x200
    // page as shown.
    let turned = open().links(3).unwrap();
    assert_eq!(turned.len(), 1);
    assert_eq!(turned[0].rect, PageRect { x: 10.0, y: 10.0, width: 30.0, height: 40.0 });
    assert_eq!(turned[0].target, LinkTarget::Page { page: 0, view: LinkView::WholePage });
}

fn is_all(pixels: &[u8], expected: [u8; 3]) -> bool {
    pixels.chunks_exact(4).all(|pixel| pixel[..3] == expected)
}

#[test]
fn a_region_renders_only_that_part_of_the_page() {
    let document = open();
    // Page 3 has a black 40x20 box at top-left (20, 70).
    let on_box = PageRect { x: 20.0, y: 70.0, width: 40.0, height: 20.0 };
    let region = document.render_region(2, on_box, 2.0, Rotation::R0).unwrap();
    assert_eq!((region.width, region.height), (80, 40));
    assert!(is_all(&region.pixels, [0, 0, 0]), "the box fills the region");

    // Beside it: white, and the surface is the region's size, not the page's.
    let beside = PageRect { x: 100.0, y: 0.0, width: 30.0, height: 15.0 };
    let region = document.render_region(2, beside, 1.0, Rotation::R0).unwrap();
    assert_eq!((region.width, region.height), (30, 15));
    assert!(is_all(&region.pixels, [255, 255, 255]));

    // A region hanging over the page's edge is clamped to it.
    let over = PageRect { x: 180.0, y: 90.0, width: 100.0, height: 100.0 };
    let region = document.render_region(2, over, 1.0, Rotation::R0).unwrap();
    assert_eq!((region.width, region.height), (20, 10));
    // One that misses the page entirely is an error, not an empty image.
    let missed = PageRect { x: 500.0, y: 500.0, width: 10.0, height: 10.0 };
    assert!(document.render_region(2, missed, 1.0, Rotation::R0).is_err());
    assert!(document.render_region(9, on_box, 1.0, Rotation::R0).is_err());
}

#[test]
fn a_region_is_cut_from_the_page_as_displayed_under_a_view_rotation() {
    let document = open();
    // Turned 90° clockwise the 200x100 page is 100x200 and its box (which
    // sat at (20,70)-(60,90)) lands at x = 100-90..100-70 = 10..30, y 20..60.
    let region = PageRect { x: 10.0, y: 20.0, width: 20.0, height: 40.0 };
    let rendered = document.render_region(2, region, 1.0, Rotation::R90).unwrap();
    assert_eq!((rendered.width, rendered.height), (20, 40));
    assert!(is_all(&rendered.pixels, [0, 0, 0]));

    // The region of a full-page render equals the same region rendered
    // alone — region rendering is a crop, not a different picture.
    for rotation in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
        let full = document.render_page(2, 3.0, rotation).unwrap();
        let (width, height) = rotation.apply_to_size((200.0, 100.0));
        let part = PageRect { x: 0.25 * width, y: 0.1 * height, width: 0.5 * width, height: 0.6 * height };
        let cut = document.render_region(2, part, 3.0, rotation).unwrap();
        let (left, top) = ((part.x * 3.0).round() as usize, (part.y * 3.0).round() as usize);
        for row in 0..cut.height as usize {
            let source = ((top + row) * full.width as usize + left) * 4;
            let own = row * cut.width as usize * 4;
            let len = cut.width as usize * 4;
            assert_eq!(&cut.pixels[own..own + len], &full.pixels[source..source + len], "{rotation:?} row {row}");
        }
    }
}
