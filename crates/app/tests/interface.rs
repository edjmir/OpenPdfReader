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
