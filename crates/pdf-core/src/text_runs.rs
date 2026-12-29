//! Text whose words may look different from one another: a string plus the
//! *runs* that cover it, each a stretch of bytes with one look.

use std::ops::Range;

use crate::{FontStyle, Rgb};

/// How a stretch of a text box looks. The size is not here: a box has one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TextLook {
    /// The installed font family; `None` is the built-in Helvetica.
    pub font: Option<String>,
    pub style: FontStyle,
    pub underline: bool,
    pub color: Rgb,
}

/// Black, plain Helvetica.
impl Default for TextLook {
    fn default() -> Self {
        Self { font: None, style: FontStyle::default(), underline: false, color: Rgb::new(0, 0, 0) }
    }
}

/// `len` bytes of text in one look.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextRun {
    pub len: usize,
    pub look: TextLook,
}

/// Joins neighbours that look the same and drops empty runs — but keeps one,
/// so that an empty text still has a look.
pub fn merged_runs(runs: Vec<TextRun>) -> Vec<TextRun> {
    let mut merged: Vec<TextRun> = Vec::with_capacity(runs.len());
    for run in runs {
        match merged.last_mut() {
            Some(last) if last.len == 0 => *last = run,
            Some(_) if run.len == 0 => {}
            Some(last) if last.look == run.look => last.len += run.len,
            _ => merged.push(run),
        }
    }
    merged
}

/// The runs covering `range` alone. An empty range has the look of the text
/// before it — what would be typed there.
pub fn runs_in(runs: &[TextRun], range: Range<usize>) -> Vec<TextRun> {
    if range.is_empty() {
        return look_before(runs, range.start)
            .map(|look| TextRun { len: 0, look: look.clone() })
            .into_iter()
            .collect();
    }
    let mut start = 0;
    let mut found = Vec::new();
    for run in runs {
        let end = start + run.len;
        let len = end.min(range.end).saturating_sub(start.max(range.start));
        if len > 0 {
            found.push(TextRun { len, look: run.look.clone() });
        }
        start = end;
    }
    found
}

/// `runs` with those covering `range` swapped for `replacement` (of any
/// length: this is also how text is inserted and deleted).
pub fn with_runs_replaced(
    runs: &[TextRun],
    range: Range<usize>,
    replacement: Vec<TextRun>,
) -> Vec<TextRun> {
    let total: usize = runs.iter().map(|run| run.len).sum();
    let part = |range: Range<usize>| if range.is_empty() { Vec::new() } else { runs_in(runs, range) };
    let mut result = part(0..range.start);
    result.extend(replacement);
    result.extend(part(range.end..total));
    if result.is_empty() {
        // Everything was deleted: go on in the look it had.
        result.extend(runs.first().map(|run| TextRun { len: 0, look: run.look.clone() }));
    }
    merged_runs(result)
}

/// The look of the character before `offset`; at the start, of the first.
pub fn look_before(runs: &[TextRun], offset: usize) -> Option<&TextLook> {
    let mut end = 0;
    for run in runs {
        end += run.len;
        if offset <= end && run.len > 0 {
            return Some(&run.look);
        }
    }
    runs.last().map(|run| &run.look)
}

/// Whether `runs` cover `text` exactly, never splitting a character.
pub fn runs_fit(runs: &[TextRun], text: &str) -> bool {
    let mut end = 0;
    for run in runs {
        end += run.len;
        if !text.is_char_boundary(end) {
            return false;
        }
    }
    end == text.len() && !runs.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(bold: bool) -> TextLook {
        TextLook {
            font: None,
            style: FontStyle { bold, italic: false },
            underline: false,
            color: Rgb::new(0, 0, 0),
        }
    }

    fn run(len: usize, bold: bool) -> TextRun {
        TextRun { len, look: look(bold) }
    }

    #[test]
    fn runs_are_cut_replaced_and_joined() {
        let runs = [run(5, false), run(3, true), run(4, false)];
        assert_eq!(runs_in(&runs, 4..9), [run(1, false), run(3, true), run(1, false)]);
        // Restyling the bold word back leaves one run.
        assert_eq!(with_runs_replaced(&runs, 5..8, vec![run(3, false)]), [run(12, false)]);
        // Typing inside a run and deleting across several.
        assert_eq!(
            with_runs_replaced(&runs, 6..6, vec![run(2, true)]),
            [run(5, false), run(5, true), run(4, false)]
        );
        assert_eq!(with_runs_replaced(&runs, 3..10, vec![]), [run(5, false)]);
    }

    #[test]
    fn an_emptied_text_keeps_a_look_and_typing_continues_the_one_before() {
        let runs = [run(5, true), run(3, false)];
        assert_eq!(with_runs_replaced(&runs, 0..8, vec![]), [run(0, true)]);
        assert_eq!(merged_runs(vec![run(0, true), run(2, false)]), [run(2, false)]);
        assert_eq!(look_before(&runs, 0), Some(&look(true)));
        assert_eq!(look_before(&runs, 5), Some(&look(true)));
        assert_eq!(look_before(&runs, 6), Some(&look(false)));
        assert_eq!(runs_in(&runs, 5..5), [run(0, true)]);
    }

    #[test]
    fn runs_must_cover_the_text_without_splitting_a_character() {
        assert!(runs_fit(&[run(1, true), run(2, false)], "aé"));
        assert!(!runs_fit(&[run(2, true), run(1, false)], "aé"));
        assert!(!runs_fit(&[run(1, true)], "aé"));
        assert!(!runs_fit(&[], ""));
    }
}
