//! Rules of the interface files that the compiler does not check: every
//! colour comes from `theme.slint`, the pairs in use have enough contrast,
//! and icons are pictures, not characters of whatever font is installed.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

fn ui_files() -> Vec<(PathBuf, String)> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    let mut files: Vec<_> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "slint"))
        .map(|path| (path.clone(), fs::read_to_string(path).unwrap()))
        .collect();
    files.sort();
    assert!(files.len() > 5, "the interface files were not found");
    files
}

/// The code of a line, without its comment.
fn code(line: &str) -> &str {
    line.find("//").map_or(line, |start| &line[..start])
}

/// Relative luminance of `#RRGGBB`, as WCAG 2.2 defines it.
fn luminance(color: &str) -> f64 {
    let channel = |start: usize| {
        let value = f64::from(u8::from_str_radix(&color[start..start + 2], 16).unwrap()) / 255.0;
        if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * channel(1) + 0.7152 * channel(3) + 0.0722 * channel(5)
}

fn contrast(one: &str, other: &str) -> f64 {
    let (one, other) = (luminance(one), luminance(other));
    (one.max(other) + 0.05) / (one.min(other) + 0.05)
}

/// The colours of `theme.slint`: name → (dark, light).
fn tokens() -> HashMap<String, (String, String)> {
    include_str!("../ui/theme.slint")
        .lines()
        .filter_map(|line| code(line).trim().strip_prefix("out property <color> "))
        .map(|line| {
            let (name, value) = line.trim_end_matches(';').split_once(": ").unwrap();
            let colors = match value.strip_prefix("root.dark ? ") {
                Some(both) => {
                    let (dark, light) = both.split_once(" : ").unwrap();
                    (dark.to_owned(), light.to_owned())
                }
                None => (value.to_owned(), value.to_owned()),
            };
            (name.to_owned(), colors)
        })
        .collect()
}

#[test]
fn contrast_meets_the_minimum_in_both_themes() {
    // Foreground, the backgrounds it is used on, and the least contrast:
    // 4.5 for text (WCAG 1.4.3), 3 for edges and states (1.4.11).
    let pairs: [(&str, &[&str], f64); 14] = [
        ("text", &["chrome", "panel", "field", "hover", "selected", "canvas"], 4.5),
        ("text-secondary", &["chrome", "panel", "field", "hover", "selected", "canvas"], 4.5),
        ("accent", &["chrome", "panel", "canvas", "selected", "hover"], 3.0),
        ("control-border", &["chrome", "panel", "field", "hover"], 3.0),
        ("on-accent", &["accent", "accent-hover"], 4.5),
        ("error", &["chrome", "panel"], 4.5),
        ("warning", &["chrome", "panel"], 4.5),
        ("success", &["chrome", "panel"], 4.5),
        ("page-text", &["page", "page-badge"], 4.5),
        ("page-accent", &["page"], 3.0),
        ("page-badge-border", &["page", "page-badge"], 3.0),
        ("on-badge", &["badge-hover"], 4.5),
        ("page-text", &["page-hit", "page-hit-current"], 4.5),
        ("page-hit-edge", &["page", "page-hit-current"], 3.0),
    ];
    let tokens = tokens();
    let mut failures = Vec::new();
    for (front, backs, least) in pairs {
        for back in backs {
            let (front_colors, back_colors) = (&tokens[front], &tokens[*back]);
            for (theme, ratio) in [
                ("dark", contrast(&front_colors.0, &back_colors.0)),
                ("light", contrast(&front_colors.1, &back_colors.1)),
            ] {
                if ratio < least {
                    failures.push(format!("{front} on {back}, {theme}: {ratio:.2} < {least}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn only_the_theme_holds_literal_colours() {
    const NAMES: [&str; 8] = ["white", "black", "red", "green", "blue", "yellow", "orange", "gray"];
    let mut found = Vec::new();
    for (path, text) in ui_files() {
        if path.ends_with("theme.slint") {
            continue;
        }
        for (number, line) in text.lines().enumerate() {
            // Without the texts, which may well say "red".
            let line: String = code(line).split('"').step_by(2).collect();
            let hexadecimal = line
                .split('#')
                .skip(1)
                .any(|rest| rest.chars().take_while(char::is_ascii_hexdigit).count() >= 3);
            let named = line
                .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
                .any(|word| NAMES.contains(&word));
            if hexadecimal || named {
                found.push(format!("{}:{}: {}", path.display(), number + 1, line.trim()));
            }
        }
    }
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn no_text_character_stands_for_an_icon() {
    // Arrows that name a key ("Ctrl+←") are text, not icons.
    let is_icon = |c: char| {
        matches!(c, '\u{2194}'..='\u{27BF}' | '\u{2900}'..='\u{2BFF}' | '\u{1F000}'..='\u{1FAFF}')
    };
    let mut found = Vec::new();
    for (path, text) in ui_files() {
        for (number, line) in text.lines().enumerate() {
            // The window's title is the desktop's to draw: it takes no icons.
            let unsaved_mark = "\"● \"";
            if code(line).replace(unsaved_mark, "").chars().any(is_icon) {
                found.push(format!("{}:{}: {}", path.display(), number + 1, line.trim()));
            }
        }
    }
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn toolkit_widgets_with_colours_of_their_own_are_not_used() {
    // Their colours follow the desktop's accent, not `Theme`. The two lists
    // are fine once their own scroll bar is hidden.
    const ALLOWED: [&str; 3] = ["Palette", "ScrollView", "ListView"];
    for (path, text) in ui_files() {
        let imported = text
            .lines()
            .filter(|line| line.contains("std-widgets.slint"))
            .filter_map(|line| line.split(['{', '}']).nth(1))
            .flat_map(|names| names.split(','));
        for name in imported {
            assert!(ALLOWED.contains(&name.trim()), "{}: {name}", path.display());
        }
        let count = |what: &str| text.lines().filter(|line| code(line).contains(what)).count();
        assert_eq!(
            count("ScrollView {") + count("ListView {"),
            count("vertical-scrollbar-policy: ScrollBarPolicy.always-off"),
            "{}: a list shows the toolkit's scroll bar",
            path.display()
        );
        let inputs = count(":= TextInput {");
        assert_eq!(inputs, count("selection-background-color:"), "{}", path.display());
    }
}

/// A piece of text in quotes and what is just before it.
struct Quoted {
    line: usize,
    text: String,
    before: String,
    /// Inside `@tr(…)`.
    translated: bool,
}

/// The texts in quotes of a file, without those in its comments.
fn quoted(source: &str) -> Vec<Quoted> {
    let mut found = Vec::new();
    let (mut at, mut depth, mut line) = (0, 0, 1);
    let mut translated_at = None;
    while let Some(next) = source[at..].chars().next() {
        let rest = &source[at..];
        if rest.starts_with("//") {
            at += rest.find('\n').unwrap_or(rest.len());
            continue;
        }
        if rest.starts_with("@tr(") {
            translated_at.get_or_insert(depth);
            at += 3;
            continue;
        }
        match next {
            '\n' => line += 1,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if translated_at == Some(depth) {
                    translated_at = None;
                }
            }
            // A character of Rust, not a text: '"'.
            '\'' if rest.starts_with("'\"'") => at += 2,
            '"' => {
                let mut end = 1;
                while !rest[end..].starts_with('"') {
                    let escaped = usize::from(rest[end..].starts_with('\\'));
                    end += rest[end..].chars().take(1 + escaped).map(char::len_utf8).sum::<usize>();
                }
                let before = source[..at].trim_end();
                let start = before.char_indices().rev().nth(60).map_or(0, |(start, _)| start);
                found.push(Quoted {
                    line,
                    text: rest[1..end].to_owned(),
                    before: before[start..].to_owned(),
                    translated: translated_at.is_some(),
                });
                line += rest[..end].matches('\n').count();
                at += end;
            }
            _ => {}
        }
        at += next.len_utf8();
    }
    found
}

/// Whether it only names keys that are called the same in every language.
fn only_keys(text: &str) -> bool {
    text.split(['+', '/', ',', ' ']).all(|key| {
        matches!(key, "" | "Ctrl" | "Alt" | "Enter" | "Esc" | "Tab" | "-" | "?" | "←" | "→" | "↑" | "↓")
            || key.chars().count() == 1
            || key.strip_prefix('F').is_some_and(|number| number.parse::<u8>().is_ok())
    })
}

#[test]
fn every_text_on_screen_goes_through_the_translation() {
    // The name of the program, the languages in their own words, a sample of a
    // font and what Slint takes for a separator.
    let same_everywhere =
        ["OpenPdfReader", "OpenPdfReader ", " — OpenPdfReader", "English", "Español", "Abc 123", "\\u{e001}⸺"];
    let mut problems = Vec::new();
    for (path, source) in ui_files() {
        for Quoted { line, text, before, translated } in quoted(&source) {
            // Not for the user: file names, names of commands, comparisons.
            let internal = ["from", "import", "id:", "==", "!=", "@image-url(", "@keys(", "-command ="]
                .iter()
                .any(|mark| before.ends_with(mark))
                || before.ends_with("run(")
                || before.ends_with("command(")
                || before.ends_with("Restrictions.reason(")
                || before.ends_with("Restrictions.tip(")
                || before.contains(".command(root.")
                || before.contains("@keys(") && before.rfind("@keys(") > before.rfind(')');
            if !translated
                && !internal
                && text.chars().any(char::is_alphabetic)
                && !same_everywhere.contains(&text.as_str())
                && !only_keys(&text)
            {
                problems.push(format!("{}:{line}: “{text}” needs @tr()", path.display()));
            }
        }
    }

    // Rust has none: it asks for those of `texts.slint`.
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for name in ["bindings.rs", "bindings/page_items.rs", "texts.rs"] {
        let code = fs::read_to_string(source.join(name)).unwrap();
        let code = code.split("#[cfg(test)]").next().unwrap();
        for Quoted { line, text, before, .. } in quoted(code) {
            let logged = before.ends_with("eprintln!(") || before.ends_with("env!(");
            // Extensions of files, sizes and the code of a language, not words.
            let data = ["png", "jpg", "jpeg", "pdf", "{}.pdf", "{}.png", "{size:.0}", "{size:.1}", "{kilobytes:.1} kB", "{:.1} MB", "eng"];
            if !logged && text.chars().any(char::is_alphabetic) && !data.contains(&text.as_str()) {
                problems.push(format!("{name}:{line}: “{text}” belongs in ui/texts.slint"));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// What identifies a text to translate: its context, itself and its plural.
type Message = (Option<String>, String, Option<String>);

/// The texts to translate, as `@tr("context" => "one" | "many" % …)` has them.
fn messages() -> Vec<Message> {
    let mut found = Vec::new();
    for (_, source) in ui_files() {
        let source: Vec<&str> = source.lines().map(|line| if line.trim_start().starts_with("//") { "" } else { line }).collect();
        for call in source.join("\n").split("@tr(").skip(1) {
            let texts = |rest: &str| -> Option<(String, String)> {
                let rest = rest.trim_start().strip_prefix('"')?;
                let mut end = 0;
                while !rest[end..].starts_with('"') {
                    let escaped = usize::from(rest[end..].starts_with('\\'));
                    end += rest[end..].chars().take(1 + escaped).map(char::len_utf8).sum::<usize>();
                }
                Some((rest[..end].to_owned(), rest[end + 1..].trim_start().to_owned()))
            };
            let (mut text, mut rest) = texts(call).unwrap();
            let mut context = None;
            if let Some(after) = rest.strip_prefix("=>") {
                context = Some(text);
                (text, rest) = texts(after).unwrap();
            }
            let plural = rest.strip_prefix('|').map(|after| texts(after).unwrap().0);
            found.push((context, text, plural));
        }
    }
    found
}

/// The entries of a `.po` file, whose texts are on one line each.
fn translations(language: &str) -> HashMap<Message, Vec<String>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("lang").join(language).join("LC_MESSAGES/app.po");
    let mut found = HashMap::new();
    for entry in fs::read_to_string(path).unwrap().split("\n\n") {
        let value = |key: &str| {
            entry.lines().find_map(|line| {
                Some(line.strip_prefix(key)?.strip_prefix(' ')?.strip_prefix('"')?.strip_suffix('"')?.to_owned())
            })
        };
        let Some(text) = value("msgid").filter(|text| !text.is_empty()) else { continue };
        let texts = ["msgstr", "msgstr[0]", "msgstr[1]"].iter().filter_map(|key| value(key)).collect();
        let message = (value("msgctxt"), text, value("msgid_plural"));
        assert!(found.insert(message.clone(), texts).is_none(), "twice: {message:?}");
    }
    found
}

#[test]
fn every_text_has_its_spanish() {
    let spanish = translations("es");
    let messages = messages();
    assert!(messages.len() > 300, "the texts were not found");
    let places = |text: &str| {
        let mut places: Vec<&str> =
            text.split('{').skip(1).filter_map(|rest| rest.split_once('}')).map(|(name, _)| name).collect();
        places.sort_unstable();
        places.into_iter().map(str::to_owned).collect::<Vec<_>>()
    };
    let mut problems = Vec::new();
    for message in &messages {
        let (_, text, plural) = message;
        match spanish.get(message) {
            None => problems.push(format!("no Spanish for “{text}”")),
            Some(texts) => {
                if texts.len() != 1 + usize::from(plural.is_some()) || texts.iter().any(|text| text.trim().is_empty()) {
                    problems.push(format!("the Spanish for “{text}” is not complete"));
                }
                if texts.iter().any(|spanish| places(spanish) != places(text)) {
                    problems.push(format!("the Spanish for “{text}” does not have the same {{}}"));
                }
                if texts.iter().any(|spanish| spanish.contains(['“', '”'])) {
                    problems.push(format!("the Spanish for “{text}” needs « »"));
                }
            }
        }
    }
    for message in spanish.keys().filter(|message| !messages.contains(message)) {
        problems.push(format!("nothing uses the Spanish of “{}”", message.1));
    }
    problems.sort();
    problems.dedup();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn the_menu_letters_do_not_repeat_and_are_in_the_titles() {
    let source = include_str!("../ui/app.slint");
    let spanish = translations("es");
    let mut letters = [Vec::new(), Vec::new()];
    for line in source.lines().filter(|line| line.contains("letter: ") && line.contains("rows: [")) {
        let mut texts = quoted(line).into_iter().map(|quoted| quoted.text);
        let english = texts.next().unwrap();
        // Spanish first; one letter alone is for both.
        let found: Vec<String> = texts.collect();
        let title = &spanish[&(None, english.clone(), None)][0];
        for (language, title, letter) in [(0, &english, found.last()), (1, title, found.first())] {
            let letter = letter.unwrap();
            assert!(title.to_lowercase().contains(letter.as_str()), "{letter} is not in {title}");
            letters[language].push(letter.clone());
        }
    }
    for mut letters in letters {
        assert_eq!(letters.len(), 6);
        letters.sort();
        letters.dedup();
        assert_eq!(letters.len(), 6, "a letter opens two menus: {letters:?}");
    }
}

/// The program never connects to the Internet, so it needs nothing that does.
/// See `pdf-render/tests/offline.rs` for the libraries of the system.
#[test]
fn no_dependency_is_there_to_connect() {
    let lock = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock")).unwrap();
    for name in ["reqwest", "ureq", "hyper", "curl", "isahc", "attohttpc", "rustls", "native-tls", "openssl", "tungstenite", "quinn"] {
        assert!(!lock.contains(&format!("name = \"{name}\"\n")), "{name}");
    }
}
