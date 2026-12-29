//! Laying out the text of a box: lines, and in each line the pieces that
//! look alike, with their positions.
//!
//! Shared by the writer, the on-screen preview and the typing box (which
//! also asks where the caret goes), so all three show the same thing.

use std::ops::Range;

use pdf_core::{TextLook, TextRun};

use crate::free_text::FREE_TEXT_PADDING;
use crate::text_face::{line_pitch, TextFace};

/// How far a selected line break sticks out, in ems: enough to be seen.
const SELECTED_BREAK: f64 = 0.3;

/// Rounding slack when deciding whether a word still fits.
const SLACK: f64 = 1e-6;

/// A stretch of a line in one look. Positions are in points from the left
/// edge of the text (inside the padding).
#[derive(Debug, Clone, PartialEq)]
pub struct TextPiece {
    /// Bytes of the text it shows.
    pub range: Range<usize>,
    /// Which of the runs it belongs to.
    pub run: usize,
    pub x: f64,
    pub width: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextLine {
    /// Bytes of the text on this line, the spaces it was broken at included
    /// and a line break excluded.
    pub range: Range<usize>,
    /// What is drawn: everything but trailing spaces.
    pub pieces: Vec<TextPiece>,
    /// Where the caret goes before each character, and after the last.
    stops: Vec<(usize, f64)>,
}

impl TextLine {
    /// Where the caret goes at `offset` (within the line's range).
    pub fn x_of(&self, offset: usize) -> f64 {
        let stop = self.stops.iter().find(|stop| stop.0 >= offset).or(self.stops.last());
        stop.map_or(0.0, |stop| stop.1)
    }
}

/// Text laid out in a box of some width.
#[derive(Debug, Clone, PartialEq)]
pub struct TextLayout {
    pub lines: Vec<TextLine>,
    /// Distance between baselines, the same for the whole box.
    pub leading: f64,
    /// From the top of a line to its baseline.
    baseline: f64,
    font_size: f64,
}

struct Glyph {
    offset: usize,
    character: char,
    run: usize,
    advance: f64,
}

impl TextLayout {
    /// Lays out `text`, covered by `runs`, in a box `box_width` points wide:
    /// line breaks are kept, words wrap at spaces, and a word wider than the
    /// box is split rather than left to overflow. `face` gives the typeface
    /// of a look; characters it lacks take the room of a "?".
    pub fn new(
        text: &str,
        runs: &[TextRun],
        font_size: f64,
        box_width: f64,
        face: impl Fn(&TextLook) -> TextFace,
    ) -> Self {
        let mut glyphs = Vec::with_capacity(text.len());
        let (mut ascent, mut descent) = (0.0_f64, 0.0_f64);
        let mut start = 0;
        for (index, run) in runs.iter().enumerate() {
            let face = face(&run.look);
            let extents = face.extents();
            ascent = ascent.max(extents.0);
            descent = descent.max(extents.1);
            let part = text.get(start..start + run.len).unwrap_or_default();
            let advances = face.advances(part);
            // Shown as "?", which is what the box will say if it stays so.
            let missing = advances.get(&'?').copied().unwrap_or(0.0);
            for (offset, character) in part.char_indices() {
                let advance = match character {
                    '\n' | '\r' => 0.0,
                    '\t' => advances.get(&' ').copied().unwrap_or(0.0),
                    _ => advances.get(&character).copied().unwrap_or(missing),
                };
                glyphs.push(Glyph {
                    offset: start + offset,
                    character,
                    run: index,
                    advance: advance * font_size / 1000.0,
                });
            }
            start += run.len;
        }
        let leading = line_pitch((ascent, descent), font_size);
        let available = (box_width - 2.0 * FREE_TEXT_PADDING).max(font_size);
        Self {
            lines: break_lines(&glyphs, text.len(), available),
            leading,
            // Each line is centred in its pitch.
            baseline: (leading - (ascent + descent) * font_size) / 2.0 + ascent * font_size,
            font_size,
        }
    }

    /// Height a box needs to show every line, padding included.
    pub fn height(&self) -> f64 {
        self.lines.len() as f64 * self.leading + 2.0 * FREE_TEXT_PADDING
    }

    /// Distance of a line's baseline from the top of the text.
    pub fn baseline(&self, line: usize) -> f64 {
        line as f64 * self.leading + self.baseline
    }

    /// The byte offset nearest to a point, measured from the text's top left.
    pub fn offset_at(&self, x: f64, y: f64) -> usize {
        let line = (y / self.leading).floor().max(0.0) as usize;
        let line = line.min(self.lines.len().saturating_sub(1));
        self.reachable_stops(line)
            .iter()
            .min_by(|one, other| (one.1 - x).abs().total_cmp(&(other.1 - x).abs()))
            .map_or(0, |stop| stop.0)
    }

    /// Line and distance from the left of the caret at `offset`.
    pub fn position_of(&self, offset: usize) -> (usize, f64) {
        let line = self.lines.iter().rposition(|line| line.range.start <= offset).unwrap_or(0);
        let x = self.lines.get(line).map_or(0.0, |line| line.x_of(offset));
        (line, x)
    }

    /// The offset one line up or down from `offset`; past the first or last
    /// line, the start or end of the text.
    pub fn offset_on_next_line(&self, offset: usize, down: bool) -> usize {
        let (line, x) = self.position_of(offset);
        let target = if down { line + 1 } else { line.wrapping_sub(1) };
        if target < self.lines.len() {
            self.offset_at(x, (target as f64 + 0.5) * self.leading)
        } else if down {
            self.lines.last().map_or(0, |line| line.range.end)
        } else {
            0
        }
    }

    /// Start or end of the line `offset` is on.
    pub fn line_edge(&self, offset: usize, end: bool) -> usize {
        let (line, _) = self.position_of(offset);
        let stops = self.reachable_stops(line);
        let stop = if end { stops.last() } else { stops.first() };
        stop.map_or(0, |stop| stop.0)
    }

    /// What to paint behind the selected `range`: line, left and width.
    pub fn selection(&self, range: Range<usize>) -> Vec<(usize, f64, f64)> {
        self.lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.range.start < range.end && line.range.end >= range.start)
            .map(|(index, line)| {
                let left = line.x_of(range.start.max(line.range.start));
                let mut right = line.x_of(range.end.min(line.range.end));
                if range.end > line.range.end && index + 1 < self.lines.len() {
                    right += SELECTED_BREAK * self.font_size;
                }
                (index, left, right - left)
            })
            .filter(|(_, _, width)| *width > 0.0)
            .collect()
    }

    /// The caret stops a click on `line` can reach. The end of a wrapped line
    /// *is* the start of the next one, where the caret would show.
    fn reachable_stops(&self, line: usize) -> &[(usize, f64)] {
        let Some(current) = self.lines.get(line) else {
            return &[];
        };
        let wrapped =
            self.lines.get(line + 1).is_some_and(|next| next.range.start == current.range.end);
        match current.stops.split_last() {
            Some((_, rest)) if wrapped && !rest.is_empty() => rest,
            _ => &current.stops,
        }
    }
}

fn break_lines(glyphs: &[Glyph], text_len: usize, available: f64) -> Vec<TextLine> {
    let offset = |index: usize| glyphs.get(index).map_or(text_len, |glyph| glyph.offset);
    let mut lines = Vec::new();
    let mut start = 0;
    let mut width = 0.0;
    // Just after the last space of the line: where it may be broken.
    let mut opportunity = None;
    let mut index = 0;
    while let Some(glyph) = glyphs.get(index) {
        match glyph.character {
            '\n' => {
                lines.push(line_of(&glyphs[start..index], offset(start)..offset(index)));
                start = index + 1;
                width = 0.0;
                opportunity = None;
            }
            // Spaces may hang over the edge; they are not drawn there.
            ' ' | '\t' => {
                width += glyph.advance;
                opportunity = Some(index + 1);
            }
            _ if width + glyph.advance > available + SLACK && index > start => {
                let at = opportunity.take().unwrap_or(index);
                lines.push(line_of(&glyphs[start..at], offset(start)..offset(at)));
                start = at;
                width = glyphs[start..index].iter().map(|glyph| glyph.advance).sum();
                continue; // the same character again, on the new line
            }
            _ => width += glyph.advance,
        }
        index += 1;
    }
    lines.push(line_of(&glyphs[start..], offset(start)..text_len));
    lines
}

fn line_of(glyphs: &[Glyph], range: Range<usize>) -> TextLine {
    let drawn = glyphs
        .iter()
        .rposition(|glyph| !matches!(glyph.character, ' ' | '\t' | '\r'))
        .map_or(0, |last| last + 1);
    let mut pieces: Vec<TextPiece> = Vec::new();
    let mut stops = Vec::with_capacity(glyphs.len() + 1);
    let mut x = 0.0;
    for (index, glyph) in glyphs.iter().enumerate() {
        stops.push((glyph.offset, x));
        if index < drawn {
            let end = glyph.offset + glyph.character.len_utf8();
            match pieces.last_mut().filter(|piece| piece.run == glyph.run) {
                Some(piece) => {
                    piece.range.end = end;
                    piece.width += glyph.advance;
                }
                None => pieces.push(TextPiece {
                    range: glyph.offset..end,
                    run: glyph.run,
                    x,
                    width: glyph.advance,
                }),
            }
        }
        x += glyph.advance;
    }
    stops.push((range.end, x));
    TextLine { range, pieces, stops }
}

#[cfg(test)]
mod tests {
    use pdf_core::{FontStyle, Rgb};

    use super::*;

    fn look(bold: bool) -> TextLook {
        TextLook {
            font: None,
            style: FontStyle { bold, italic: false },
            underline: false,
            color: Rgb::new(0, 0, 0),
        }
    }

    fn lay_out(text: &str, runs: &[TextRun], size: f64, width: f64) -> TextLayout {
        TextLayout::new(text, runs, size, width, |look| TextFace::built_in(look.style))
    }

    fn plain(text: &str, size: f64, width: f64) -> TextLayout {
        lay_out(text, &[TextRun { len: text.len(), look: look(false) }], size, width)
    }

    /// What each line draws.
    fn wrap(text: &str, size: f64, width: f64) -> Vec<String> {
        let drawn = |line: &TextLine| line.pieces.iter().map(|piece| &text[piece.range.clone()]).collect();
        plain(text, size, width).lines.iter().map(drawn).collect()
    }

    #[test]
    fn wrapping_breaks_at_spaces_keeps_line_breaks_and_splits_long_words() {
        // "Hello" is 22.78pt at 10pt, a space 2.78pt: two words need 48.34.
        let wide = 48.34 + 2.0 * FREE_TEXT_PADDING + 0.01;
        assert_eq!(wrap("Hello Hello", 10.0, wide), ["Hello Hello"]);
        assert_eq!(wrap("Hello Hello", 10.0, wide - 0.5), ["Hello", "Hello"]);

        // Explicit breaks survive, blank lines and spaces included.
        assert_eq!(wrap("one\n\ntwo   three\nfour ", 10.0, 400.0), ["one", "", "two   three", "four"]);
        assert_eq!(wrap("", 10.0, 100.0), [""]);

        // A word wider than the box is split, never left to overflow.
        let lines = wrap("WWWWWWWW", 10.0, 30.0 + 2.0 * FREE_TEXT_PADDING);
        assert_eq!(lines, ["WWW", "WWW", "WW"]);
        // Even an absurdly narrow box makes progress (one glyph per line).
        assert_eq!(wrap("ab", 10.0, 0.0), ["a", "b"]);
    }

    #[test]
    fn height_grows_by_one_leading_per_line() {
        assert_eq!(plain("", 10.0, 100.0).height(), 12.0 + 2.0 * FREE_TEXT_PADDING);
        assert_eq!(plain("a\nb\nc", 10.0, 100.0).height(), 36.0 + 2.0 * FREE_TEXT_PADDING);
    }

    #[test]
    fn runs_make_pieces_that_follow_one_another() {
        let runs = [
            TextRun { len: 3, look: look(false) },
            TextRun { len: 3, look: look(true) },
        ];
        let layout = lay_out("ab cde", &runs, 10.0, 200.0);
        let [first, second] = layout.lines[0].pieces.as_slice() else { panic!("{layout:?}") };
        assert_eq!((first.range.clone(), first.run, second.range.clone(), second.run), (0..3, 0, 3..6, 1));
        // The space between them is drawn, and each is as wide as its face.
        assert!((first.width - 13.9).abs() < 1e-9 && second.x == first.width, "{layout:?}");
        assert!((second.width - (5.56 + 6.11 + 5.56)).abs() < 1e-9);
    }

    #[test]
    fn the_caret_goes_where_the_text_is() {
        // Two wrapped lines and one after a break.
        let text = "Hello Hello\nñ";
        let layout = plain(text, 10.0, 30.0);
        let ranges: Vec<Range<usize>> = layout.lines.iter().map(|line| line.range.clone()).collect();
        assert_eq!(ranges, [0..6, 6..11, 12..14]);

        assert_eq!(layout.position_of(0), (0, 0.0));
        assert_eq!(layout.position_of(6), (1, 0.0));
        assert_eq!(layout.position_of(14).0, 2);
        // Clicking past a wrapped line stays on it, before the space.
        assert_eq!(layout.offset_at(500.0, 1.0), 5);
        assert_eq!(layout.offset_at(500.0, 13.0), 11);
        assert_eq!(layout.offset_at(-5.0, 500.0), 12);

        assert_eq!(layout.offset_on_next_line(2, true), 8);
        assert_eq!(layout.offset_on_next_line(8, false), 2);
        assert_eq!(layout.offset_on_next_line(2, false), 0);
        assert_eq!(layout.offset_on_next_line(12, true), 14);
        assert_eq!((layout.line_edge(8, false), layout.line_edge(8, true)), (6, 11));
        assert_eq!(layout.line_edge(2, true), 5);
    }

    #[test]
    fn a_selection_covers_its_part_of_every_line() {
        let layout = plain("ab\n\ncd", 10.0, 100.0);
        let selected = layout.selection(1..5);
        let lines: Vec<usize> = selected.iter().map(|part| part.0).collect();
        assert_eq!(lines, [0, 1, 2]);
        assert_eq!((selected[0].1, selected[2].1), (5.56, 0.0));
        assert_eq!(layout.selection(3..3), []);
    }
}
