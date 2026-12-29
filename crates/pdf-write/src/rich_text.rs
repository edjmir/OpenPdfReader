//! The looks of a text box as the annotation stores them: the CSS-like style
//! string `/DS` for the box, and the rich text `/RC` (a small XHTML subset,
//! PDF 32000 §12.7.3.4) when its words differ.

use pdf_core::{merged_runs, FontStyle, Rgb, TextLook, TextRun};

/// `look` as style declarations; `font_size` in points.
pub(crate) fn style_of(look: &TextLook, font_size: &str) -> String {
    format!(
        "font-family:'{}'; font-weight:{}; font-style:{}; text-decoration:{}; font-size:{font_size}pt; color:{}",
        look.font.as_deref().unwrap_or("Helvetica"),
        if look.style.bold { "bold" } else { "normal" },
        if look.style.italic { "italic" } else { "normal" },
        if look.underline { "underline" } else { "none" },
        look.color.to_hex()
    )
}

/// The look `style` declares; what it leaves out is taken from `base`.
pub(crate) fn look_from_style(style: &str, base: &TextLook) -> TextLook {
    let lower = |name| property(style, name).map(str::to_ascii_lowercase);
    let family = property(style, "font-family")
        .and_then(|value| value.split(',').next())
        .map(|family| family.trim().trim_matches(['\'', '"']).trim())
        .filter(|family| !family.is_empty());
    TextLook {
        font: match family {
            Some(family) if family.eq_ignore_ascii_case("Helvetica") => None,
            Some(family) => Some(family.to_owned()),
            None => base.font.clone(),
        },
        style: FontStyle {
            bold: lower("font-weight").map_or(base.style.bold, |weight| {
                weight == "bold" || weight.parse::<u32>().is_ok_and(|weight| weight >= 600)
            }),
            italic: lower("font-style")
                .map_or(base.style.italic, |slant| slant == "italic" || slant == "oblique"),
        },
        underline: lower("text-decoration").map_or(base.underline, |line| {
            line.split_ascii_whitespace().any(|word| word == "underline" || word == "word")
        }),
        color: property(style, "color").and_then(Rgb::from_hex).unwrap_or(base.color),
    }
}

fn property<'a>(style: &'a str, name: &str) -> Option<&'a str> {
    style.split(';').find_map(|declaration| {
        let (property, value) = declaration.split_once(':')?;
        property.trim().eq_ignore_ascii_case(name).then_some(value.trim())
    })
}

/// `text` as rich text: a paragraph per line, a span per run.
pub(crate) fn rich_text(text: &str, runs: &[TextRun], font_size: &str) -> String {
    let mut body = String::from(
        "<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\" \
         xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\" \
         xfa:APIVersion=\"Acrobat:11.0.0\" xfa:spec=\"2.0.2\"><p>",
    );
    let mut start = 0;
    for run in runs {
        let part = text.get(start..start + run.len).unwrap_or_default();
        start += run.len;
        let style = escaped(&style_of(&run.look, font_size));
        for (index, line) in part.split('\n').enumerate() {
            if index > 0 {
                // The line break itself has a look too.
                body.push_str(&format!("</p><p style=\"{style}\">"));
            }
            if !line.is_empty() {
                body.push_str(&format!("<span style=\"{style}\">{}</span>", escaped(line)));
            }
        }
    }
    body.push_str("</p></body>");
    body
}

/// The runs `rich` gives `text`. `None` when it says something else than
/// `text` (which is what counts) or is not understood: the box then shows in
/// its one look.
pub(crate) fn runs_from_rich_text(rich: &str, text: &str, base: &TextLook) -> Option<Vec<TextRun>> {
    let mut said = String::new();
    let mut runs = Vec::new();
    let mut looks = vec![base.clone()];
    let (mut any_paragraph, mut in_paragraph) = (false, false);
    let mut say = |part: &str, look: &TextLook| {
        said.push_str(part);
        runs.push(TextRun { len: part.len(), look: look.clone() });
    };
    let mut rest = rich;
    while let Some(open) = rest.find('<') {
        let look = looks.last()?;
        // Text outside paragraphs is only the file's own formatting.
        if in_paragraph {
            say(&unescaped(&rest[..open])?, look);
        }
        let close = open + rest[open..].find('>')?;
        let tag = &rest[open + 1..close];
        rest = &rest[close + 1..];
        if tag.starts_with(['?', '!']) {
            continue;
        }
        let closing = tag.starts_with('/');
        let name = tag.trim_start_matches('/').split([' ', '\t', '\n', '/']).next()?;
        if closing {
            in_paragraph &= name != "p";
            // The base stays: a stray closing tag must not empty the stack.
            if looks.len() > 1 {
                looks.pop();
            }
            continue;
        }
        let mut look = match attribute(tag, "style") {
            Some(style) => look_from_style(&unescaped(style)?, look),
            None => look.clone(),
        };
        look.style.bold |= name == "b";
        look.style.italic |= name == "i";
        if name == "br" || (name == "p" && any_paragraph) {
            say("\n", &look);
        }
        any_paragraph |= name == "p";
        if !tag.ends_with('/') {
            in_paragraph |= name == "p";
            looks.push(look);
        }
    }
    (said == text).then(|| merged_runs(runs))
}

/// The value of an attribute inside a tag.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let after = tag.split_once(&format!(" {name}="))?.1;
    let quote = after.chars().next().filter(|quote| matches!(quote, '"' | '\''))?;
    after[1..].split_once(quote).map(|(value, _)| value)
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// `None` for an entity this does not know.
fn unescaped(text: &str) -> Option<String> {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        result.push_str(before);
        let (entity, remaining) = after.split_once(';')?;
        rest = remaining;
        result.push(match entity {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let code = entity.strip_prefix('#')?;
                let code = match code.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => code.parse().ok()?,
                };
                char::from_u32(code)?
            }
        });
    }
    result.push_str(rest);
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain() -> TextLook {
        TextLook { font: None, style: FontStyle::default(), underline: false, color: Rgb::new(0, 0, 0) }
    }

    #[test]
    fn a_style_string_round_trips_and_inherits_what_it_leaves_out() {
        let look = TextLook {
            font: Some("Open Sans".to_owned()),
            style: FontStyle { bold: true, italic: true },
            underline: true,
            color: Rgb::new(0xe5, 0x39, 0x35),
        };
        assert_eq!(look_from_style(&style_of(&look, "12"), &plain()), look);
        assert_eq!(look_from_style(&style_of(&plain(), "12"), &look), plain());
        assert_eq!(look_from_style("", &look), look);
        let heavy = look_from_style("font-weight: 700; font-style:oblique", &plain());
        assert_eq!(heavy.style, FontStyle { bold: true, italic: true });
    }

    #[test]
    fn rich_text_round_trips_awkward_characters_and_line_breaks() {
        let bold = TextLook { style: FontStyle { bold: true, italic: false }, ..plain() };
        let text = "a <b> & \"c\"\n\nñ  d";
        let runs = vec![TextRun { len: 9, look: plain() }, TextRun { len: text.len() - 9, look: bold.clone() }];
        let rich = rich_text(text, &runs, "12");
        let read = runs_from_rich_text(&rich, text, &plain()).unwrap();
        assert_eq!(read, runs, "{rich}");
        // The text is what /Contents says; rich text that disagrees is stale.
        assert_eq!(runs_from_rich_text(&rich, "something else", &plain()), None);
    }

    #[test]
    fn other_programs_rich_text_is_read_and_broken_ones_ignored() {
        let rich = "<?xml version=\"1.0\"?>\n<body style=\"color:#ff0000\">\n<p dir=\"ltr\">one<br/><b>two</b> &#233;</p>\n</body>";
        let runs = runs_from_rich_text(rich, "one\ntwo é", &plain()).unwrap();
        assert_eq!(runs.iter().map(|run| (run.len, run.look.style.bold)).collect::<Vec<_>>(), [(4, false), (3, true), (3, false)]);
        assert!(runs.iter().all(|run| run.look.color == Rgb::new(255, 0, 0)));
        for broken in ["", "<p>one", "<p>&nope;</p>", "</p></p><p>x</p></p>", "<p style=>x</p>", "<"] {
            let _ = runs_from_rich_text(broken, "x", &plain());
        }
    }
}
