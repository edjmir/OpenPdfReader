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
use pdf_core::PageRect;

use crate::annotations::PageFrame;
use crate::content_stream::PICTURE;
use crate::font_facts::FontFacts;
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
    /// What follows, and moves.
    following: HashSet<Place>,
    graphics: Vec<usize>,
    /// The space there usually is between two words here.
    word_gap: Option<f64>,
    /// The end of what is there to write on.
    margin: f64,
    /// All that stays: nothing may end up over it.
    obstacles: Vec<Bounds>,
}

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
        let row = rows
            .iter()
            .position(|row| row.marks.iter().any(|&mark| marks[mark].place == first))
            .or_else(|| nearest(&rows, baseline))
            .ok_or(UnsafeEdit::UnknownPlace)?;
        let line = Neighbourhood { marks: &marks, rows: &rows, walls: &walls, row, em };

        // From the change to each side, until the column ends.
        let own = |place: &Place| removed.contains(place);
        let mut from = start;
        for &mark in rows[row].marks.iter().rev() {
            let mark = &marks[mark];
            if mark.start < start && !own(&mark.place) {
                if line.parts(mark.end, from) {
                    break;
                }
                from = from.min(mark.start);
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
            following,
            graphics: Vec::new(),
            word_gap,
            margin: line.margin(measured(&area.corners(), axes), (from, to)),
            obstacles: Vec::new(),
        };
        change.graphics = (0..layout.graphics.len())
            .filter(|&index| change.takes(&layout.graphics[index], line.nearest_text(&layout.graphics[index], axes)))
            .collect();
        change.obstacles = marks
            .iter()
            .filter(|mark| !change.removed.contains(&mark.place) && !change.following.contains(&mark.place))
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

    /// Whether a drawing belongs to what follows the change: a fraction bar, the
    /// rest of an underline, a small picture. `near` tells if it is closer to
    /// this line than to the others.
    fn takes(&self, graphic: &Graphic, near: bool) -> bool {
        let Bounds([left, bottom, right, top]) = measured(&graphic.points, self.axes);
        let em = self.em;
        let inside = left > self.from - 0.15 * em && right < self.to + 0.15 * em;
        let level = bottom > self.baseline - 1.1 * em && top < self.baseline + 1.6 * em;
        let wall = graphic.path && right - left < 0.2 * em && top - bottom > 0.9 * em;
        let after = if graphic.path { right > self.end - 0.1 * em } else { left > self.end - 0.1 * em };
        near && inside && level && after && !wall
    }

    /// Whether a point is past the change, and so moves with what follows.
    fn follows(&self, along: f64) -> bool {
        along > self.end - 0.15 * self.em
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

    /// How far what follows has to move for `advance` to take the place of what
    /// is removed (in the units of the text of the first operator).
    fn distance(&self, layout: &Layout, advance: f64) -> f64 {
        self.start + advance * layout.shows[self.first.0].scale() - self.end
    }

    /// What would be wrong with the page.
    pub(crate) fn crowding(&self, layout: &Layout, insertion: &Insertion) -> Crowding {
        let distance = self.distance(layout, insertion.advance());
        let new = Bounds([
            self.start,
            self.baseline - 0.2 * self.em,
            self.start + insertion.advance() * layout.shows[self.first.0].scale(),
            self.baseline + 0.7 * self.em,
        ]);
        let old = Bounds([self.start, new.0[1], self.end, new.0[3]]);
        let mut pairs = vec![(old, new, layout.shows[self.first.0].clip)];
        for mark in marks(layout, self.axes) {
            if self.following.contains(&mark.place) {
                let before = mark.bounds();
                let [x0, y0, x1, y1] = before.0;
                let after = Bounds([x0 + distance, y0, x1 + distance, y1]);
                pairs.push((before, after, layout.shows[mark.place.0].clip));
            }
        }
        let slack = 0.04 * self.em;
        // Two words with no space between them are one on top of the other.
        let near = |Bounds([x0, y0, x1, y1]): Bounds| Bounds([x0, y0, x1 + 0.14 * self.em, y1]);
        let mut crowding = Crowding::default();
        for (before, after, clip) in pairs {
            let (was, is) = (before.0[2], after.0[2]);
            let longer = is > was + 0.01;
            let limit = clip.map_or(f64::INFINITY, |clip| measured(&clip.corners(), self.axes).0[2]);
            crowding.past_margin |= longer && is > self.margin.min(limit) + 0.5;
            crowding.overlaps |= self
                .obstacles
                .iter()
                .any(|&other| near(after).touches(other, slack) && !near(before).touches(other, slack));
        }
        // A wall is thinner than any slack.
        crowding.overlaps |= self.obstacles.iter().any(|other| {
            let [left, bottom, right, top] = other.0;
            right - left < 0.2 * self.em
                && left > self.to - 0.1 * self.em
                && left < self.to.max(self.end) + distance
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
        let distance = self.distance(layout, insertion.advance());
        let mut written: HashMap<usize, Vec<Operation>> = HashMap::new();
        // How far the pen is from where it was at the same glyph.
        let mut off = 0.0;
        for (order, show) in layout.shows.iter().enumerate() {
            if show.placed {
                off = 0.0;
            }
            let touched = show.glyphs().any(|(item, _)| {
                self.removed.contains(&(order, item)) || self.following.contains(&(order, item))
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
                            line.shift(-off);
                            line.insert(insertion, &operations[show.font_index]);
                            off = insertion.advance();
                        }
                        if gone {
                            off -= glyph.advance;
                            continue;
                        }
                        let wanted =
                            if self.following.contains(&place) { distance / show.scale() } else { 0.0 };
                        line.shift(wanted - off);
                        off = wanted;
                        line.push(&glyph.code);
                    }
                }
            }
            written.insert(show.index, line.finish(&operations[show.index]));
        }

        let step = self.axes.step(distance);
        for &index in &self.graphics {
            let graphic = &layout.graphics[index];
            let Some(local) = undone(graphic.matrix, step) else { continue };
            if graphic.path {
                for index in graphic.operators.clone() {
                    if let Some(moved) = self.moved_path(&operations[index], graphic.matrix, local) {
                        written.insert(index, vec![moved]);
                    }
                }
            } else {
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

    /// A path operator with its points past the change moved by `step`.
    fn moved_path(&self, operation: &Operation, matrix: Matrix, step: Point) -> Option<Operation> {
        let follows = |point: Point| self.follows(self.axes.measure(apply(matrix, point)).0);
        let moved = |(x, y): Point| if follows((x, y)) { (x + step.0, y + step.1) } else { (x, y) };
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
    pub(crate) fn shift(&self, layout: &Layout, insertion: &Insertion, frame: PageFrame) -> LineShift {
        LineShift {
            frame,
            axes: self.axes,
            baseline: self.baseline,
            em: self.em,
            from: self.from,
            to: self.to,
            end: self.end,
            distance: self.distance(layout, insertion.advance()),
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
    end: f64,
    distance: f64,
}

impl LineShift {
    /// Where an area over the page (a link, a highlight) has to be to stay over
    /// the same words. `None` when it can stay where it is.
    pub(crate) fn follow(&self, area: Bounds) -> Option<Bounds> {
        let Bounds([left, bottom, right, top]) = measured(&area.corners(), self.axes);
        let em = self.em;
        let middle = (bottom + top) / 2.0;
        let past = |along: f64| along > self.end - 0.15 * em;
        if !(self.baseline - 0.5 * em..=self.baseline + 1.1 * em).contains(&middle)
            || top - bottom > 2.5 * em
            || left < self.from - 0.5 * em
            || right > self.to + 0.5 * em
            || !past(right)
        {
            return None;
        }
        let (dx, dy) = self.axes.step(self.distance);
        let corners = area.corners().map(|(x, y)| {
            if past(self.axes.measure((x, y)).0) { (x + dx, y + dy) } else { (x, y) }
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
            marks.push(Mark { place: (order, item), start: a.min(b), end: a.max(b), baseline, em: show.em(), dot: glyph.text == "." });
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
        .filter(|&gap| gap > 0.15 * row.em && gap < 1.5 * row.em)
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
                    let left = row.marks.iter().map(ends).any(|(_, end)| end < b && end > a - 12.0 * self.em);
                    let right = row.marks.iter().map(ends).any(|(start, _)| start > a && start < b + 12.0 * self.em);
                    left && right
                })
                .min_by(|a, b| (a.baseline - baseline).abs().total_cmp(&(b.baseline - baseline).abs()))
                .filter(|row| (row.baseline - baseline).abs() < 3.5 * self.em);
            let Some(next) = next else { continue };
            let through = next.marks.iter().any(|&mark| {
                self.marks[mark].start < b - 0.15 * self.em && self.marks[mark].end > a + 0.15 * self.em
            });
            if through { crossed += 1 } else { open += 1 }
            // The lines of a column, or the cells, start at the same place.
            if self.gaps(next).any(|(_, start)| (start - b).abs() < 0.03 * self.em) {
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
        let usual = others.get(others.len() / 2);
        let wider = usual.is_none_or(|usual| gap > 1.3 * usual);
        // (Letters that are all as wide line up without being columns.)
        if (aligned == 2 && usual.is_none_or(|usual| gap > 1.05 * usual)) || (aligned == 1 && wider) {
            return true;
        }
        match (open, crossed) {
            (0, 0) => gap > 2.0,
            (_, 0) => gap > 1.0 || (open == 2 && wider),
            (0, _) => false,
            _ => gap > 1.5,
        }
    }

    /// Whether a row of dots, as in a table of contents, starts here. It stays:
    /// it is lined up with those of the other lines.
    fn leads_from(&self, start: f64) -> bool {
        let line = &self.rows[self.row].marks;
        let dots: Vec<&Mark> = line
            .iter()
            .map(|&mark| &self.marks[mark])
            .skip_while(|mark| mark.start < start - 0.01)
            .take_while(|mark| mark.dot)
            .collect();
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
                && row.marks.iter().any(|&mark| self.marks[mark].start < right && self.marks[mark].end > left)
                && self.is_text(row, (left, right), (f64::INFINITY, f64::MIN))
        })
    }

    /// The right margin of the column that goes over `span`.
    fn margin(&self, page: Bounds, (from, to): (f64, f64)) -> f64 {
        let mut ends = Vec::new();
        for row in self.rows {
            let mut column: Option<f64> = None;
            for piece in pieces(row, self.marks, 2.0 * self.em) {
                let end = piece.iter().map(|&mark| self.marks[mark].end).fold(f64::MIN, f64::max);
                if self.marks[piece[0]].start < to && end > from {
                    column = Some(column.map_or(end, |column| column.max(end)));
                }
            }
            ends.extend(column);
        }
        ends.sort_by(|a, b| b.total_cmp(a));
        // Two lines that end together at the far right: justified text.
        if let [first, second, ..] = ends[..] {
            if first - second < 0.05 * self.em {
                return first;
            }
        }
        // Otherwise, as far from the edge as the text is on the other side.
        let left = self.marks.first().map_or(page.0[0], |mark| mark.start);
        (page.0[2] - (left - page.0[0]).max(0.0)).max(ends.first().copied().unwrap_or(f64::MIN))
    }
}

/// The new text, ready to be drawn.
pub(crate) enum Insertion {
    /// In the font of what it replaces: codes and, for a font without a space,
    /// numbers.
    Native { parts: Vec<Part>, advance: f64 },
    /// In another font, whose resource has this name.
    Substitute { resource: String, text: Object, advance: f64 },
}

pub(crate) enum Part {
    Code(Vec<u8>),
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
                Part::Gap(gap) => *gap,
            };
        }
        Some(Self::Native { parts, advance })
    }

    pub(crate) fn substitute(show: &Show, substitute: &crate::substitute_font::Substitute) -> Self {
        let mut advance = 0.0;
        if let Object::String(bytes, _) = &substitute.text {
            let length = (bytes.len() / substitute.advances.len().max(1)).max(1);
            for (code, &width) in bytes.chunks(length).zip(&substitute.advances) {
                advance += show.advance(code, width);
            }
        }
        Self::Substitute { resource: substitute.resource.clone(), text: substitute.text.clone(), advance }
    }

    fn advance(&self) -> f64 {
        match self {
            Self::Native { advance, .. } | Self::Substitute { advance, .. } => *advance,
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
                        Part::Gap(gap) => self.shift(*gap),
                    }
                }
            }
            Insertion::Substitute { resource, text, .. } => {
                self.flush();
                let size = font.operands.get(1).cloned().unwrap_or(Object::Integer(12));
                self.done.push(Operation::new("Tf", vec![Object::Name(resource.clone().into_bytes()), size]));
                self.done.push(Operation::new("Tj", vec![text.clone()]));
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
