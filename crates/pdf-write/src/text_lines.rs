//! Where everything on a page is, glyph by glyph, and how to change some of
//! them without disturbing the others.
//!
//! [`Layout::read`] follows the operators of a content stream the way a viewer
//! does and notes the place of each glyph. [`LineChange::plan`] says what has to
//! follow a change: the rest of *that line*, up to the end of its column or table
//! cell, wherever in the stream it is drawn. [`LineChange::write`] writes the
//! operators that change. Those that show nothing that changed stay as they are; in the
//! others, what was not edited keeps its codes and its spacing, and is moved with
//! one more number in its `TJ`. The operators that place text are never touched,
//! so a line cannot drag another along.

use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;

use lopdf::content::Operation;
use lopdf::{Object, StringFormat};
use pdf_core::{PageRect, TextAlignment};

use crate::annotations::PageFrame;
use crate::content_stream::PICTURE;
use crate::font_facts::FontFacts;
use crate::text_align::{Scene, Segment};
use crate::UnsafeEdit;

type Matrix = [f64; 6];
type Point = (f64, f64);
const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// `first`, then `second`.
fn multiply(first: Matrix, second: Matrix) -> Matrix {
    let [a, b, c, d, e, f] = first;
    let [g, h, i, j, k, l] = second;
    [a * g + b * i, a * h + b * j, c * g + d * i, c * h + d * j, e * g + f * i + k, e * h + f * j + l]
}

fn apply(matrix: Matrix, (x, y): Point) -> Point {
    let [a, b, c, d, e, f] = matrix;
    (a * x + c * y + e, b * x + d * y + f)
}

fn number(object: Option<&Object>) -> Option<f64> {
    match object? {
        Object::Integer(value) => Some(*value as f64),
        Object::Real(value) => Some(f64::from(*value)),
        _ => None,
    }
}

fn numbers<const N: usize>(operation: &Operation) -> Option<[f64; N]> {
    let mut out = [0.0; N];
    for (index, value) in out.iter_mut().enumerate() {
        *value = number(operation.operands.get(index))?;
    }
    Some(out)
}

/// One part of what a `Tj` or `TJ` shows, in order.
pub(crate) enum Item {
    Glyph(Glyph),
    /// A number of a `TJ`, and how far it moves the pen.
    Move { value: f64, advance: f64 },
}

pub(crate) struct Glyph {
    pub(crate) code: Vec<u8>,
    pub(crate) text: String,
    /// Where the pen is before it, along the line of text and in its units.
    pen: f64,
    /// How far it moves the pen, spacing included.
    advance: f64,
    /// Without the spacing.
    width: f64,
}

/// An operator that shows text.
pub(crate) struct Show {
    /// Its index among the operators of the stream.
    pub(crate) index: usize,
    pub(crate) font: Vec<u8>,
    /// The `Tf` in force.
    pub(crate) font_index: usize,
    pub(crate) size: f64,
    pub(crate) items: Vec<Item>,
    format: StringFormat,
    /// Thousandths of an em to units of the line of text.
    unit: f64,
    character_spacing: f64,
    word_spacing: f64,
    stretch: f64,
    rise: f64,
    mode: i64,
    /// From the units of the line of text to those of the stream.
    matrix: Matrix,
    /// The text was placed anew since the operator before.
    placed: bool,
    /// The widths of its font, and so the place of its glyphs, are known.
    known: bool,
    clip: Option<Bounds>,
    /// The marked content it is in, if that says what its text is.
    spoken: Option<usize>,
}

impl Show {
    pub(crate) fn glyphs(&self) -> impl Iterator<Item = (usize, &Glyph)> {
        self.items.iter().enumerate().filter_map(|(index, item)| match item {
            Item::Glyph(glyph) => Some((index, glyph)),
            Item::Move { .. } => None,
        })
    }

    fn glyph(&self, item: usize) -> Option<&Glyph> {
        match self.items.get(item) {
            Some(Item::Glyph(glyph)) => Some(glyph),
            _ => None,
        }
    }

    /// The place of the pen `along` this line.
    fn point(&self, along: f64) -> Point {
        apply(self.matrix, (along, self.rise))
    }

    /// How long a unit of the line is in those of the stream.
    fn scale(&self) -> f64 {
        self.matrix[0].hypot(self.matrix[1])
    }

    /// The height of its letters in the units of the stream.
    fn em(&self) -> f64 {
        (self.size * self.matrix[2].hypot(self.matrix[3])).abs()
    }

    /// How far a code of `width` thousandths moves the pen.
    pub(crate) fn advance(&self, code: &[u8], width: f64) -> f64 {
        let word = if code == b" " { self.word_spacing } else { 0.0 };
        width * self.unit + (self.character_spacing + word) * self.stretch
    }
}

/// Left, bottom, right and top.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Bounds(pub(crate) [f64; 4]);

impl Bounds {
    pub(crate) fn of(points: &[Point]) -> Self {
        let mut out = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        for &(x, y) in points {
            out = [out[0].min(x), out[1].min(y), out[2].max(x), out[3].max(y)];
        }
        Self(out)
    }

    fn corners(self) -> [Point; 4] {
        let [x0, y0, x1, y1] = self.0;
        [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
    }

    fn within(self, other: Self) -> Self {
        let ([a, b, c, d], [e, f, g, h]) = (self.0, other.0);
        Self([a.max(e), b.max(f), c.min(g), d.min(h)])
    }

    /// Between their centres.
    pub(crate) fn distance(self, other: Self) -> f64 {
        let ([a, b, c, d], [e, f, g, h]) = (self.0, other.0);
        ((a + c - e - g) / 2.0).hypot((b + d - f - h) / 2.0)
    }

    /// Whether they share more than an edge.
    fn touches(self, other: Self, slack: f64) -> bool {
        let [x0, y0, x1, y1] = self.within(other).0;
        x1 - x0 > slack && y1 - y0 > slack
    }
}

/// Something drawn that is not text.
struct Graphic {
    /// The operators that make it, the one that paints it last.
    operators: RangeInclusive<usize>,
    points: Vec<Point>,
    /// From the units it is drawn in to those of the stream.
    matrix: Matrix,
    /// A path, whose points can be moved one by one.
    path: bool,
}

/// Marked content that says what the text in it is (`/ActualText`).
struct Spoken {
    index: usize,
    text: String,
}

/// All that a content stream draws.
#[derive(Default)]
pub(crate) struct Layout {
    pub(crate) shows: Vec<Show>,
    graphics: Vec<Graphic>,
    spoken: Vec<Spoken>,
}

#[derive(Clone)]
struct State {
    matrix: Matrix,
    font: Option<(Vec<u8>, usize)>,
    size: f64,
    character_spacing: f64,
    word_spacing: f64,
    stretch: f64,
    leading: f64,
    rise: f64,
    mode: i64,
    clip: Option<Bounds>,
}

impl Layout {
    /// Follows `operations`. `object` gives the outline of what `Do` draws.
    pub(crate) fn read(
        operations: &[Operation],
        fonts: &HashMap<Vec<u8>, FontFacts>,
        object: impl Fn(&[u8]) -> Option<Vec<Point>>,
    ) -> Self {
        let mut layout = Self::default();
        let mut state = State {
            matrix: IDENTITY,
            font: None,
            size: 0.0,
            character_spacing: 0.0,
            word_spacing: 0.0,
            stretch: 1.0,
            leading: 0.0,
            rise: 0.0,
            mode: 0,
            clip: None,
        };
        let mut saved = Vec::new();
        let mut line = IDENTITY;
        let mut pen = 0.0;
        let mut known = true;
        let mut placed = true;
        let mut path: Option<(usize, Vec<Point>)> = None;
        let mut clips = false;
        let mut marked: Vec<Option<usize>> = Vec::new();

        for (index, operation) in operations.iter().enumerate() {
            let name = operation.operator.as_str();
            let mut new_line = |line: &mut Matrix, x: f64, y: f64| {
                *line = multiply([1.0, 0.0, 0.0, 1.0, x, y], *line);
                (pen, known, placed) = (0.0, true, true);
            };
            match name {
                "q" => saved.push(state.clone()),
                "Q" => state = saved.pop().unwrap_or(state),
                "cm" => {
                    if let Some(matrix) = numbers::<6>(operation) {
                        state.matrix = multiply(matrix, state.matrix);
                    }
                }
                "BT" => {
                    line = IDENTITY;
                    new_line(&mut line, 0.0, 0.0);
                }
                "Tm" => {
                    if let Some(matrix) = numbers::<6>(operation) {
                        line = matrix;
                        new_line(&mut line, 0.0, 0.0);
                    }
                }
                "Td" | "TD" => {
                    if let Some([x, y]) = numbers::<2>(operation) {
                        if name == "TD" {
                            state.leading = -y;
                        }
                        new_line(&mut line, x, y);
                    }
                }
                "T*" => new_line(&mut line, 0.0, -state.leading),
                "Tf" => {
                    state.font = match operation.operands.first() {
                        Some(Object::Name(name)) => Some((name.clone(), index)),
                        _ => None,
                    };
                    state.size = number(operation.operands.get(1)).unwrap_or(0.0);
                }
                "Tc" => state.character_spacing = number(operation.operands.first()).unwrap_or(0.0),
                "Tw" => state.word_spacing = number(operation.operands.first()).unwrap_or(0.0),
                "Tz" => state.stretch = number(operation.operands.first()).unwrap_or(100.0) / 100.0,
                "TL" => state.leading = number(operation.operands.first()).unwrap_or(0.0),
                "Ts" => state.rise = number(operation.operands.first()).unwrap_or(0.0),
                "Tr" => state.mode = number(operation.operands.first()).unwrap_or(0.0) as i64,
                "Tj" | "TJ" | "'" | "\"" => {
                    if name == "\"" {
                        if let Some([word, character]) = numbers::<2>(operation) {
                            (state.word_spacing, state.character_spacing) = (word, character);
                        }
                    }
                    if name == "'" || name == "\"" {
                        new_line(&mut line, 0.0, -state.leading);
                    }
                    let Some((font, font_index)) = state.font.clone() else {
                        known = false;
                        continue;
                    };
                    let mut show = Show {
                        index,
                        font_index,
                        size: state.size,
                        items: Vec::new(),
                        format: StringFormat::Literal,
                        unit: state.size * state.stretch / 1000.0,
                        character_spacing: state.character_spacing,
                        word_spacing: state.word_spacing,
                        stretch: state.stretch,
                        rise: state.rise,
                        mode: state.mode,
                        matrix: multiply(line, state.matrix),
                        placed,
                        known,
                        clip: state.clip,
                        spoken: marked.iter().rev().find_map(|&spoken| spoken),
                        font,
                    };
                    placed = false;
                    let single = std::slice::from_ref(operation.operands.last().unwrap_or(&Object::Null));
                    let parts = match operation.operands.first() {
                        Some(Object::Array(parts)) if name == "TJ" => parts.as_slice(),
                        _ => single,
                    };
                    let facts = fonts.get(&show.font);
                    for part in parts {
                        if let Some(value) = number(Some(part)) {
                            let advance = -value * show.unit;
                            show.items.push(Item::Move { value, advance });
                            pen += advance;
                        } else if let Object::String(bytes, format) = part {
                            show.format = *format;
                            let Some(facts) = facts else {
                                show.known = false;
                                continue;
                            };
                            for code in facts.codes(bytes) {
                                let width = facts.width(code);
                                show.known &= width.is_some();
                                let width = width.unwrap_or(0.0);
                                let advance = show.advance(code, width);
                                show.items.push(Item::Glyph(Glyph {
                                    code: code.to_vec(),
                                    text: facts.decode(code).unwrap_or_default(),
                                    pen,
                                    advance,
                                    width: width * show.unit,
                                }));
                                pen += advance;
                            }
                        }
                    }
                    known = show.known;
                    layout.shows.push(show);
                }
                "BMC" => marked.push(None),
                "BDC" => {
                    let text = match operation.operands.get(1) {
                        Some(Object::Dictionary(properties)) => match properties.get(b"ActualText") {
                            Ok(Object::String(text, _)) => Some(crate::forms::decode_pdf_string(text)),
                            _ => None,
                        },
                        _ => None,
                    };
                    marked.push(text.map(|text| {
                        layout.spoken.push(Spoken { index, text });
                        layout.spoken.len() - 1
                    }));
                }
                "EMC" => {
                    marked.pop();
                }
                "m" | "l" | "c" | "v" | "y" | "re" => {
                    let (_, points) = path.get_or_insert_with(|| (index, Vec::new()));
                    points.extend(path_points(operation).into_iter().map(|point| apply(state.matrix, point)));
                }
                "W" | "W*" => clips = true,
                "S" | "s" | "f" | "F" | "f*" | "B" | "B*" | "b" | "b*" | "n" => {
                    if let Some((start, points)) = path.take() {
                        if clips {
                            let area = Bounds::of(&points);
                            state.clip = Some(state.clip.map_or(area, |clip| clip.within(area)));
                        } else if name != "n" {
                            layout.graphics.push(Graphic {
                                operators: start..=index,
                                points,
                                matrix: state.matrix,
                                path: true,
                            });
                        }
                    }
                    clips = false;
                }
                "Do" | PICTURE => {
                    let outline = match operation.operands.first() {
                        Some(Object::Name(name)) => object(name),
                        _ => Some(Bounds([0.0, 0.0, 1.0, 1.0]).corners().to_vec()),
                    };
                    if let Some(points) = outline {
                        layout.graphics.push(Graphic {
                            operators: index..=index,
                            points: points.into_iter().map(|point| apply(state.matrix, point)).collect(),
                            matrix: state.matrix,
                            path: false,
                        });
                    }
                }
                _ => {}
            }
        }
        layout
    }

    /// The codes drawn with `font`.
    pub(crate) fn codes_of(&self, font: &[u8]) -> HashSet<Vec<u8>> {
        self.shows
            .iter()
            .filter(|show| show.font == font)
            .flat_map(|show| show.glyphs().map(|(_, glyph)| glyph.code.clone()))
            .collect()
    }

    /// Whether there is room for a space, or a line ends, between two glyphs.
    pub(crate) fn is_gap(&self, before: Place, after: Place) -> bool {
        let show = &self.shows[before.0];
        let Some((glyph, next)) = show.glyph(before.1).zip(self.place(after)) else { return true };
        let end = show.point(glyph.pen + glyph.width);
        (next.0 - end.0).hypot(next.1 - end.1) > 0.15 * show.em()
    }

    /// Where a glyph starts, in the units of the stream.
    pub(crate) fn place(&self, (show, item): Place) -> Option<Point> {
        let show = self.shows.get(show)?;
        Some(show.point(show.glyph(item)?.pen))
    }
}

/// The points a path operator names, control points included.
fn path_points(operation: &Operation) -> Vec<Point> {
    if operation.operator == "re" {
        let Some([x, y, width, height]) = numbers::<4>(operation) else { return Vec::new() };
        return vec![(x, y), (x + width, y), (x + width, y + height), (x, y + height)];
    }
    operation
        .operands
        .chunks_exact(2)
        .filter_map(|pair| Some((number(pair.first())?, number(pair.get(1))?)))
        .collect()
}

/// A glyph: the operator that shows it and its item in it, both by order.
pub(crate) type Place = (usize, usize);

/// The direction of a line of text. Places are measured `along` it and
/// `across`, up from the baseline.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Axes {
    along: Point,
}

impl Axes {
    fn of(show: &Show) -> Option<Self> {
        let length = show.scale();
        (length > 1e-9).then(|| Self { along: (show.matrix[0] / length, show.matrix[1] / length) })
    }

    pub(crate) fn measure(self, (x, y): Point) -> Point {
        let (a, b) = self.along;
        (x * a + y * b, y * a - x * b)
    }

    /// The displacement of `distance` along the line.
    pub(crate) fn step(self, distance: f64) -> Point {
        (self.along.0 * distance, self.along.1 * distance)
    }

    fn agrees(self, other: Self) -> bool {
        self.along.0 * other.along.0 + self.along.1 * other.along.1 > 0.9999
    }
}

/// A visible glyph, measured in the direction of the line that changes.
struct Mark {
    place: Place,
    start: f64,
    end: f64,
    baseline: f64,
    em: f64,
    dot: bool,
    /// Neither a letter nor a number.
    sign: bool,
}

impl Mark {
    fn bounds(&self) -> Bounds {
        Bounds([self.start, self.baseline - 0.2 * self.em, self.end, self.baseline + 0.7 * self.em])
    }
}

/// Glyphs on one baseline, from left to right.
struct Row {
    baseline: f64,
    em: f64,
    marks: Vec<usize>,
}

/// Gaps narrower than this many ems never end a column.
const WORD_GAP: f64 = 0.5;
/// Gaps wider than this always do.
const COLUMN_GAP: f64 = 3.0;
/// The text of a list is not farther than this from its dash.
const DASH_GAP: f64 = 1.6;
/// Narrower than this is just kerning.
const SPACE: f64 = 0.15;
/// What the spaces of a justified line may be, on average, in ems.
const NARROWEST: f64 = 0.2;
const WIDEST: f64 = 0.6;

/// What has to happen to one line for some of its glyphs to change.
pub(crate) struct LineChange {
    axes: Axes,
    removed: HashSet<Place>,
    first: Place,
    last: Place,
    /// Where what is removed starts and ends.
    start: f64,
    end: f64,
    baseline: f64,
    em: f64,
    /// Where the text of this column or cell starts and ends.
    from: f64,
    to: f64,
    /// The rest of the line, on each side.
    preceding: HashSet<Place>,
    following: HashSet<Place>,
    graphics: Vec<usize>,
    /// The space there usually is between two words here.
    word_gap: Option<f64>,
    /// The sides of what is there to write on.
    margins: (f64, f64),
    /// How the line seems to be aligned.
    alignment: TextAlignment,
    motion: Motion,
    /// All that stays: nothing may end up over it.
    obstacles: Vec<Bounds>,
}

/// How far each point of a line moves.
#[derive(Debug, Clone, Default)]
struct Motion {
    /// All of it.
    base: f64,
    /// From here on it is past the change, and moves this much more.
    past: (f64, f64),
    /// And after each of these spaces between words, in order, this much more.
    gaps: Vec<f64>,
    widening: f64,
}

impl Motion {
    fn before(&self, along: f64) -> f64 {
        self.base + self.widening * self.gaps.partition_point(|&gap| gap < along) as f64
    }

    fn after(&self, along: f64) -> f64 {
        self.before(along) + self.past.1
    }

    fn at(&self, along: f64) -> f64 {
        if along > self.past.0 { self.after(along) } else { self.before(along) }
    }
}

/// Where a line was before the first of several edits, so that those that come
/// later keep the same start, middle or end.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Origin {
    pub(crate) from: f64,
    pub(crate) to: f64,
    /// The space there was between its words.
    gap: Option<f64>,
}

/// A line that was edited, to know it again.
pub(crate) struct EditedLine {
    pub(crate) origin: Origin,
    pub(crate) alignment: TextAlignment,
    baseline: f64,
    from: f64,
    to: f64,
}

/// The spaces between the words would be too wide or too narrow.
pub(crate) struct BadSpacing;

/// Something about the result that its reader would notice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Crowding {
    /// The line goes past the margin, or is cut there.
    pub past_margin: bool,
    /// Something ends up over something else.
    pub overlaps: bool,
}

impl LineChange {
    /// Plans to take away the glyphs from `first` to `last`. `area` is the part
    /// of the stream that shows.
    pub(crate) fn plan(
        layout: &Layout,
        first: Place,
        last: Place,
        area: Bounds,
    ) -> Result<Self, UnsafeEdit> {
        let show = &layout.shows[first.0];
        let axes = Axes::of(show).ok_or(UnsafeEdit::UnknownPlace)?;
        let em = show.em();
        if em < 1e-3 {
            return Err(UnsafeEdit::UnknownPlace);
        }
        let (start, baseline) = layout.place(first).map(|point| axes.measure(point)).ok_or(UnsafeEdit::UnknownPlace)?;

        let mut removed = HashSet::new();
        let mut end = start;
        for (order, show) in layout.shows.iter().enumerate().take(last.0 + 1).skip(first.0) {
            for (item, glyph) in show.glyphs() {
                if (order, item) < first || (order, item) > last {
                    continue;
                }
                if !show.known {
                    return Err(UnsafeEdit::UnknownPlace);
                }
                if show.mode == 3 {
                    return Err(UnsafeEdit::Invisible);
                }
                if show.mode > 3 {
                    return Err(UnsafeEdit::UnknownPlace);
                }
                let (left, across) = axes.measure(show.point(glyph.pen));
                if !Axes::of(show).is_some_and(|other| other.agrees(axes))
                    || (across - baseline).abs() > 0.8 * em
                    || left < start - 0.5 * em
                {
                    return Err(UnsafeEdit::SeveralLines);
                }
                removed.insert((order, item));
                end = axes.measure(show.point(glyph.pen + glyph.advance)).0;
            }
        }

        let marks = marks(layout, axes);
        let rows = rows(&marks);
        let walls: Vec<Bounds> = layout
            .graphics
            .iter()
            .filter(|graphic| graphic.path)
            .map(|graphic| measured(&graphic.points, axes))
            .filter(|Bounds([x0, y0, x1, y1])| x1 - x0 < 0.2 * em && y1 - y0 > 0.9 * em)
            .collect();
        let bars: Vec<Bounds> = layout
            .graphics
            .iter()
            .filter(|graphic| graphic.path)
            .map(|graphic| measured(&graphic.points, axes))
            .filter(|Bounds([_, y0, _, y1])| y1 - y0 < 0.15 * em)
            .collect();
        let row = rows
            .iter()
            .position(|row| row.marks.iter().any(|&mark| marks[mark].place == first))
            .or_else(|| nearest(&rows, baseline))
            .ok_or(UnsafeEdit::UnknownPlace)?;
        let line = Neighbourhood { marks: &marks, rows: &rows, walls: &walls, bars: &bars, row, em };

        // From the change to each side, until the column ends.
        let own = |place: &Place| removed.contains(place);
        let mut from = start;
        let mut preceding = HashSet::new();
        for &mark in rows[row].marks.iter().rev() {
            let mark = &marks[mark];
            if mark.start < start && !own(&mark.place) {
                if line.parts(mark.end, from) || line.leads_to(mark.end) {
                    break;
                }
                from = from.min(mark.start);
                preceding.insert(mark.place);
            }
        }
        let mut to = end;
        let mut following = HashSet::new();
        for &mark in &rows[row].marks {
            let mark = &marks[mark];
            if own(&mark.place) || (mark.start + mark.end) / 2.0 < end {
                // Something else drawn in the middle of what changes.
                if !own(&mark.place) && mark.start > start + 0.1 * em && !own_side(mark, start) {
                    return Err(UnsafeEdit::Interleaved);
                }
                continue;
            }
            if line.parts(to, mark.start) {
                break;
            }
            to = to.max(mark.end);
            following.insert(mark.place);
        }

        // Exponents, fractions and the like, which are on lines of their own.
        let mut grown = true;
        while grown {
            grown = false;
            for (index, other) in rows.iter().enumerate() {
                if index == row || (other.baseline - baseline).abs() > 1.1 * em {
                    continue;
                }
                for piece in pieces(other, &marks, em) {
                    let (left, right) = (marks[piece[0]].start, piece.iter().map(|&mark| marks[mark].end).fold(f64::MIN, f64::max));
                    let new = piece.iter().any(|&mark| !following.contains(&marks[mark].place) && !own(&marks[mark].place));
                    if !new || (left + right) / 2.0 < end || line.parts(to, left) {
                        continue;
                    }
                    if line.owns(other, left, right, (from, to)) {
                        following.extend(piece.iter().map(|&mark| marks[mark].place).filter(|place| !own(place)));
                        to = to.max(right);
                        grown = true;
                    }
                }
            }
            // And what follows them on the line itself.
            for &mark in &rows[row].marks {
                let mark = &marks[mark];
                if mark.start >= to - 0.2 * em && !following.contains(&mark.place) && !own(&mark.place) {
                    if line.parts(to, mark.start) {
                        break;
                    }
                    to = to.max(mark.end);
                    following.insert(mark.place);
                    grown = true;
                }
            }
        }

        // The same before the change.
        let mut grown = true;
        while grown {
            grown = false;
            for (index, other) in rows.iter().enumerate() {
                if index == row || (other.baseline - baseline).abs() > 1.1 * em {
                    continue;
                }
                for piece in pieces(other, &marks, em) {
                    let (left, right) = (marks[piece[0]].start, piece.iter().map(|&mark| marks[mark].end).fold(f64::MIN, f64::max));
                    let free = |place: &Place| !following.contains(place) && !preceding.contains(place) && !own(place);
                    if !piece.iter().any(|&mark| free(&marks[mark].place))
                        || (left + right) / 2.0 >= end
                        || line.parts(right, from)
                        || !line.owns(other, left, right, (from, to))
                    {
                        continue;
                    }
                    let new: Vec<Place> = piece.iter().map(|&mark| marks[mark].place).filter(free).collect();
                    preceding.extend(new);
                    from = from.min(left);
                    grown = true;
                }
            }
            for &mark in rows[row].marks.iter().rev() {
                let mark = &marks[mark];
                if mark.end <= from + 0.2 * em && !preceding.contains(&mark.place) && !own(&mark.place) {
                    if line.parts(mark.end, from) || line.leads_to(mark.end) {
                        break;
                    }
                    from = from.min(mark.start);
                    preceding.insert(mark.place);
                    grown = true;
                }
            }
        }

        let page = measured(&area.corners(), axes);
        let alignment = line.scene(layout, (from, to), page, axes).alignment();
        let word_gap = typical(gaps_between_words(layout, &rows[row], &marks, (from, to)));
        let mut change = Self {
            axes,
            removed,
            first,
            last,
            start,
            end,
            baseline,
            em,
            from,
            to,
            preceding,
            following,
            graphics: Vec::new(),
            word_gap,
            margins: line.margins(page, (from, to)),
            alignment,
            motion: Motion::default(),
            obstacles: Vec::new(),
        };
        change.graphics = (0..layout.graphics.len())
            .filter(|&index| change.takes(&layout.graphics[index], line.nearest_text(&layout.graphics[index], axes)))
            .collect();
        change.obstacles = marks
            .iter()
            .filter(|mark| !change.removed.contains(&mark.place) && !change.in_line(&mark.place))
            .map(Mark::bounds)
            .chain(walls.iter().copied())
            .chain(
                (0..layout.graphics.len())
                    .filter(|index| !layout.graphics[*index].path && !change.graphics.contains(index))
                    .map(|index| measured(&layout.graphics[index].points, axes)),
            )
            .collect();
        Ok(change)
    }

    /// Whether a glyph is of the rest of the line.
    fn in_line(&self, place: &Place) -> bool {
        self.preceding.contains(place) || self.following.contains(place)
    }

    /// Whether a drawing belongs to the line: a fraction bar, an underline, a
    /// small picture. `near` tells if it is closer to this line than to the
    /// others.
    fn takes(&self, graphic: &Graphic, near: bool) -> bool {
        let Bounds([left, bottom, right, top]) = measured(&graphic.points, self.axes);
        let em = self.em;
        let inside = left > self.from - 0.15 * em && right < self.to + 0.15 * em;
        let level = bottom > self.baseline - 1.1 * em && top < self.baseline + 1.6 * em;
        let wall = graphic.path && right - left < 0.2 * em && top - bottom > 0.9 * em;
        near && inside && level && !wall
    }

    /// How the line seems to be aligned.
    pub(crate) fn alignment(&self) -> TextAlignment {
        self.alignment
    }

    /// The one of `lines` that this one is, if it was edited before. If its ends
    /// are not where that edit left them, it is something else by now.
    pub(crate) fn known<'a>(&self, lines: &'a [EditedLine]) -> Option<&'a EditedLine> {
        let slack = 0.1 * self.em;
        lines.iter().rev().find(|line| {
            (line.baseline - self.baseline).abs() < slack
                && (line.from - self.from).abs() < slack
                && (line.to - self.to).abs() < slack
        })
    }

    /// Decides where each part of the line goes for `insertion` to take the place
    /// of what is removed, keeping the start, the middle or the end of the line
    /// where `origin` has it (where they are now, by default). `insertion` gets
    /// its share of what the spaces of a justified line change.
    pub(crate) fn align(
        &mut self,
        layout: &Layout,
        insertion: &mut Insertion,
        alignment: TextAlignment,
        origin: Option<Origin>,
    ) -> Result<EditedLine, BadSpacing> {
        let em = self.em;
        let scale = layout.shows[self.first.0].scale();
        let marks = marks(layout, self.axes);
        let side = |places: &HashSet<Place>| -> Vec<(f64, f64)> {
            marks.iter().filter(|mark| places.contains(&mark.place)).map(|mark| (mark.start, mark.end)).collect()
        };
        let (left, right) = (side(&self.preceding), side(&self.following));
        let last = left.iter().map(|&(_, end)| end).fold(f64::MIN, f64::max);
        let next = right.first().map_or(f64::INFINITY, |&(start, _)| start);
        let empty = insertion.advance() == 0.0;

        // The spaces between words as the line will have them.
        let mut gaps = holes(&left, em);
        gaps.extend(holes(&right, em));
        if !left.is_empty() && !(empty && right.is_empty()) && self.start - last > SPACE * em {
            gaps.push((last, self.start));
        }
        if !empty && next.is_finite() && next - self.end > SPACE * em {
            gaps.push((self.end, next));
        }
        let inner = insertion.spaces();
        let count = gaps.len() + inner;

        // As if it were aligned to the left.
        let distance = self.start + insertion.advance() * scale - self.end;
        let to = if empty && right.is_empty() { last.max(self.from) } else { self.to + distance };
        let now = Origin { from: self.from, to: self.to, gap: self.word_gap };
        let origin = origin.unwrap_or(now);
        let mut widening = 0.0;
        let mut base = match alignment {
            TextAlignment::Left | TextAlignment::Justified => origin.from - self.from,
            TextAlignment::Center => (origin.from + origin.to - self.from - to) / 2.0,
            TextAlignment::Right => origin.to - to,
        };
        if base.abs() < 1e-3 * em {
            base = 0.0;
        }
        if alignment == TextAlignment::Justified {
            let missing = (origin.to - origin.from) - (to - self.from);
            if missing.abs() > 1e-3 * em {
                if count == 0 {
                    return Err(BadSpacing);
                }
                widening = missing / count as f64;
                let all = gaps.iter().map(|(start, end)| end - start).sum::<f64>() + insertion.space() * scale;
                let gap = all / count as f64 + widening;
                let usual = origin.gap.unwrap_or(0.3 * em);
                if gap < (0.8 * usual).min(NARROWEST * em) || gap > (1.3 * usual).max(WIDEST * em) {
                    return Err(BadSpacing);
                }
                insertion.widen(widening / scale);
            }
        }
        let mut middles: Vec<f64> = gaps.iter().map(|(start, end)| (start + end) / 2.0).collect();
        middles.sort_by(f64::total_cmp);
        self.motion = Motion {
            base,
            past: (self.end - 0.15 * em, distance + widening * inner as f64),
            gaps: middles,
            widening,
        };
        Ok(EditedLine {
            origin,
            alignment,
            baseline: self.baseline,
            from: self.from + base,
            to: to + base + widening * count as f64,
        })
    }

    /// Where what takes the place of the removed text starts.
    fn insertion_start(&self) -> f64 {
        self.start + self.motion.before(self.start)
    }

    /// How far each glyph of the rest of the line moves.
    fn moves(&self, marks: &[Mark]) -> HashMap<Place, f64> {
        marks
            .iter()
            .filter_map(|mark| {
                let along = (mark.start + mark.end) / 2.0;
                if self.following.contains(&mark.place) {
                    Some((mark.place, self.motion.after(along)))
                } else {
                    self.preceding.contains(&mark.place).then(|| (mark.place, self.motion.before(along)))
                }
            })
            .collect()
    }

    /// The space there usually is between two words here, in the units of the
    /// text of `show`.
    pub(crate) fn word_gap(&self, show: &Show) -> f64 {
        match self.word_gap {
            Some(gap) => gap / show.scale(),
            None => 300.0 * show.unit,
        }
    }

    /// Takes away the glyph spaces that touch the change too, when nothing takes
    /// its place: one of the two gaps around it goes.
    pub(crate) fn close_up(&mut self, layout: &Layout) {
        let next = self
            .following
            .iter()
            .filter_map(|&place| layout.place(place))
            .map(|point| self.axes.measure(point).0)
            .fold(f64::INFINITY, f64::min);
        if next.is_finite() {
            self.end = next;
        }
    }

    /// What would be wrong with the page.
    pub(crate) fn crowding(&self, layout: &Layout, insertion: &Insertion) -> Crowding {
        let (bottom, top) = (self.baseline - 0.2 * self.em, self.baseline + 0.7 * self.em);
        let start = self.insertion_start();
        let show = &layout.shows[self.first.0];
        let new = Bounds([start, bottom, start + insertion.advance() * show.scale(), top]);
        let old = Bounds([self.start, bottom, self.end, top]);
        let mut pairs = vec![(old, new, show.clip)];
        let marks = marks(layout, self.axes);
        let moves = self.moves(&marks);
        for mark in &marks {
            if let Some(distance) = moves.get(&mark.place) {
                let before = mark.bounds();
                let [x0, y0, x1, y1] = before.0;
                let after = Bounds([x0 + distance, y0, x1 + distance, y1]);
                pairs.push((before, after, layout.shows[mark.place.0].clip));
            }
        }
        let slack = 0.04 * self.em;
        // Two words with no space between them are one on top of the other.
        let near = |Bounds([x0, y0, x1, y1]): Bounds, leftwards: bool| {
            let space = 0.14 * self.em;
            if leftwards { Bounds([x0 - space, y0, x1, y1]) } else { Bounds([x0, y0, x1 + space, y1]) }
        };
        let mut crowding = Crowding::default();
        let (mut from, mut to) = (f64::INFINITY, f64::MIN);
        for (before, after, clip) in pairs {
            let ([was_from, _, was_to, _], [is_from, _, is_to, _]) = (before.0, after.0);
            let (first, last) = clip.map_or((f64::MIN, f64::INFINITY), |clip| {
                let Bounds([first, _, last, _]) = measured(&clip.corners(), self.axes);
                (first, last)
            });
            crowding.past_margin |= is_to > was_to + 0.01 && is_to > self.margins.1.min(last) + 0.5;
            crowding.past_margin |= is_from < was_from - 0.01 && is_from < self.margins.0.max(first) - 0.5;
            for leftwards in [is_from < was_from - 0.01, false] {
                crowding.overlaps |= self.obstacles.iter().any(|&other| {
                    near(after, leftwards).touches(other, slack) && !near(before, leftwards).touches(other, slack)
                });
            }
            if is_to > is_from {
                (from, to) = (from.min(is_from), to.max(is_to));
            }
        }
        // A wall is thinner than any slack.
        crowding.overlaps |= self.obstacles.iter().any(|other| {
            let [left, bottom, right, top] = other.0;
            right - left < 0.2 * self.em
                && ((left > self.to - 0.1 * self.em && left < to) || (right < self.from + 0.1 * self.em && right > from))
                && bottom < self.baseline + 0.3 * self.em
                && top > self.baseline + 0.3 * self.em
        });
        crowding
    }

    /// The operators that take the place of some of the stream, by their number.
    pub(crate) fn write(
        &self,
        layout: &Layout,
        operations: &[Operation],
        insertion: &Insertion,
    ) -> HashMap<usize, Vec<Operation>> {
        let moves = self.moves(&marks(layout, self.axes));
        let start = self.motion.before(self.start);
        let mut written: HashMap<usize, Vec<Operation>> = HashMap::new();
        // How far the pen is from where it was at the same glyph.
        let mut off = 0.0;
        for (order, show) in layout.shows.iter().enumerate() {
            if show.placed {
                off = 0.0;
            }
            let touched = show.glyphs().any(|(item, _)| {
                self.removed.contains(&(order, item)) || moves.get(&(order, item)).is_some_and(|&step| step != 0.0)
            });
            if !touched && f64::abs(off) < 1e-9 {
                continue;
            }
            let mut line = Pieces::new(show);
            for (item, part) in show.items.iter().enumerate() {
                let place = (order, item);
                match part {
                    Item::Move { advance, .. } if place > self.first && place < self.last => off -= advance,
                    Item::Move { value, .. } => line.adjust(*value),
                    Item::Glyph(glyph) => {
                        let gone = self.removed.contains(&place);
                        if place == self.first {
                            let start = start / show.scale();
                            line.shift(start - off);
                            line.insert(insertion, &operations[show.font_index]);
                            off = start + insertion.advance();
                        }
                        if gone {
                            off -= glyph.advance;
                            continue;
                        }
                        // (Where a space is does not matter.)
                        let blank = !glyph.text.is_empty() && glyph.text.chars().all(char::is_whitespace);
                        if !blank {
                            let wanted = moves.get(&place).map_or(0.0, |step| step / show.scale());
                            line.shift(wanted - off);
                            off = wanted;
                        }
                        line.push(&glyph.code);
                    }
                }
            }
            written.insert(show.index, line.finish(&operations[show.index]));
        }

        for &index in &self.graphics {
            let graphic = &layout.graphics[index];
            let Bounds([left, _, right, _]) = measured(&graphic.points, self.axes);
            if graphic.path {
                if self.motion.at(left) == 0.0 && self.motion.at(right) == 0.0 {
                    continue;
                }
                for index in graphic.operators.clone() {
                    if let Some(moved) = self.moved_path(&operations[index], graphic.matrix) {
                        written.insert(index, vec![moved]);
                    }
                }
            } else {
                let step = self.motion.at((left + right) / 2.0);
                let Some(local) = undone(graphic.matrix, self.axes.step(step)).filter(|_| step != 0.0) else {
                    continue;
                };
                let index = *graphic.operators.start();
                let shift = [1.0, 0.0, 0.0, 1.0, local.0, local.1].map(real).to_vec();
                written.insert(
                    index,
                    vec![
                        Operation::new("q", vec![]),
                        Operation::new("cm", shift),
                        operations[index].clone(),
                        Operation::new("Q", vec![]),
                    ],
                );
            }
        }

        written
    }

    /// A path operator with each of its points where it goes.
    fn moved_path(&self, operation: &Operation, matrix: Matrix) -> Option<Operation> {
        let moved = |(x, y): Point| {
            let step = self.axes.step(self.motion.at(self.axes.measure(apply(matrix, (x, y))).0));
            undone(matrix, step).map_or((x, y), |(dx, dy)| (x + dx, y + dy))
        };
        let operands = if operation.operator == "re" {
            let [x, y, width, height] = numbers::<4>(operation)?;
            let (x0, y0) = moved((x, y));
            let (x1, y1) = moved((x + width, y + height));
            vec![x0, y0, x1 - x0, y1 - y0]
        } else {
            path_points(operation).into_iter().map(moved).flat_map(|(x, y)| [x, y]).collect()
        };
        (!operands.is_empty())
            .then(|| Operation::new(&operation.operator, operands.into_iter().map(real).collect()))
    }

    pub(crate) fn first(&self) -> Place {
        self.first
    }

    pub(crate) fn knows_word_gap(&self) -> bool {
        self.word_gap.is_some()
    }

    /// How the line moves, for what lies over the page.
    pub(crate) fn shift(&self, frame: PageFrame) -> LineShift {
        LineShift {
            frame,
            axes: self.axes,
            baseline: self.baseline,
            em: self.em,
            from: self.from,
            to: self.to,
            motion: self.motion.clone(),
        }
    }

    /// The marked content whose own text (`/ActualText`) has to change, and the
    /// text it has to say, or `None` for it to say nothing.
    pub(crate) fn spoken(
        &self,
        layout: &Layout,
        original: &str,
        replacement: &str,
    ) -> Result<Vec<(usize, Option<String>)>, UnsafeEdit> {
        let mut scopes: Vec<usize> =
            self.removed.iter().filter_map(|&(show, _)| layout.shows[show].spoken).collect();
        scopes.sort_unstable();
        scopes.dedup();
        scopes
            .into_iter()
            .map(|scope| {
                let spoken = &layout.spoken[scope];
                let whole = layout.shows.iter().enumerate().filter(|(_, show)| show.spoken == Some(scope)).all(
                    |(order, show)| show.glyphs().all(|(item, _)| self.removed.contains(&(order, item))),
                );
                if whole {
                    Ok((spoken.index, None))
                } else if spoken.text.matches(original).count() == 1 {
                    Ok((spoken.index, Some(spoken.text.replace(original, replacement))))
                } else {
                    Err(UnsafeEdit::SpokenText)
                }
            })
            .collect()
    }
}

/// How a line of the page moved, for what lies over it to follow.
#[derive(Debug, Clone)]
pub struct LineShift {
    frame: PageFrame,
    axes: Axes,
    baseline: f64,
    em: f64,
    from: f64,
    to: f64,
    motion: Motion,
}

impl LineShift {
    /// Where an area over the page (a link, a highlight) has to be to stay over
    /// the same words. `None` when it can stay where it is.
    pub(crate) fn follow(&self, area: Bounds) -> Option<Bounds> {
        let Bounds([left, bottom, right, top]) = measured(&area.corners(), self.axes);
        let em = self.em;
        let middle = (bottom + top) / 2.0;
        if !(self.baseline - 0.5 * em..=self.baseline + 1.1 * em).contains(&middle)
            || top - bottom > 2.5 * em
            || left < self.from - 0.5 * em
            || right > self.to + 0.5 * em
            || (self.motion.at(left) == 0.0 && self.motion.at(right) == 0.0)
        {
            return None;
        }
        let corners = area.corners().map(|(x, y)| {
            let (dx, dy) = self.axes.step(self.motion.at(self.axes.measure((x, y)).0));
            (x + dx, y + dy)
        });
        Some(Bounds::of(&corners))
    }

    /// The same for a rectangle on the page as it is displayed.
    pub fn follow_rect(&self, rect: PageRect) -> PageRect {
        match self.follow(Bounds(self.frame.bounds(rect))) {
            Some(Bounds(moved)) => self.frame.to_display(moved),
            None => rect,
        }
    }
}

/// `mark` is before the change, even if it reaches into it.
fn own_side(mark: &Mark, start: f64) -> bool {
    (mark.start + mark.end) / 2.0 < start
}

/// `step` in the units that `matrix` turns into those of the stream.
fn undone([a, b, c, d, ..]: Matrix, (x, y): Point) -> Option<Point> {
    let determinant = a * d - b * c;
    (determinant.abs() > 1e-12).then(|| ((x * d - y * c) / determinant, (y * a - x * b) / determinant))
}

fn real(value: f64) -> Object {
    Object::Real(value as f32)
}

fn measured(points: &[Point], axes: Axes) -> Bounds {
    Bounds::of(&points.iter().map(|&point| axes.measure(point)).collect::<Vec<_>>())
}

/// The visible glyphs, from left to right.
fn marks(layout: &Layout, axes: Axes) -> Vec<Mark> {
    let mut marks = Vec::new();
    for (order, show) in layout.shows.iter().enumerate() {
        // Text in another direction is on no line of these.
        if show.mode == 3 || !Axes::of(show).is_some_and(|other| other.agrees(axes)) {
            continue;
        }
        for (item, glyph) in show.glyphs() {
            if glyph.text.chars().all(char::is_whitespace) && !glyph.text.is_empty() {
                continue;
            }
            let (a, baseline) = axes.measure(show.point(glyph.pen));
            let (b, _) = axes.measure(show.point(glyph.pen + glyph.width));
            marks.push(Mark { place: (order, item), start: a.min(b), end: a.max(b), baseline, em: show.em(), dot: glyph.text == ".", sign: !glyph.text.contains(char::is_alphanumeric) });
        }
    }
    marks.sort_by(|a, b| a.start.total_cmp(&b.start));
    marks
}

/// Groups the marks by baseline.
fn rows(marks: &[Mark]) -> Vec<Row> {
    let mut order: Vec<usize> = (0..marks.len()).collect();
    order.sort_by(|&a, &b| marks[a].baseline.total_cmp(&marks[b].baseline));
    let mut rows: Vec<Row> = Vec::new();
    for index in order {
        let mark = &marks[index];
        match rows.last_mut() {
            Some(row) if (row.baseline - mark.baseline).abs() < 0.08 * row.em.max(mark.em) => {
                row.em = row.em.max(mark.em);
                row.marks.push(index);
            }
            _ => rows.push(Row { baseline: mark.baseline, em: mark.em, marks: vec![index] }),
        }
    }
    for row in &mut rows {
        row.marks.sort_unstable();
    }
    rows
}

fn nearest(rows: &[Row], baseline: f64) -> Option<usize> {
    (0..rows.len())
        .min_by(|&a, &b| (rows[a].baseline - baseline).abs().total_cmp(&(rows[b].baseline - baseline).abs()))
}

/// The parts of a row that have wide gaps between them.
fn pieces(row: &Row, marks: &[Mark], em: f64) -> Vec<Vec<usize>> {
    let mut pieces: Vec<Vec<usize>> = Vec::new();
    let mut end = f64::MIN;
    for &mark in &row.marks {
        match pieces.last_mut() {
            Some(piece) if marks[mark].start - end < WORD_GAP * em => piece.push(mark),
            _ => pieces.push(vec![mark]),
        }
        end = end.max(marks[mark].end);
    }
    pieces
}

/// The spaces that nothing covers between `intervals`, which are in order.
fn holes(intervals: &[(f64, f64)], em: f64) -> Vec<(f64, f64)> {
    let mut holes = Vec::new();
    let mut reached = f64::INFINITY;
    for &(start, end) in intervals {
        if start - reached > SPACE * em {
            holes.push((reached, start));
        }
        reached = if reached.is_finite() { reached.max(end) } else { end };
    }
    holes
}

/// The gaps between the words of a line, narrow ones being just kerning.
fn gaps_between_words(layout: &Layout, row: &Row, marks: &[Mark], (from, to): (f64, f64)) -> Vec<f64> {
    let line: Vec<&Mark> =
        row.marks.iter().map(|&mark| &marks[mark]).filter(|mark| mark.start >= from - 0.01 && mark.end <= to + 0.01).collect();
    line.windows(2)
        .filter(|pair| {
            // After a stop the space may be wider.
            layout.shows[pair[0].place.0]
                .glyph(pair[0].place.1)
                .is_some_and(|glyph| glyph.text.ends_with(char::is_alphanumeric))
        })
        .map(|pair| pair[1].start - pair[0].end)
        .filter(|&gap| gap > SPACE * row.em && gap < 1.5 * row.em)
        .collect()
}

fn typical(mut values: Vec<f64>) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    values.get(values.len() / 2).copied()
}

/// A line and what is around it.
struct Neighbourhood<'a> {
    marks: &'a [Mark],
    rows: &'a [Row],
    walls: &'a [Bounds],
    /// What can be the bar of a fraction.
    bars: &'a [Bounds],
    row: usize,
    em: f64,
}

impl Neighbourhood<'_> {
    /// Whether the gap from `a` to `b` ends a column or a cell of a table, and is
    /// not just a space between words.
    fn parts(&self, a: f64, b: f64) -> bool {
        let baseline = self.rows[self.row].baseline;
        let walled = self.walls.iter().any(|Bounds([left, bottom, right, top])| {
            let middle = (left + right) / 2.0;
            middle > a - 0.1 * self.em && middle < b + 0.1 * self.em && *bottom < baseline + 0.3 * self.em && *top > baseline + 0.3 * self.em
        });
        let gap = (b - a) / self.em;
        if walled || gap > COLUMN_GAP || self.leads_from(b) {
            return true;
        }
        if gap < WORD_GAP {
            return false;
        }
        // A gutter goes on through the lines around; a space does not.
        let (mut open, mut crossed, mut aligned) = (0, 0, 0);
        for side in [-1.0, 1.0] {
            let next = self
                .rows
                .iter()
                .filter(|row| (row.baseline - baseline) * side > 0.6 * self.em && row.em > 0.7 * self.em)
                .filter(|row| {
                    let ends = |mark: &usize| (self.marks[*mark].start, self.marks[*mark].end);
                    let left = row.marks.iter().map(ends).any(|(_, end)| end < b && end > a - 12.0 * self.em)
                        // The next line of a cell, with nothing in the one before.
                        || row.marks.first().map(ends).is_some_and(|(start, _)| (start - b).abs() < 0.03 * self.em);
                    let right = row.marks.iter().map(ends).any(|(start, _)| start > a && start < b + 12.0 * self.em);
                    left && right
                })
                .min_by(|a, b| (a.baseline - baseline).abs().total_cmp(&(b.baseline - baseline).abs()))
                .filter(|row| (row.baseline - baseline).abs() < 8.0 * self.em);
            let Some(next) = next else { continue };
            // Of a row of a table that is farther, only where its cells start.
            let close = (next.baseline - baseline).abs() < 3.5 * self.em;
            let through = next.marks.iter().any(|&mark| {
                self.marks[mark].start < b - 0.15 * self.em && self.marks[mark].end > a + 0.15 * self.em
            });
            if close {
                if through { crossed += 1 } else { open += 1 }
            }
            // The lines of a column, or the cells, start at the same place.
            let first = next.marks.first().map(|&mark| (f64::MIN, self.marks[mark].start));
            if self.gaps(next).chain(first).any(|(_, start)| (start - b).abs() < 0.03 * self.em) {
                aligned += 1;
            }
        }
        let mut others: Vec<f64> = self
            .gaps(&self.rows[self.row])
            .filter(|&(_, start)| (start - b).abs() > 0.03 * self.em)
            .map(|(end, start)| (start - end) / self.em)
            .filter(|&gap| gap < 1.5)
            .collect();
        others.sort_by(f64::total_cmp);
        let usual = others.get(others.len().saturating_sub(1) / 2);
        let wider = usual.is_none_or(|usual| gap > 1.3 * usual);
        // (Letters that are all as wide line up without being columns.)
        if (aligned == 2 && usual.is_none_or(|usual| gap > 1.05 * usual)) || (aligned == 1 && wider) {
            return true;
        }
        match (open, crossed) {
            (0, 0) => gap > 2.0,
            (_, 0) => gap > 1.0 || (open == 2 && wider),
            // Not even two quads of a formula are this wide.
            (0, _) => gap > 2.2,
            _ => gap > if wider { 1.0 } else { 1.5 },
        }
    }

    /// Whether a row of dots, as in a table of contents, starts here. It stays:
    /// it is lined up with those of the other lines.
    fn leads_from(&self, start: f64) -> bool {
        let line = &self.rows[self.row].marks;
        // They are in order, and this is asked for every letter of the line.
        let from = line.partition_point(|&mark| self.marks[mark].start < start - 0.01);
        let dots: Vec<&Mark> =
            line[from..].iter().map(|&mark| &self.marks[mark]).take_while(|mark| mark.dot).collect();
        dots.len() > 4 || (dots.len() > 2 && dots[1].start - dots[0].end > 0.2 * self.em)
    }

    /// The gaps of a row that are wide enough for a space: where each one starts
    /// and ends.
    fn gaps<'b>(&'b self, row: &'b Row) -> impl Iterator<Item = (f64, f64)> + 'b {
        row.marks
            .windows(2)
            .map(|pair| (self.marks[pair[0]].end, self.marks[pair[1]].start))
            .filter(|(end, start)| start - end > 0.15 * self.em)
    }

    /// Whether the piece of `other` from `left` to `right` belongs to this line,
    /// which goes over `span`, and not to one above or below.
    fn owns(&self, other: &Row, left: f64, right: f64, span: (f64, f64)) -> bool {
        let baseline = self.rows[self.row].baseline;
        let ours = (other.baseline - baseline).abs();
        !self.rows.iter().enumerate().any(|(index, row)| {
            index != self.row
                && row.em > 0.85 * self.em
                && (row.baseline - other.baseline).abs() < ours
                && self.is_text(row, (left, right), span)
        }) && !self.is_text(other, (left, right), span)
            && (ours < 0.6 * self.em || self.is_formula(other, (left, right), span))
    }

    /// Whether what is this far above or below is part of a formula: over or
    /// under the bar of a fraction or a sign such as a sum, or very short. If
    /// not, it is another line that is very close, like the one after a title.
    fn is_formula(&self, other: &Row, (left, right): (f64, f64), (from, to): (f64, f64)) -> bool {
        let baseline = self.rows[self.row].baseline;
        let slack = 0.15 * self.em;
        let fraction = self.bars.iter().any(|Bounds([x0, y0, x1, y1])| {
            let level = (y0 + y1) / 2.0 - baseline;
            (0.1 * self.em..0.45 * self.em).contains(&level)
                && *x0 > from.min(left) - slack
                && *x1 < to.max(right) + slack
                && *x0 < left + slack
                && *x1 > right - slack
        });
        let sign = || {
            self.rows[self.row].marks.iter().map(|&mark| &self.marks[mark]).any(|mark| {
                mark.sign && ((mark.start + mark.end) - (left + right)).abs() < 0.2 * self.em
            })
        };
        let sides = |row: &Row| {
            row.marks.iter().map(|&mark| &self.marks[mark]).fold((f64::INFINITY, f64::MIN), |(first, last), mark| {
                (first.min(mark.start), last.max(mark.end))
            })
        };
        let (first, last) = sides(other);
        fraction || sign() || (last - first < 3.0 * other.em && (other.baseline - baseline).abs() < 0.9 * self.em)
    }

    /// Whether `row` is a line of text and not a part of a formula of ours: it
    /// goes on beyond this line, around what is asked about.
    fn is_text(&self, row: &Row, (left, right): (f64, f64), (from, to): (f64, f64)) -> bool {
        let near = |mark: &&usize| {
            let mark = &self.marks[**mark];
            mark.end > left - 6.0 * self.em && mark.start < right + 6.0 * self.em
        };
        let start = row.marks.iter().filter(near).map(|&mark| self.marks[mark].start).fold(f64::INFINITY, f64::min);
        let end = row.marks.iter().filter(near).map(|&mark| self.marks[mark].end).fold(f64::MIN, f64::max);
        let apart = (row.baseline - self.rows[self.row].baseline).abs() > 0.95 * self.em;
        end - start > 5.0 * self.em && (apart || start < from - 0.5 * self.em || end > to + 0.5 * self.em)
    }

    /// Whether a drawing is closer to this line than to another line of text.
    fn nearest_text(&self, graphic: &Graphic, axes: Axes) -> bool {
        let Bounds([left, bottom, right, top]) = measured(&graphic.points, axes);
        let level = (bottom + top) / 2.0 - 0.2 * self.em;
        let ours = (self.rows[self.row].baseline - level).abs();
        !self.rows.iter().enumerate().any(|(index, row)| {
            index != self.row
                && row.em > 0.85 * self.em
                && (row.baseline - level).abs() < ours
                && row.marks.iter().any(|&mark| {
                    // (Over and under the bar of a fraction there is nothing on
                    // the line itself, only beside it.)
                    self.marks[mark].start < right + self.em && self.marks[mark].end > left - self.em
                })
                && self.is_text(row, (left, right), (f64::INFINITY, f64::MIN))
        })
    }

    /// Whether a row of dots ends here, as before a page number.
    fn leads_to(&self, end: f64) -> bool {
        let line = &self.rows[self.row].marks;
        // None that starts after it can end before it.
        let after = line.partition_point(|&mark| self.marks[mark].start <= end + 0.01);
        let before =
            line[..after].iter().rev().map(|&mark| &self.marks[mark]).skip_while(|mark| mark.end > end + 0.01);
        before.take_while(|mark| mark.dot).count() > 4
    }

    /// The columns or cells of this line: where each one starts and ends.
    fn columns(&self) -> Vec<(f64, f64)> {
        let mut columns: Vec<(f64, f64)> = Vec::new();
        for &mark in &self.rows[self.row].marks {
            let mark = &self.marks[mark];
            match columns.last_mut() {
                Some(column) if !self.parts(column.1, mark.start) && !self.leads_to(column.1) => {
                    column.1 = column.1.max(mark.end);
                }
                _ => columns.push((mark.start, mark.end)),
            }
        }
        columns
    }

    /// The line over `span` and what is around it, to tell how it is aligned.
    fn scene(&self, layout: &Layout, (from, to): (f64, f64), page: Bounds, axes: Axes) -> Scene {
        let line = &self.rows[self.row];
        let (baseline, em) = (line.baseline, self.em);
        let own: Vec<(f64, f64)> = line
            .marks
            .iter()
            .map(|&mark| (self.marks[mark].start, self.marks[mark].end))
            .filter(|&(start, end)| start >= from - 0.01 && end <= to + 0.01)
            .collect();
        let mut others = Vec::new();
        let mut text_area: Option<(f64, f64)> = None;
        for (index, row) in self.rows.iter().enumerate() {
            // An exponent is not a line.
            if index == self.row || row.em < 0.6 * em && (row.baseline - baseline).abs() < 1.2 * em {
                continue;
            }
            let other = Neighbourhood { row: index, em: row.em, ..*self };
            for (start, end) in other.columns() {
                let area = text_area.get_or_insert((start, end));
                *area = (area.0.min(start), area.1.max(end));
                if start < to && end > from {
                    // Of `1. Text`, the text is what lines up with the rest.
                    let start = other.after_marker(layout, start).unwrap_or(start);
                    others.push(Segment { from: start, to: end, baseline: row.baseline, em: row.em });
                }
            }
        }

        let level = baseline + 0.3 * em;
        let mut sides = (f64::MIN, f64::INFINITY);
        for Bounds([left, bottom, right, top]) in self.walls {
            if *bottom < level && *top > level {
                if *right < from + 0.1 * em {
                    sides.0 = sides.0.max(*right);
                } else if *left > to - 0.1 * em {
                    sides.1 = sides.1.min(*left);
                }
            }
        }
        let mut pictures = Vec::new();
        for graphic in &layout.graphics {
            let Bounds([left, bottom, right, top]) = measured(&graphic.points, axes);
            let around = left < from && right > to && bottom < baseline && top > baseline + 0.7 * em;
            let whole = right - left > 0.95 * (page.0[2] - page.0[0]);
            if around && !whole && graphic.path {
                sides = (sides.0.max(left), sides.1.min(right));
            }
            let apart = (bottom - baseline).max(baseline - top);
            if !around && apart > 0.0 && apart < 4.0 * em && right - left > 2.0 * em && top - bottom > 2.0 * em {
                pictures.push((left, right));
            }
        }
        Scene {
            line: Segment { from, to, baseline, em },
            gaps: holes(&own, em).len(),
            marker: self.has_marker(layout, from),
            others,
            container: (sides.0.is_finite() && sides.0 > f64::MIN && sides.1.is_finite()).then_some(sides),
            pictures,
            text_area,
            page: (page.0[0], page.0[2]),
        }
    }

    /// Whether the text that starts at `from` starts with a number or a bullet,
    /// or has one just before.
    fn has_marker(&self, layout: &Layout, from: f64) -> bool {
        let line = &self.rows[self.row].marks;
        let mut before = line.iter().rev().map(|&mark| &self.marks[mark]).skip_while(|mark| mark.start > from - 0.01);
        let Some(last) = before.next().filter(|last| from - last.end < COLUMN_GAP * self.em) else {
            return self.after_marker(layout, from).is_some();
        };
        let mut start = last.start;
        for mark in before {
            if start - mark.end > SPACE * self.em {
                break;
            }
            start = mark.start;
        }
        [from, start].into_iter().any(|start| self.after_marker(layout, start).is_some())
    }

    /// Where the text goes on after the number or the bullet that is at `from`.
    fn after_marker(&self, layout: &Layout, from: f64) -> Option<f64> {
        let mut word = String::new();
        let mut end = f64::INFINITY;
        for &mark in self.rows[self.row].marks.iter().skip_while(|&&mark| self.marks[mark].start < from - 0.01) {
            let mark = &self.marks[mark];
            if mark.start - end > SPACE * self.em {
                // A dash alone in its cell is not one.
                let near = mark.start - end < DASH_GAP * self.em || !matches!(word.trim(), "–" | "—" | "-");
                return (near && is_marker(word.trim())).then_some(mark.start);
            }
            if word.len() > 12 {
                return None;
            }
            word.push_str(layout.shows[mark.place.0].glyph(mark.place.1).map_or("", |glyph| &glyph.text));
            end = mark.end;
        }
        None
    }

    /// The left and right margins of the column that goes over `span`.
    fn margins(&self, page: Bounds, (from, to): (f64, f64)) -> (f64, f64) {
        let (mut starts, mut ends) = (Vec::new(), Vec::new());
        for row in self.rows {
            let mut column: Option<(f64, f64)> = None;
            for piece in pieces(row, self.marks, 2.0 * self.em) {
                let start = self.marks[piece[0]].start;
                let end = piece.iter().map(|&mark| self.marks[mark].end).fold(f64::MIN, f64::max);
                if start < to && end > from {
                    column = Some(column.map_or((start, end), |(first, last)| (first.min(start), last.max(end))));
                }
            }
            if let Some((start, end)) = column {
                starts.push(start);
                ends.push(end);
            }
        }
        starts.sort_by(f64::total_cmp);
        ends.sort_by(|a, b| b.total_cmp(a));
        // Two lines that end together at the far side: the text ends there.
        let together = |sides: &[f64]| match sides {
            [first, second, ..] if (first - second).abs() < 0.05 * self.em => Some(*first),
            _ => None,
        };
        // Otherwise, as far from the edge as the text is on the other side.
        let first = self.marks.first().map_or(page.0[0], |mark| mark.start);
        let last = self.marks.iter().map(|mark| mark.end).fold(f64::MIN, f64::max);
        (
            together(&starts).unwrap_or_else(|| {
                (page.0[0] + (page.0[2] - last).max(0.0)).min(starts.first().copied().unwrap_or(f64::INFINITY))
            }),
            together(&ends).unwrap_or_else(|| {
                (page.0[2] - (first - page.0[0]).max(0.0)).max(ends.first().copied().unwrap_or(f64::MIN))
            }),
        )
    }
}

/// `1.`, `2.3)`, `(a)`, `iv.`, a bullet or a dash.
fn is_marker(word: &str) -> bool {
    if matches!(word, "•" | "◦" | "▪" | "■" | "●" | "○" | "‣" | "⁃" | "∙" | "·" | "–" | "—" | "-" | "*" | "\u{F0B7}") {
        return true;
    }
    let Some(inside) = word.strip_suffix(['.', ')']) else { return false };
    let inside = inside.strip_prefix('(').unwrap_or(inside);
    let numbers = inside.split('.').all(|part| !part.is_empty() && part.len() < 4 && part.chars().all(|c| c.is_ascii_digit()));
    let roman = inside.len() < 6 && !inside.is_empty() && inside.to_ascii_lowercase().chars().all(|c| "ivxl".contains(c));
    let letter = inside.chars().count() == 1 && inside.chars().all(char::is_alphabetic);
    numbers || roman || letter
}

/// The new text, ready to be drawn.
pub(crate) enum Insertion {
    /// In the font of what it replaces: codes and, for a font without a space,
    /// numbers.
    Native { parts: Vec<Part>, advance: f64 },
    /// In another font, whose resource has this name.
    Substitute {
        resource: String,
        /// Each glyph: its code, how far it moves the pen, and if it is a space.
        glyphs: Vec<(Vec<u8>, f64, bool)>,
        format: StringFormat,
        /// What each space is wider by.
        widening: f64,
    },
}

pub(crate) enum Part {
    Code(Vec<u8>),
    /// The same for a space: how wide it is, and how much is added to that.
    Space(Vec<u8>, f64, f64),
    /// Moves the pen this far.
    Gap(f64),
}

impl Insertion {
    /// `parts` of codes of the font `facts`, for the place of `show`.
    pub(crate) fn native(show: &Show, facts: &FontFacts, parts: Vec<Part>) -> Option<Self> {
        let mut advance = 0.0;
        for part in &parts {
            advance += match part {
                Part::Code(code) => show.advance(code, facts.width(code)?),
                Part::Space(_, width, widening) => width + widening,
                Part::Gap(gap) => *gap,
            };
        }
        Some(Self::Native { parts, advance })
    }

    /// `glyphs` (code and width) of a font of the document, for `text`. A space
    /// without a code is `gap` wide.
    pub(crate) fn embedded(show: &Show, resource: String, glyphs: &[(Vec<u8>, f64)], text: &str, gap: f64) -> Self {
        let widening = if glyphs.iter().any(|(code, _)| code.is_empty()) { gap } else { 0.0 };
        let glyphs = glyphs
            .iter()
            .zip(text.chars())
            .map(|((code, width), character)| {
                (code.clone(), if code.is_empty() { 0.0 } else { show.advance(code, *width) }, character.is_whitespace())
            })
            .collect();
        Self::Substitute { resource, glyphs, format: StringFormat::Hexadecimal, widening }
    }

    pub(crate) fn substitute(
        show: &Show,
        substitute: &crate::substitute_font::Substitute,
        resource: String,
        text: &str,
    ) -> Self {
        let mut glyphs = Vec::new();
        let mut format = StringFormat::Literal;
        if let Object::String(bytes, written) = &substitute.text {
            format = *written;
            let length = (bytes.len() / substitute.advances.len().max(1)).max(1);
            for ((code, &width), character) in bytes.chunks(length).zip(&substitute.advances).zip(text.chars()) {
                glyphs.push((code.to_vec(), show.advance(code, width), character.is_whitespace()));
            }
        }
        Self::Substitute { resource, glyphs, format, widening: 0.0 }
    }

    fn advance(&self) -> f64 {
        match self {
            Self::Native { advance, .. } => *advance,
            Self::Substitute { glyphs, widening, .. } => {
                glyphs.iter().map(|&(_, advance, space)| if space { advance + widening } else { advance }).sum()
            }
        }
    }

    /// How many spaces it has.
    fn spaces(&self) -> usize {
        match self {
            Self::Native { parts, .. } => parts.iter().filter(|part| !matches!(part, Part::Code(_))).count(),
            Self::Substitute { glyphs, .. } => glyphs.iter().filter(|(_, _, space)| *space).count(),
        }
    }

    /// How much all its spaces measure together.
    fn space(&self) -> f64 {
        match self {
            Self::Native { parts, .. } => parts
                .iter()
                .map(|part| match part {
                    Part::Code(_) => 0.0,
                    Part::Space(_, width, widening) => width + widening,
                    Part::Gap(gap) => *gap,
                })
                .sum(),
            Self::Substitute { glyphs, widening, .. } => {
                glyphs.iter().filter(|(_, _, space)| *space).map(|(_, width, _)| width + widening).sum()
            }
        }
    }

    /// Makes each space `by` wider.
    fn widen(&mut self, by: f64) {
        let spaces = self.spaces() as f64;
        match self {
            Self::Native { parts, advance } => {
                for part in parts {
                    match part {
                        Part::Code(_) => {}
                        Part::Space(_, _, wider) => *wider += by,
                        Part::Gap(gap) => *gap += by,
                    }
                }
                *advance += spaces * by;
            }
            Self::Substitute { widening, .. } => *widening += by,
        }
    }
}

/// What an operator shows, being put together again.
struct Pieces<'a> {
    show: &'a Show,
    done: Vec<Operation>,
    parts: Vec<Object>,
}

impl<'a> Pieces<'a> {
    fn new(show: &'a Show) -> Self {
        Self { show, done: Vec::new(), parts: Vec::new() }
    }

    fn push(&mut self, code: &[u8]) {
        match self.parts.last_mut() {
            Some(Object::String(bytes, _)) => bytes.extend_from_slice(code),
            _ => self.parts.push(Object::String(code.to_vec(), self.show.format)),
        }
    }

    /// A number, as in a `TJ`: towards the start when positive.
    fn adjust(&mut self, value: f64) {
        let sum = match self.parts.last() {
            Some(Object::Real(before)) => f64::from(*before) + value,
            Some(Object::Integer(before)) => *before as f64 + value,
            _ => {
                self.parts.push(real(value));
                return;
            }
        };
        self.parts.pop();
        self.parts.push(real(sum));
    }

    /// Moves the pen.
    fn shift(&mut self, distance: f64) {
        if distance.abs() > 1e-7 && self.show.unit.abs() > 1e-12 {
            self.adjust(-distance / self.show.unit);
        }
    }

    fn insert(&mut self, insertion: &Insertion, font: &Operation) {
        match insertion {
            Insertion::Native { parts, .. } => {
                for part in parts {
                    match part {
                        Part::Code(code) => self.push(code),
                        Part::Space(code, _, widening) => {
                            self.push(code);
                            self.shift(*widening);
                        }
                        Part::Gap(gap) => self.shift(*gap),
                    }
                }
            }
            Insertion::Substitute { resource, glyphs, format, widening } => {
                self.flush();
                let mut parts = Pieces { show: self.show, done: Vec::new(), parts: Vec::new() };
                for (code, _, space) in glyphs {
                    match parts.parts.last_mut() {
                        Some(Object::String(bytes, _)) => bytes.extend_from_slice(code),
                        _ => parts.parts.push(Object::String(code.clone(), *format)),
                    }
                    if *space {
                        parts.shift(*widening);
                    }
                }
                let size = font.operands.get(1).cloned().unwrap_or(Object::Integer(12));
                self.done.push(Operation::new("Tf", vec![Object::Name(resource.clone().into_bytes()), size]));
                parts.flush();
                self.done.append(&mut parts.done);
                self.done.push(font.clone());
            }
        }
    }

    fn flush(&mut self) {
        if !self.parts.is_empty() {
            self.done.push(Operation::new("TJ", vec![Object::Array(std::mem::take(&mut self.parts))]));
        }
    }

    /// The operators that take the place of `original`.
    fn finish(mut self, original: &Operation) -> Vec<Operation> {
        self.flush();
        // These two also start a line, and one of them sets the spacing.
        let mut out = Vec::new();
        if original.operator == "\"" {
            if let [word, character, ..] = original.operands.as_slice() {
                out.push(Operation::new("Tw", vec![word.clone()]));
                out.push(Operation::new("Tc", vec![character.clone()]));
            }
        }
        if original.operator == "'" || original.operator == "\"" {
            out.push(Operation::new("T*", vec![]));
        }
        out.append(&mut self.done);
        out
    }
}
