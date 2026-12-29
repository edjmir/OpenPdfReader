//! What a highlight does to the page under it, as in the saved PDF: the two
//! colours multiply, so white paper takes the colour and black text stays
//! black. The interface can only lay a colour *over* the page, which washes
//! the text out; so the highlighted parts of the page are drawn here, from
//! the picture of the page. Pure functions, no UI state.

use pdf_core::{PageRect, Rgb};

use crate::render_worker::Picture;

/// A highlight on a page: its rectangles, as fractions of the page's width
/// and height as displayed, and its colour. Where its rectangles overlap it
/// counts once.
pub struct Ink {
    pub rects: Vec<PageRect>,
    pub color: Rgb,
}

/// A part of the page with its highlights on, and where it goes (fractions
/// of the page, on whole pixels of its picture).
pub struct Patch {
    pub place: PageRect,
    pub picture: Picture,
}

/// The highlighted parts of the `page`, one for each rectangle.
pub fn patches(page: &Picture, inks: &[Ink]) -> Vec<Patch> {
    let (across, down) = (f64::from(page.width()), f64::from(page.height()));
    inks.iter()
        .flat_map(|ink| &ink.rects)
        .filter_map(|rect| {
            let left = (rect.x * across).floor().max(0.0);
            let top = (rect.y * down).floor().max(0.0);
            let right = ((rect.x + rect.width) * across).ceil().min(across);
            let bottom = ((rect.y + rect.height) * down).ceil().min(down);
            if right <= left || bottom <= top {
                return None;
            }
            let place = PageRect {
                x: left / across,
                y: top / down,
                width: (right - left) / across,
                height: (bottom - top) / down,
            };
            let picture = patch(page, inks, [left, top, right, bottom].map(|side| side as u32));
            Some(Patch { place, picture })
        })
        .collect()
}

/// How much of the pixels `from..to` the span `start..end` covers, each.
fn coverage(from: u32, to: u32, start: f64, end: f64) -> Vec<f64> {
    (from..to)
        .map(|pixel| {
            let pixel = f64::from(pixel);
            (end.min(pixel + 1.0) - start.max(pixel)).clamp(0.0, 1.0)
        })
        .collect()
}

fn patch(page: &Picture, inks: &[Ink], [left, top, right, bottom]: [u32; 4]) -> Picture {
    let (width, height) = (page.width(), page.height());
    let mut picture = Picture::new(right - left, bottom - top);
    let across = (right - left) as usize;
    let pixels = picture.make_mut_slice();
    let rows = page.as_slice().chunks_exact(width as usize).skip(top as usize);
    for (to, from) in pixels.chunks_exact_mut(across).zip(rows) {
        to.copy_from_slice(&from[left as usize..right as usize]);
    }

    for ink in inks {
        let mut covered = vec![0.0f64; pixels.len()];
        let mut touched = false;
        for rect in &ink.rects {
            let (x, y) = (rect.x * f64::from(width), rect.y * f64::from(height));
            let columns = coverage(left, right, x, x + rect.width * f64::from(width));
            let rows = coverage(top, bottom, y, y + rect.height * f64::from(height));
            for (row, line) in rows.iter().zip(covered.chunks_exact_mut(across)) {
                if *row == 0.0 {
                    continue;
                }
                for (column, covered) in columns.iter().zip(line) {
                    *covered = covered.max(row * column);
                    touched |= *covered > 0.0;
                }
            }
        }
        if !touched {
            continue;
        }
        let color = [ink.color.r, ink.color.g, ink.color.b].map(|part| f64::from(part) / 255.0);
        for (pixel, covered) in pixels.iter_mut().zip(covered) {
            let part = |value: u8, color: f64| {
                (f64::from(value) * (1.0 - covered * (1.0 - color))).round() as u8
            };
            pixel.r = part(pixel.r, color[0]);
            pixel.g = part(pixel.g, color[1]);
            pixel.b = part(pixel.b, color[2]);
        }
    }
    picture
}

#[cfg(test)]
mod tests {
    use super::*;

    const YELLOW: Rgb = Rgb::new(255, 230, 0);

    fn page(pixels: &[[u8; 3]], width: u32) -> Picture {
        let bytes: Vec<u8> = pixels.iter().flat_map(|[r, g, b]| [*r, *g, *b, 255]).collect();
        Picture::clone_from_slice(&bytes, width, pixels.len() as u32 / width)
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> PageRect {
        PageRect { x, y, width, height }
    }

    fn colors(patch: &Patch) -> Vec<[u8; 3]> {
        patch.picture.as_slice().iter().map(|pixel| [pixel.r, pixel.g, pixel.b]).collect()
    }

    #[test]
    fn black_text_stays_black_and_paper_takes_the_colour() {
        let page = page(&[[255; 3], [0; 3], [128; 3], [255, 0, 0]], 4);
        let ink = Ink { rects: vec![rect(0.0, 0.0, 1.0, 1.0)], color: YELLOW };
        let patches = patches(&page, &[ink]);
        assert_eq!(patches.len(), 1);
        assert_eq!(colors(&patches[0]), [[255, 230, 0], [0, 0, 0], [128, 115, 0], [255, 0, 0]]);
    }

    #[test]
    fn a_patch_lies_on_whole_pixels_and_its_edges_are_partly_covered() {
        // From 1.5 to 3 of 4 pixels across, the lower of two rows.
        let page = page(&[[255; 3]; 8], 4);
        let ink = Ink { rects: vec![rect(0.375, 0.5, 0.375, 0.5)], color: Rgb::new(0, 0, 0) };
        let patches = patches(&page, &[ink]);
        assert_eq!(patches[0].place, rect(0.25, 0.5, 0.5, 0.5));
        assert_eq!(colors(&patches[0]), [[128; 3], [0; 3]]);
    }

    #[test]
    fn highlights_multiply_with_each_other_but_not_with_themselves() {
        let whole = || rect(0.0, 0.0, 1.0, 1.0);
        let twice = Ink { rects: vec![whole(), whole()], color: YELLOW };
        let other = Ink { rects: vec![whole()], color: Rgb::new(128, 255, 255) };
        let paper = page(&[[255; 3]], 1);
        for patch in patches(&paper, &[twice, other]) {
            assert_eq!(colors(&patch), [[128, 230, 0]], "in whichever is on top");
        }
    }

    #[test]
    fn nothing_outside_the_page_is_drawn() {
        let ink = Ink { rects: vec![rect(1.2, 0.0, 0.5, 1.0), rect(0.5, -1.0, 2.0, 1.5)], color: YELLOW };
        let patches = patches(&page(&[[255; 3]; 16], 4), &[ink]);
        assert_eq!(patches.len(), 1);
        assert_eq!(patches[0].place, rect(0.5, 0.0, 0.5, 0.5));
    }
}
