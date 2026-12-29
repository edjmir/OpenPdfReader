//! Changing how words of a text box look, and telling what a stretch of it
//! looks like. Pure logic over the runs of `pdf_core`.

use std::ops::Range;

use pdf_core::{merged_runs, runs_in, with_runs_replaced, FontStyle, Rgb, TextRun};

use crate::text_fonts::{TextFonts, BUILT_IN_FONT_NAME};

/// A change made with the text controls; what is `None` stays as it is.
#[derive(Debug, Clone, Default)]
pub struct LookChange {
    /// The new font (inner `None`: Helvetica).
    pub font: Option<Option<String>>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub color: Option<Rgb>,
}

/// What the text controls show for a stretch of text: `None` where its words
/// differ, "on" only where all of them are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommonLook {
    pub font: Option<Option<String>>,
    pub style: FontStyle,
    pub underline: bool,
    pub color: Option<Rgb>,
}

impl CommonLook {
    pub fn of(runs: &[TextRun]) -> Self {
        let looks = || runs.iter().map(|run| &run.look);
        let first = looks().next().cloned().unwrap_or_default();
        Self {
            style: FontStyle {
                bold: looks().all(|look| look.style.bold),
                italic: looks().all(|look| look.style.italic),
            },
            underline: looks().all(|look| look.underline),
            color: looks().all(|look| look.color == first.color).then_some(first.color),
            font: looks().all(|look| look.font == first.font).then_some(first.font),
        }
    }
}

/// What a font is called on screen.
pub fn font_name(font: Option<&str>) -> &str {
    font.unwrap_or(BUILT_IN_FONT_NAME)
}

/// What a style is called on screen.
fn style_name(style: FontStyle) -> &'static str {
    match (style.bold, style.italic) {
        (false, false) => "regular",
        (true, false) => "bold",
        (false, true) => "italic",
        (true, true) => "bold italic",
    }
}

/// Applies `change` to the part `range` of `text` and returns all its runs,
/// with a remark when a new font lacks the style the words had. Refused, with
/// the reason for the user, when a font has no such style or lacks
/// characters that are already there.
pub fn restyled(
    text: &str,
    runs: &[TextRun],
    range: Range<usize>,
    change: &LookChange,
    fonts: &TextFonts,
) -> Result<(Vec<TextRun>, Option<String>), String> {
    let mut remark = None;
    let mut changed = Vec::new();
    let mut start = range.start;
    for run in runs_in(runs, range.clone()) {
        let words = text.get(start..start + run.len).unwrap_or_default();
        start += run.len;
        let mut look = run.look;
        look.style.bold = change.bold.unwrap_or(look.style.bold);
        look.style.italic = change.italic.unwrap_or(look.style.italic);
        look.underline = change.underline.unwrap_or(look.underline);
        look.color = change.color.unwrap_or(look.color);
        if let Some(font) = &change.font {
            look.font = font.clone();
            let nearest = fonts.nearest_style(look.font.as_deref(), look.style);
            if nearest != look.style {
                let name = font_name(look.font.as_deref());
                remark = Some(format!("{name} has no {}", style_name(look.style)));
                look.style = nearest;
            }
        }
        // Colour and underline work with any font, present or not.
        if change.font.is_some() || change.bold.is_some() || change.italic.is_some() {
            let name = font_name(look.font.as_deref());
            let face = fonts
                .face(look.font.as_deref(), look.style)
                .ok_or_else(|| format!("{name} has no {}", style_name(look.style)))?;
            let missing: String = face.unsupported(words).into_iter().collect();
            if !missing.is_empty() {
                return Err(format!("{name} cannot draw “{missing}”"));
            }
        }
        changed.push(TextRun { len: run.len, look });
    }
    Ok((with_runs_replaced(runs, range, changed), remark))
}

/// Typed text made fit to be written: without the blanks around it, and with
/// "?" for the characters its font lacks (rather than lose the whole box to
/// one of them), which are returned by font name.
pub fn cleaned(
    text: &str,
    runs: &[TextRun],
    fonts: &TextFonts,
) -> (String, Vec<TextRun>, Vec<(String, String)>) {
    let kept = text.len() - text.trim_start().len()..text.trim_end().len();
    let mut result = String::with_capacity(text.len());
    let mut result_runs = Vec::new();
    let mut lacking: Vec<(String, String)> = Vec::new();
    if kept.is_empty() {
        return (result, merged_runs(runs_in(runs, 0..0)), lacking);
    }
    let mut start = kept.start;
    for run in runs_in(runs, kept) {
        let words = text.get(start..start + run.len).unwrap_or_default();
        start += run.len;
        let missing = fonts.face_or_built_in(&run.look).unsupported(words);
        let written: String = words
            .chars()
            .filter(|character| *character != '\r')
            .map(|character| if missing.contains(&character) { '?' } else { character })
            .collect();
        if !missing.is_empty() {
            let name = font_name(run.look.font.as_deref()).to_owned();
            lacking.push((name, missing.into_iter().collect()));
        }
        result.push_str(&written);
        result_runs.push(TextRun { len: written.len(), look: run.look });
    }
    (result, merged_runs(result_runs), lacking)
}

#[cfg(test)]
mod tests {
    use pdf_core::TextLook;

    use super::*;

    fn plain(len: usize) -> Vec<TextRun> {
        vec![TextRun { len, look: TextLook::default() }]
    }

    #[test]
    fn a_change_touches_only_the_chosen_words() {
        let fonts = TextFonts::default();
        let red = Rgb::new(200, 0, 0);
        let text = "one two three";
        let change = LookChange { color: Some(red), underline: Some(true), ..LookChange::default() };
        let (runs, remark) = restyled(text, &plain(13), 4..7, &change, &fonts).unwrap();
        assert_eq!(remark, None);
        let seen: Vec<(usize, Rgb, bool)> =
            runs.iter().map(|run| (run.len, run.look.color, run.look.underline)).collect();
        let black = Rgb::new(0, 0, 0);
        assert_eq!(seen, [(4, black, false), (3, red, true), (6, black, false)]);

        // Bold across words that differ keeps what else they have.
        let bold = LookChange { bold: Some(true), ..LookChange::default() };
        let (runs, _) = restyled(text, &runs, 0..13, &bold, &fonts).unwrap();
        assert_eq!(runs.len(), 3);
        assert!(runs.iter().all(|run| run.look.style.bold));
        assert_eq!(runs[1].look.color, red);
    }

    #[test]
    fn what_a_font_cannot_do_is_refused_with_the_reason() {
        let fonts = TextFonts::default();
        let runs = [TextRun {
            len: 2,
            look: TextLook { font: Some("No Such Family 42".to_owned()), ..TextLook::default() },
        }];
        let bold = LookChange { bold: Some(true), ..LookChange::default() };
        assert!(restyled("Ω", &runs, 0..2, &bold, &fonts).is_err());
        let helvetica = LookChange { font: Some(None), ..LookChange::default() };
        let refusal = restyled("Ω", &runs, 0..2, &helvetica, &fonts).unwrap_err();
        assert_eq!(refusal, "Helvetica cannot draw “Ω”");
        // Recolouring needs nothing from the font.
        let color = LookChange { color: Some(Rgb::new(1, 2, 3)), ..LookChange::default() };
        assert!(restyled("Ω", &runs, 0..2, &color, &fonts).is_ok());
    }

    #[test]
    fn the_controls_show_what_all_the_words_share() {
        let bold = TextLook { style: FontStyle { bold: true, italic: false }, ..TextLook::default() };
        let blue = TextLook { color: Rgb::new(0, 0, 200), ..bold.clone() };
        let common = CommonLook::of(&[TextRun { len: 1, look: bold }, TextRun { len: 1, look: blue }]);
        assert_eq!(common.font, Some(None));
        assert_eq!((common.style.bold, common.style.italic, common.underline), (true, false, false));
        assert_eq!(common.color, None);
    }

    #[test]
    fn typed_text_is_trimmed_and_stray_characters_become_question_marks() {
        let fonts = TextFonts::default();
        let bold = TextLook { style: FontStyle { bold: true, italic: false }, ..TextLook::default() };
        let text = " aΩ\r\nñ  ";
        let runs = [TextRun { len: 4, look: TextLook::default() }, TextRun { len: 6, look: bold }];
        let (clean, runs, lacking) = cleaned(text, &runs, &fonts);
        assert_eq!(clean, "a?\nñ");
        assert_eq!(runs.iter().map(|run| run.len).collect::<Vec<_>>(), [2, 3]);
        assert_eq!(lacking, [("Helvetica".to_owned(), "Ω".to_owned())]);
        let (clean, runs, _) = cleaned(" \n ", &plain(3), &fonts);
        assert_eq!((clean.as_str(), runs), ("", plain(0)));
    }
}
