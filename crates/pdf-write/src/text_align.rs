//! Guesses how a line of text is aligned from what is around it: the lines of
//! its paragraph or of its column of a table, the box or the picture it goes
//! with, and the margins of the page. A page does not say it anywhere.
//!
//! Only geometry, measured along the line. When in doubt, the answer is left.

use pdf_core::TextAlignment;

/// A piece of a line of text, up to the end of its column or cell.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Segment {
    pub(crate) from: f64,
    pub(crate) to: f64,
    pub(crate) baseline: f64,
    pub(crate) em: f64,
}

/// The line that is asked about and what is around it.
pub(crate) struct Scene {
    pub(crate) line: Segment,
    /// How many spaces between words it has.
    pub(crate) gaps: usize,
    /// It starts with a number or a bullet, or has one just before.
    pub(crate) marker: bool,
    /// Those of the other lines of the page that are above or below this one.
    pub(crate) others: Vec<Segment>,
    /// The sides of the smallest cell or box around it.
    pub(crate) container: Option<(f64, f64)>,
    /// The sides of the pictures and drawings just above or below.
    pub(crate) pictures: Vec<(f64, f64)>,
    /// Where all the other text of the page starts and ends.
    pub(crate) text_area: Option<(f64, f64)>,
    pub(crate) page: (f64, f64),
}

/// Two places closer than this many ems are the same.
const SAME: f64 = 0.08;
/// The first line of a paragraph starts at most this many ems further in.
const INDENT: f64 = 4.0;
/// A justified line is at least this long, in ems.
const LONG: f64 = 10.0;
/// The cells of a narrow column are shorter than this, in ems.
const NARROW: f64 = 5.0;

/// Where the lines of `paragraph` start, if that is before `from`.
fn start_of(paragraph: &[Segment], from: f64) -> f64 {
    paragraph.iter().map(|other| other.from).fold(from, f64::min)
}

impl Scene {
    pub(crate) fn alignment(&self) -> TextAlignment {
        if self.marker {
            return TextAlignment::Left;
        }
        let paragraph = self.paragraph();
        if self.is_justified(&paragraph) {
            return TextAlignment::Justified;
        }
        // The farther the lines, the more of them have to agree.
        self.like(&paragraph, 1)
            .or_else(|| self.like(&self.around(3.2), 2))
            .or_else(|| [2.5, 5.0, 8.0].into_iter().find_map(|step| self.in_narrow_column(step)))
            .or_else(|| self.like(&self.others, self.others.len() / 2 + 1))
            .or_else(|| self.in_block())
            .or_else(|| self.in_container())
            .or_else(|| self.under_picture())
            .or_else(|| self.on_page())
            .unwrap_or_default()
    }

    /// The smallest letters, this line's or the usual ones around.
    fn em(&self) -> f64 {
        let mut ems: Vec<f64> = self.others.iter().map(|other| other.em).collect();
        ems.sort_by(f64::total_cmp);
        ems.get(ems.len() / 2).map_or(self.line.em, |&usual| usual.min(self.line.em))
    }

    fn same(&self, a: f64, b: f64) -> bool {
        (a - b).abs() < SAME * self.em()
    }

    fn same_middle(&self, (from, to): (f64, f64)) -> bool {
        self.same((from + to) / 2.0, (self.line.from + self.line.to) / 2.0)
    }

    /// The lines above and below, while each is at most `step` ems from the last.
    /// Of a line with several pieces here (a title over a table) none counts.
    fn around(&self, step: f64) -> Vec<Segment> {
        let mut found = Vec::new();
        for side in [-1.0, 1.0] {
            let away = |other: &Segment| (other.baseline - self.line.baseline) * side;
            let mut there: Vec<Segment> = self.others.iter().copied().filter(|other| away(other) > 0.0).collect();
            there.sort_by(|a, b| away(a).total_cmp(&away(b)));
            let mut last = self.line;
            for row in there.chunk_by(|a, b| a.baseline == b.baseline) {
                let next = row[0];
                if (next.baseline - last.baseline).abs() > step * last.em.max(next.em) {
                    break;
                }
                last = next;
                if row.len() == 1 {
                    found.push(next);
                }
            }
        }
        found
    }

    /// The lines around that are set as this one: with the same letters and as far
    /// from each other as this one is from the closest.
    fn paragraph(&self) -> Vec<Segment> {
        let near = self.around(1.7);
        let alike = |other: &Segment| (other.em - self.line.em).abs() < 0.05 * self.line.em;
        let away = |other: &Segment| (other.baseline - self.line.baseline).abs();
        let step = near.iter().filter(|other| alike(other)).map(away).fold(f64::INFINITY, f64::min);
        let mut found = Vec::new();
        for side in [-1.0, 1.0] {
            let mut last = self.line.baseline;
            for other in near.iter().filter(|other| (other.baseline - self.line.baseline) * side > 0.0) {
                if !alike(other) || (other.baseline - last).abs() > 1.15 * step {
                    break;
                }
                last = other.baseline;
                found.push(*other);
            }
        }
        found
    }

    /// In a justified paragraph all lines but the last end together, and all but
    /// the first start together.
    fn is_justified(&self, paragraph: &[Segment]) -> bool {
        let Segment { from, to, em, .. } = self.line;
        if self.gaps < 2 || to - from < LONG * em {
            return false;
        }
        // (LibreOffice does not end them at exactly the same place.)
        let ends = |other: &&Segment| (other.to - to).abs() < 1.5 * SAME * em;
        let ending = paragraph.iter().filter(ends).count();
        // Of the lines of this column that almost get this far, most do; without
        // justifying, each ends wherever its words do.
        let column = self.others.iter().filter(|other| self.same(other.from, from) || self.same(other.from, start_of(paragraph, from)));
        let (reaching, short): (Vec<&Segment>, Vec<&Segment>) =
            column.filter(|other| other.to > to - 3.0 * em).partition(ends);
        let longest = 2 * short.len() <= reaching.len() + 1 && !short.iter().any(|other| other.to > to);
        let starting = |at: f64| paragraph.iter().filter(|other| self.same(other.from, at)).count();
        let indented = paragraph
            .iter()
            .any(|other| other.from < from && from - other.from < INDENT * em && starting(other.from) > 1);
        if ending > 0 && longest && 5 * (ending + 1) >= 2 * (paragraph.len() + 1) && (starting(from) > 0 || indented) {
            return true;
        }
        // Or it fills the column that the rest of the page has.
        longest && self.block().is_some_and(|(left, right)| self.same(to, right) && from - left < INDENT * em)
    }

    /// What the line has in common with most of `lines`, and with `least` of them.
    fn like(&self, lines: &[Segment], least: usize) -> Option<TextAlignment> {
        let Segment { from, to, .. } = self.line;
        let (mut left, mut right, mut middle, mut compared) = (0, 0, 0, 0);
        for other in lines {
            let (start, end) = (self.same(other.from, from), self.same(other.to, to));
            // One as long as this says nothing.
            if start && end {
                continue;
            }
            compared += 1;
            if start {
                left += 1;
            } else if end {
                right += 1;
            } else if self.same_middle((other.from, other.to)) {
                middle += 1;
            }
        }
        let most = left.max(right).max(middle);
        let agreed = [left, right, middle].iter().filter(|&&votes| votes == most).count() == 1;
        if most < least || !agreed || (2 * most < compared && most < 3) {
            return None;
        }
        Some(if left == most {
            TextAlignment::Left
        } else if middle == most {
            TextAlignment::Center
        } else if self.is_indented(lines) {
            return None;
        } else {
            TextAlignment::Right
        })
    }

    /// In a column of short cells ("Yes", "No", "—") most are as wide as this one
    /// and say nothing. The few others are enough if they all agree; those of its
    /// table, whose rows are at most `step` ems apart.
    fn in_narrow_column(&self, step: f64) -> Option<TextAlignment> {
        let narrow = |line: &Segment| line.to - line.from < NARROW * self.em();
        if !narrow(&self.line) {
            return None;
        }
        // (A longer line between them ends the table.)
        let around = self.around(step);
        let side = |up: bool| around.iter().copied().filter(move |line| (line.baseline > self.line.baseline) == up).take_while(narrow);
        let cells: Vec<Segment> = side(true).chain(side(false)).collect();
        let twin = |other: &&Segment| self.same(other.from, self.line.from) && self.same(other.to, self.line.to);
        let different = cells.len() - cells.iter().filter(twin).count();
        if cells.len() < 2 || different == 0 {
            return None;
        }
        self.like(&cells, different)
    }

    /// Whether this is a long line that starts a little further in than another
    /// that ends with it: more likely the first one of a paragraph.
    fn is_indented(&self, lines: &[Segment]) -> bool {
        let Segment { from, to, em, .. } = self.line;
        let indent = |other: &Segment| from - other.from;
        to - from > LONG * em
            && lines.iter().any(|other| self.same(other.to, to) && indent(other) > 0.0 && indent(other) < INDENT * em)
    }

    /// The column of justified text that the line is in: where at least two
    /// long lines both start and end.
    fn block(&self) -> Option<(f64, f64)> {
        let Segment { from, to, em, .. } = self.line;
        let slack = SAME * em;
        self.others
            .iter()
            .filter(|other| other.to - other.from > LONG * other.em && other.from < from + slack && other.to > to - slack)
            .map(|other| {
                let alike = |line: &&Segment| self.same(line.from, other.from) && self.same(line.to, other.to);
                (self.others.iter().filter(alike).count(), (other.from, other.to))
            })
            // Where some lines go further, those that end together do by chance.
            .filter(|&(alike, (left, right))| {
                alike > 1 && !self.others.iter().any(|line| self.same(line.from, left) && line.to > right + 2.0 * slack)
            })
            .max_by_key(|&(alike, _)| alike)
            .map(|(_, sides)| sides)
    }

    fn in_block(&self) -> Option<TextAlignment> {
        self.block().and_then(|sides| self.between(sides))
    }

    /// How the line is placed between two sides, if that is clear.
    fn between(&self, (left, right): (f64, f64)) -> Option<TextAlignment> {
        let Segment { from, to, em, .. } = self.line;
        if self.same(from, left) {
            return Some(TextAlignment::Left);
        }
        if self.same_middle((left, right)) && from - left > 0.5 * em {
            return Some(TextAlignment::Center);
        }
        // (A column of cells that are all as wide could be any.)
        let twins = self.others.iter().any(|other| self.same(other.from, from) && self.same(other.to, to));
        (self.same(to, right) && from - left > INDENT * em && !twins).then_some(TextAlignment::Right)
    }

    /// The same inside a cell, where the text does not touch the sides.
    fn in_container(&self) -> Option<TextAlignment> {
        let (left, right) = self.container?;
        let em = self.line.em;
        let (before, after) = (self.line.from - left, right - self.line.to);
        let near = 1.2 * em;
        // As wide as the cell: it could be any.
        if before < near && after < near {
            None
        } else if self.same_middle((left, right)) {
            Some(TextAlignment::Center)
        } else if after < near && before > 2.0 * after + em {
            Some(TextAlignment::Right)
        } else {
            Some(TextAlignment::Left)
        }
    }

    fn under_picture(&self) -> Option<TextAlignment> {
        self.pictures.iter().any(|&sides| self.same_middle(sides)).then_some(TextAlignment::Center)
    }

    fn on_page(&self) -> Option<TextAlignment> {
        let area = self.text_area.and_then(|area| self.between(area));
        area.or_else(|| {
            let (left, right) = self.page;
            (self.same_middle((left, right)) && self.line.from - left > self.line.em).then_some(TextAlignment::Center)
        })
    }
}
