//! Text replacement without reflow: swap a run's text and confirm Poppler
//! (the read engine) sees the new text, the old text is gone, and nearby
//! runs are untouched.

use std::path::{Path, PathBuf};

use lopdf::Document;
use pdf_core::{PdfDocument, TextEdit};
use pdf_render::PopplerDocument;
use pdf_write::{can_replace_text, save_with_edits, Edits};

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name)
}

fn temp_target(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("openpdfreader-textedit-test-{name}.pdf"))
}

/// The save failed naming the edit of `original`, and there is no file.
fn assert_left_out(result: Result<(), pdf_write::WriteError>, original: &str, target: &Path) {
    match result {
        Err(pdf_write::WriteError::NotIncluded(pdf_write::Change::Text { original: named, .. })) => {
            assert_eq!(named, original);
        }
        other => panic!("{other:?}"),
    }
    assert!(!target.exists());
}

#[test]
fn replaces_a_run_and_leaves_neighbours_alone() {
    // text.pdf p0: "Hello world" then "hello again"; p1: "world peace".
    let target = temp_target("basic");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "Hello world".to_owned(),
            replacement: "Goodbye cruel place".to_owned(),
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("text.pdf"), &target, &edits).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    // The new text is there, the old run is gone…
    assert_eq!(document.find_text(0, "Goodbye cruel place").unwrap().len(), 1);
    assert!(document.find_text(0, "Hello world").unwrap().is_empty());
    // …and the neighbouring run on the same page is untouched.
    assert_eq!(document.find_text(0, "hello again").unwrap().len(), 1);
    // The other page is untouched.
    assert_eq!(document.find_text(1, "world peace").unwrap().len(), 1);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn a_run_on_a_second_page_is_replaced() {
    let target = temp_target("page2");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 1,
            original: "world peace".to_owned(),
            replacement: "quiet".to_owned(),
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("text.pdf"), &target, &edits).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(1, "quiet").unwrap().len(), 1);
    assert!(document.find_text(1, "world peace").unwrap().is_empty());

    std::fs::remove_file(target).unwrap();
}

#[test]
fn replaces_a_substring_within_a_run() {
    // Selecting only part of a run ("world" out of "Hello world") replaces
    // that occurrence in place, leaving the rest of the run.
    let target = temp_target("substring");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "world".to_owned(),
            replacement: "there".to_owned(),
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("text.pdf"), &target, &edits).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(0, "Hello there").unwrap().len(), 1);
    assert!(document.find_text(0, "Hello world").unwrap().is_empty());

    std::fs::remove_file(target).unwrap();
}

#[test]
fn a_trailing_newline_on_the_selection_is_ignored() {
    // Poppler's selection text often carries a trailing newline; matching
    // must tolerate surrounding whitespace.
    let target = temp_target("newline");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "Hello world\n".to_owned(),
            replacement: "Bonjour".to_owned(),
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("text.pdf"), &target, &edits).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(0, "Bonjour").unwrap().len(), 1);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn replaces_text_spanning_multiple_operators() {
    // split_text.pdf draws "Hola mundo cruel" across three operators (two Tj
    // with Td-spaces and a kerned TJ). The whole phrase must match despite
    // the spacing and be replaced as one, emptying the covered operators.
    let target = temp_target("multi-op");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "Hola mundo cruel".to_owned(),
            replacement: "Adios".to_owned(),
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("split_text.pdf"), &target, &edits).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(0, "Adios").unwrap().len(), 1);
    assert!(document.find_text(0, "Hola").unwrap().is_empty());
    assert!(document.find_text(0, "mundo").unwrap().is_empty());
    assert!(document.find_text(0, "cruel").unwrap().is_empty());

    std::fs::remove_file(target).unwrap();
}

#[test]
fn replaces_a_middle_word_of_a_split_line() {
    // Selecting just "mundo" (its own operator) leaves the neighbours.
    let target = temp_target("multi-op-mid");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "mundo".to_owned(),
            replacement: "planeta".to_owned(),
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("split_text.pdf"), &target, &edits).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(0, "planeta").unwrap().len(), 1);
    assert_eq!(document.find_text(0, "Hola").unwrap().len(), 1);
    assert_eq!(document.find_text(0, "cruel").unwrap().len(), 1);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn can_replace_text_finds_text_across_operators() {
    let document = Document::load(corpus("split_text.pdf")).unwrap();
    // Spanning the split line, whitespace-insensitive.
    assert!(can_replace_text(&document, 0, "Hola mundo cruel"));
    assert!(can_replace_text(&document, 0, "mundo cruel"));
    assert!(can_replace_text(&document, 0, "mundo"));
    assert!(!can_replace_text(&document, 0, "mundo feliz"));
}

#[test]
fn can_replace_text_matches_substrings_and_trims() {
    let document = Document::load(corpus("text.pdf")).unwrap();
    assert!(can_replace_text(&document, 0, "Hello world"));
    assert!(can_replace_text(&document, 0, "hello again"));
    // A substring of a run now matches (partial selection is allowed).
    assert!(can_replace_text(&document, 0, "Hello"));
    assert!(can_replace_text(&document, 0, "world"));
    // Trailing whitespace/newline from the selection is ignored.
    assert!(can_replace_text(&document, 0, "Hello world\n"));
    // Not present on that page / out of range.
    assert!(!can_replace_text(&document, 0, "world peace"));
    assert!(!can_replace_text(&document, 5, "Hello world"));
}

#[test]
fn an_edit_that_matches_nothing_writes_no_file() {
    let target = temp_target("nomatch");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "not on this page".to_owned(),
            replacement: "x".to_owned(),
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    assert_left_out(save_with_edits(&corpus("text.pdf"), &target, &edits), "not on this page", &target);
}

#[test]
fn a_phrase_crossing_a_content_stream_boundary_is_one_match_space() {
    // multistream.pdf: /Contents is [stream1, stream2]; "First part" ends
    // stream 1 and "second part" opens stream 2. lopdf concatenates the
    // array, so the phrase spanning the boundary must match and be
    // replaceable as a whole.
    let target = temp_target("multistream");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "part second".to_owned(),
            replacement: "then".to_owned(),
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("multistream.pdf"), &target, &edits).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(0, "then").unwrap().len(), 1);
    assert!(document.find_text(0, "second").unwrap().is_empty());
    // The pieces outside the match survive.
    assert_eq!(document.find_text(0, "First").unwrap().len(), 1);
    assert_eq!(document.find_text(0, "part").unwrap().len(), 1);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn text_shown_with_the_apostrophe_operator_is_editable() {
    // quote_ops.pdf line 2 is drawn by `'` (show text on next line).
    let target = temp_target("apostrophe");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "second via quote".to_owned(),
            replacement: "rewritten".to_owned(),
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("quote_ops.pdf"), &target, &edits).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(0, "rewritten").unwrap().len(), 1);
    assert!(document.find_text(0, "quote").unwrap().is_empty());
    // The Tj line before and the `"` line after are untouched.
    assert_eq!(document.find_text(0, "First line").unwrap().len(), 1);
    assert_eq!(document.find_text(0, "third via dq").unwrap().len(), 1);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn text_shown_with_the_double_quote_operator_keeps_its_spacing_operands() {
    // quote_ops.pdf line 3 is drawn by `"` (aw ac string). The replacement
    // must keep the line move and aw/ac, which later lines depend on.
    let target = temp_target("doublequote");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "third via dq".to_owned(),
            replacement: "changed".to_owned(),
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("quote_ops.pdf"), &target, &edits).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(0, "changed").unwrap().len(), 1);
    assert!(document.find_text(0, "third").unwrap().is_empty());

    // `aw ac string "` is the same as `aw Tw ac Tc T* string Tj`, and that is
    // how it is written once its string has spacing of its own.
    let reloaded = Document::load(&target).unwrap();
    let page_id = *reloaded.get_pages().get(&1).unwrap();
    let content =
        lopdf::content::Content::decode(&reloaded.get_page_content(page_id)).unwrap();
    let word = content.operations.iter().position(|op| op.operator == "Tw").unwrap();
    let [word, character, next_line, shown] = &content.operations[word..word + 4] else { panic!() };
    assert_eq!(word.operands[0].as_float().unwrap(), 1.0);
    assert_eq!((character.operator.as_str(), character.operands[0].as_float().unwrap()), ("Tc", 0.0));
    assert_eq!((next_line.operator.as_str(), shown.operator.as_str()), ("T*", "TJ"));

    std::fs::remove_file(target).unwrap();
}

#[test]
fn words_on_two_lines_are_refused_but_one_of_them_can_change() {
    // Selection covering the end of the Tj line and the start of the `'`
    // line. One text cannot take the place of both without reflow, and
    // emptying the second line would damage it.
    let target = temp_target("tj-into-quote");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "line second".to_owned(),
            replacement: "bridge".to_owned(),
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    assert_eq!(
        pdf_write::check_text_edit(&corpus("quote_ops.pdf"), None, &edits.text_edits[0]),
        pdf_write::TextEditability::Unsafe(pdf_write::UnsafeEdit::SeveralLines)
    );
    assert_left_out(save_with_edits(&corpus("quote_ops.pdf"), &target, &edits), "line second", &target);

    let mut edits = edits;
    edits.text_edits[0].replacement = "line new".to_owned();
    save_with_edits(&corpus("quote_ops.pdf"), &target, &edits).unwrap();
    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(0, "new").unwrap().len(), 1);
    assert!(document.find_text(0, "second").unwrap().is_empty());
    assert_eq!(document.find_text(0, "First").unwrap().len(), 1);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn an_ascii_selection_matches_a_ligature_glyph() {
    // ligature.pdf shows "final word" where "fi" is one U+FB01 glyph. A
    // user-typed ASCII needle must match via folding, and the replacement
    // (drawn from the CMap's tiny charset) must round-trip.
    let document = Document::load(corpus("ligature.pdf")).unwrap();
    assert!(can_replace_text(&document, 0, "final word"));
    // Poppler-style needles: NBSP instead of space, soft hyphen inside.
    assert!(can_replace_text(&document, 0, "final\u{a0}word"));
    assert!(can_replace_text(&document, 0, "fi\u{ad}nal word"));

    let target = temp_target("ligature");
    let _ = std::fs::remove_file(&target);
    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "final word".to_owned(),
            replacement: "onward".to_owned(), // only CMap-covered letters
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("ligature.pdf"), &target, &edits).unwrap();

    let rendered = PopplerDocument::open(&target).unwrap();
    assert_eq!(rendered.find_text(0, "onward").unwrap().len(), 1);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn a_replacement_outside_the_fonts_charset_offers_fallback_not_ok() {
    // The ligature font's CMap covers only a handful of letters; "e" is not
    // among them, so the run's own font can't draw "eel" — but WinAnsi can,
    // so the verdict is the fallback offer (never a silent glyph drop).
    let verdict = pdf_write::check_text_edit(
        &corpus("ligature.pdf"),
        None,
        &TextEdit {
            page: 0,
            original: "word".to_owned(),
            replacement: "eel".to_owned(),
            ..TextEdit::default()
        },
    );
    assert_eq!(verdict, pdf_write::TextEditability::OkWithFallbackFont);

    // Whereas a charset-covered replacement checks out natively.
    let verdict = pdf_write::check_text_edit(
        &corpus("ligature.pdf"),
        None,
        &TextEdit {
            page: 0,
            original: "word".to_owned(),
            replacement: "lard".to_owned(),
            ..TextEdit::default()
        },
    );
    assert_eq!(verdict, pdf_write::TextEditability::Ok);
}

#[test]
fn text_inside_a_private_form_xobject_is_editable() {
    // xobject_text.pdf p0 draws "Inside box" via a Form XObject with its
    // own /Resources font; the replacement must land inside the XObject's
    // stream while page text and the shared header stay intact.
    let target = temp_target("xobject");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "Inside box".to_owned(),
            replacement: "In a jar".to_owned(),
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("xobject_text.pdf"), &target, &edits).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(0, "In a jar").unwrap().len(), 1);
    assert!(document.find_text(0, "Inside box").unwrap().is_empty());
    // Page-level text and the shared header (both pages) are untouched.
    assert_eq!(document.find_text(0, "Page one text").unwrap().len(), 1);
    assert_eq!(document.find_text(0, "Shared header").unwrap().len(), 1);
    assert_eq!(document.find_text(1, "Shared header").unwrap().len(), 1);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn text_in_a_shared_xobject_is_refused() {
    // "Shared header" lives in an XObject drawn by both pages: editing it
    // would silently change page 2, so the edit is refused up front and
    // not written either.
    let verdict = pdf_write::check_text_edit(
        &corpus("xobject_text.pdf"),
        None,
        &TextEdit {
            page: 0,
            original: "Shared header".to_owned(),
            replacement: "My header".to_owned(),
            ..TextEdit::default()
        },
    );
    assert_eq!(verdict, pdf_write::TextEditability::SharedAcrossPages);

    let target = temp_target("shared-xobject");
    let _ = std::fs::remove_file(&target);
    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "Shared header".to_owned(),
            replacement: "My header".to_owned(),
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    assert_left_out(save_with_edits(&corpus("xobject_text.pdf"), &target, &edits), "Shared header", &target);
}

#[test]
fn page_text_is_still_editable_when_xobjects_are_present() {
    let verdict = pdf_write::check_text_edit(
        &corpus("xobject_text.pdf"),
        None,
        &TextEdit {
            page: 0,
            original: "Page one text".to_owned(),
            replacement: "Front page".to_owned(),
            ..TextEdit::default()
        },
    );
    assert_eq!(verdict, pdf_write::TextEditability::Ok);
}

#[test]
fn a_failed_match_near_an_unreadable_font_says_so() {
    // undecodable.pdf mixes Helvetica with a subset TrueType font that has
    // no /Encoding or /ToUnicode. A miss on that page blames the font; a
    // match in the good font is still Ok.
    let verdict = pdf_write::check_text_edit(
        &corpus("undecodable.pdf"),
        None,
        &TextEdit {
            page: 0,
            original: "nowhere to be found".to_owned(),
            replacement: "x".to_owned(),
            ..TextEdit::default()
        },
    );
    assert_eq!(verdict, pdf_write::TextEditability::UndecodableFont);

    let verdict = pdf_write::check_text_edit(
        &corpus("undecodable.pdf"),
        None,
        &TextEdit {
            page: 0,
            original: "Good text".to_owned(),
            replacement: "Fine text".to_owned(),
            ..TextEdit::default()
        },
    );
    assert_eq!(verdict, pdf_write::TextEditability::Ok);

    // A page without any suspicious font keeps the plain NotFound.
    let verdict = pdf_write::check_text_edit(
        &corpus("text.pdf"),
        None,
        &TextEdit {
            page: 0,
            original: "nowhere to be found".to_owned(),
            replacement: "x".to_owned(),
            ..TextEdit::default()
        },
    );
    assert_eq!(verdict, pdf_write::TextEditability::NotFound);
}

#[test]
fn an_unrepresentable_replacement_offers_the_fallback_font() {
    // The ligature font's CMap lacks 'v'/'e'/'s': the run itself can't draw
    // "verse", but WinAnsi can — the check reports the fallback offer.
    let edit = TextEdit {
        page: 0,
        original: "word".to_owned(),
        replacement: "verse".to_owned(),
        ..TextEdit::default()
    };
    assert_eq!(
        pdf_write::check_text_edit(&corpus("ligature.pdf"), None, &edit),
        pdf_write::TextEditability::OkWithFallbackFont
    );

    // Not even WinAnsi can show an arrow: still UnsupportedChars.
    let edit = TextEdit {
        replacement: "→".to_owned(),
        ..edit
    };
    assert_eq!(
        pdf_write::check_text_edit(&corpus("ligature.pdf"), None, &edit),
        pdf_write::TextEditability::UnsupportedChars
    );
}

#[test]
fn the_fallback_font_is_only_applied_when_confirmed() {
    // Without the user's confirmation nothing is written.
    let target = temp_target("fallback-unconfirmed");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "word".to_owned(),
            replacement: "verse".to_owned(),
            ..TextEdit::default() // allow_fallback_font: false
        }],
        ..Edits::default()
    };
    assert_left_out(save_with_edits(&corpus("ligature.pdf"), &target, &edits), "word", &target);

    // Confirmed: the replacement is drawn with the substitute font, the
    // prefix stays in the original font, and the resources carry the new
    // font under the reserved name.
    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "word".to_owned(),
            replacement: "verse".to_owned(),
            allow_fallback_font: true,
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("ligature.pdf"), &target, &edits).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(0, "verse").unwrap().len(), 1);
    assert!(document.find_text(0, "word").unwrap().is_empty());

    let reloaded = Document::load(&target).unwrap();
    let page_id = *reloaded.get_pages().get(&1).unwrap();
    let content =
        lopdf::content::Content::decode(&reloaded.get_page_content(page_id)).unwrap();
    // Original Tf + substitute Tf + restore Tf.
    let tf_count = content
        .operations
        .iter()
        .filter(|op| op.operator == "Tf")
        .count();
    assert_eq!(tf_count, 3);
    // The substitute font resource is registered on the page.
    let page = reloaded.get_dictionary(page_id).unwrap();
    let resources = match page.get(b"Resources").unwrap() {
        lopdf::Object::Reference(id) => reloaded.get_dictionary(*id).unwrap(),
        lopdf::Object::Dictionary(dict) => dict,
        _ => panic!("unexpected /Resources shape"),
    };
    let fonts = match resources.get(b"Font").unwrap() {
        lopdf::Object::Dictionary(dict) => dict,
        _ => panic!("unexpected /Font shape"),
    };
    assert!(fonts.iter().any(|(name, _)| String::from_utf8_lossy(name).starts_with(SUBSTITUTE_PREFIX)));

    std::fs::remove_file(target).unwrap();
}

#[test]
fn the_anchor_picks_the_occurrence_the_user_selected() {
    // repeated_text.pdf: "magic word here" (upper line, PDF y=80) and
    // "magic word again" (lower line, y=40). An anchor near the lower line
    // must replace the second occurrence and leave the first alone.
    let target = temp_target("anchor-second");
    let _ = std::fs::remove_file(&target);

    // Top-left crop-relative rect around the lower line: the page is
    // 200x100, so PDF y=40 ≈ top-left y=55 for a 12pt line.
    let anchor = pdf_core::PageRect {
        x: 20.0,
        y: 50.0,
        width: 80.0,
        height: 12.0,
    };
    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "magic word".to_owned(),
            replacement: "boring text".to_owned(),
            anchor: Some(anchor),
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("repeated_text.pdf"), &target, &edits).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    // The first occurrence survives intact, the second was replaced.
    assert_eq!(document.find_text(0, "magic word here").unwrap().len(), 1);
    assert!(document.find_text(0, "magic word again").unwrap().is_empty());
    assert_eq!(document.find_text(0, "boring text again").unwrap().len(), 1);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn an_anchor_near_the_first_occurrence_picks_it() {
    let target = temp_target("anchor-first");
    let _ = std::fs::remove_file(&target);

    // Rect around the upper line (PDF y=80 ≈ top-left y=15).
    let anchor = pdf_core::PageRect {
        x: 20.0,
        y: 10.0,
        width: 80.0,
        height: 12.0,
    };
    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "magic word".to_owned(),
            replacement: "boring text".to_owned(),
            anchor: Some(anchor),
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("repeated_text.pdf"), &target, &edits).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(0, "boring text here").unwrap().len(), 1);
    assert_eq!(document.find_text(0, "magic word again").unwrap().len(), 1);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn without_an_anchor_the_first_occurrence_wins() {
    // Regression pin for the pre-anchor behavior.
    let target = temp_target("anchor-none");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "magic word".to_owned(),
            replacement: "boring text".to_owned(),
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("repeated_text.pdf"), &target, &edits).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(0, "boring text here").unwrap().len(), 1);
    assert_eq!(document.find_text(0, "magic word again").unwrap().len(), 1);

    std::fs::remove_file(target).unwrap();
}

#[test]
fn the_compact_cmap_style_is_normalized_and_becomes_editable() {
    // compact_cmap.pdf writes its ToUnicode the Elsevier way —
    // `/CIDSystemInfo<<...>>def` with no space before `def` — which makes
    // lopdf's CMap parse fail silently (StandardEncoding fallback), so the
    // raw file matches nothing: its show bytes are non-ASCII codes.
    // NOTE: if this first assertion ever fails, lopdf fixed the quirk
    // upstream and `normalize_tounicode_streams` can be retired.
    let mut document = Document::load(corpus("compact_cmap.pdf")).unwrap();
    assert!(
        !can_replace_text(&document, 0, "cool data"),
        "raw lopdf now parses the compact CMap — the workaround can go"
    );

    // The normalization pass repairs it in memory.
    pdf_write::normalize_tounicode_streams(&mut document);
    assert!(can_replace_text(&document, 0, "cool data"));

    // check_text_edit normalizes internally: the same-charset replacement
    // is natively representable (no fallback font involved).
    let verdict = pdf_write::check_text_edit(
        &corpus("compact_cmap.pdf"),
        None,
        &TextEdit {
            page: 0,
            original: "cool data".to_owned(),
            replacement: "cold tacos".to_owned(),
            ..TextEdit::default()
        },
    );
    assert_eq!(verdict, pdf_write::TextEditability::Ok);
}

#[test]
fn a_compact_cmap_document_round_trips_through_a_save() {
    let target = temp_target("compact-cmap");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "cool data".to_owned(),
            replacement: "cold tacos".to_owned(),
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("compact_cmap.pdf"), &target, &edits).unwrap();

    // Poppler reads the replacement through the same ToUnicode CMap.
    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(0, "cold tacos").unwrap().len(), 1);
    assert!(document.find_text(0, "cool data").unwrap().is_empty());

    std::fs::remove_file(target).unwrap();
}

#[test]
fn the_fallback_font_registers_through_a_referenced_font_dictionary() {
    // referenced_font.pdf keeps its /Resources /Font behind an indirect
    // reference (the journal-PDF style) and its font's charset is tiny —
    // the substitute-font path must register /OpenPdfReaderEdit through
    // the reference (it used to be rejected: edits validated, saves failed).
    let edit = TextEdit {
        page: 0,
        original: "datos".to_owned(),
        replacement: "cifras".to_owned(), // c/i/f/r outside the charset
        allow_fallback_font: true,
        ..TextEdit::default()
    };
    assert_eq!(
        pdf_write::check_text_edit(&corpus("referenced_font.pdf"), None, &edit),
        pdf_write::TextEditability::OkWithFallbackFont
    );

    let target = temp_target("referenced-font");
    let _ = std::fs::remove_file(&target);
    let edits = Edits {
        text_edits: vec![edit],
        ..Edits::default()
    };
    save_with_edits(&corpus("referenced_font.pdf"), &target, &edits).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(0, "cifras").unwrap().len(), 1);
    assert!(document.find_text(0, "datos").unwrap().is_empty());

    // The substitute font landed inside the *referenced* /Font dictionary.
    let reloaded = Document::load(&target).unwrap();
    let page_id = *reloaded.get_pages().get(&1).unwrap();
    let page = reloaded.get_dictionary(page_id).unwrap();
    let resources = match page.get(b"Resources").unwrap() {
        lopdf::Object::Reference(id) => reloaded.get_dictionary(*id).unwrap(),
        lopdf::Object::Dictionary(dict) => dict,
        _ => panic!("unexpected /Resources shape"),
    };
    let fonts = match resources.get(b"Font").unwrap() {
        lopdf::Object::Reference(id) => reloaded.get_dictionary(*id).unwrap(),
        lopdf::Object::Dictionary(dict) => dict,
        _ => panic!("unexpected /Font shape"),
    };
    assert!(matches!(
        resources.get(b"Font").unwrap(),
        lopdf::Object::Reference(_)
    ), "/Font must stay a reference");
    assert!(fonts.iter().any(|(name, _)| String::from_utf8_lossy(name).starts_with(SUBSTITUTE_PREFIX)));

    std::fs::remove_file(target).unwrap();
}

/// Prefix every substitute font resource carries. The rest of the name is a
/// hash of the font's identity, so tests select by prefix.
const SUBSTITUTE_PREFIX: &str = "OpenPdfReaderEdit";

/// Whether fontconfig genuinely resolves this PostScript name — font-
/// dependent tests skip otherwise, like the qpdf-guarded ones.
fn font_available(postscript_name: &str) -> bool {
    std::process::Command::new("fc-match")
        .arg("--format=%{postscriptname}")
        .arg(format!(":postscriptname={postscript_name}"))
        .output()
        .map(|output| {
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).trim() == postscript_name
        })
        .unwrap_or(false)
}

fn open_sans_bold_available() -> bool {
    font_available("OpenSans-Bold")
}

/// The file on disk fontconfig answers with, for size comparisons.
fn font_file(postscript_name: &str) -> Option<PathBuf> {
    let output = std::process::Command::new("fc-match")
        .arg("--format=%{file}")
        .arg(format!(":postscriptname={postscript_name}"))
        .output()
        .ok()?;
    let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim().to_owned());
    path.is_file().then_some(path)
}

/// The substitute fonts a save registered on `page`, as (resource name,
/// font dictionary).
fn substitute_fonts(document: &Document, page: u32) -> Vec<(String, lopdf::Dictionary)> {
    let page_id = *document.get_pages().get(&page).unwrap();
    let mut found: Vec<(String, lopdf::Dictionary)> = document
        .get_page_fonts(page_id)
        .unwrap()
        .into_iter()
        .filter_map(|(name, dict)| {
            let name = String::from_utf8_lossy(&name).into_owned();
            name.starts_with(SUBSTITUTE_PREFIX).then(|| (name, dict.clone()))
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// The descendant CIDFont of a Type0 substitute.
fn descendant(document: &Document, type0: &lopdf::Dictionary) -> lopdf::Dictionary {
    let array = match type0.get(b"DescendantFonts").unwrap() {
        lopdf::Object::Array(items) => items.clone(),
        lopdf::Object::Reference(id) => match document.get_object(*id).unwrap() {
            lopdf::Object::Array(items) => items.clone(),
            other => panic!("unexpected /DescendantFonts: {other:?}"),
        },
        other => panic!("unexpected /DescendantFonts: {other:?}"),
    };
    match &array[0] {
        lopdf::Object::Reference(id) => document.get_dictionary(*id).unwrap().clone(),
        lopdf::Object::Dictionary(dict) => dict.clone(),
        other => panic!("unexpected descendant: {other:?}"),
    }
}

/// The embedded font program behind a Type0 substitute.
fn font_program<'a>(document: &'a Document, type0: &lopdf::Dictionary) -> &'a lopdf::Stream {
    let cid_font = descendant(document, type0);
    let descriptor = match cid_font.get(b"FontDescriptor").unwrap() {
        lopdf::Object::Reference(id) => document.get_dictionary(*id).unwrap(),
        other => panic!("unexpected descriptor: {other:?}"),
    };
    match descriptor.get(b"FontFile2").unwrap() {
        lopdf::Object::Reference(id) => {
            document.get_object(*id).unwrap().as_stream().unwrap()
        }
        other => panic!("unexpected /FontFile2: {other:?}"),
    }
}

/// A dictionary entry that must be a Name, as a String.
fn name_of(dict: &lopdf::Dictionary, key: &[u8]) -> String {
    match dict.get(key).unwrap() {
        lopdf::Object::Name(name) => String::from_utf8_lossy(name).into_owned(),
        other => panic!("expected a name: {other:?}"),
    }
}

/// The `Tf` operations of a saved page, as (font name, size) pairs.
fn page_tf_ops(path: &Path, page: u32) -> Vec<(String, f32)> {
    let document = Document::load(path).unwrap();
    let page_id = *document.get_pages().get(&page).unwrap();
    let content =
        lopdf::content::Content::decode(&document.get_page_content(page_id)).unwrap();
    content
        .operations
        .iter()
        .filter(|op| op.operator == "Tf")
        .map(|op| {
            let name = match op.operands.first() {
                Some(lopdf::Object::Name(name)) => String::from_utf8_lossy(name).into_owned(),
                _ => String::new(),
            };
            let size = op.operands.get(1).and_then(|o| o.as_float().ok()).unwrap_or(0.0);
            (name, size)
        })
        .collect()
}

#[test]
fn the_substitute_is_the_embedded_system_font_when_installed() {
    // system_font.pdf p1 names ABCDEF+OpenSans-Bold with a tiny charset at
    // a fractional 9.5pt: replacing with out-of-charset letters must embed
    // the real installed Open Sans Bold (FontFile2) and keep the size.
    if !open_sans_bold_available() {
        eprintln!("skipping: Open Sans Bold not installed");
        return;
    }
    let target = temp_target("system-font");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "datos".to_owned(),
            replacement: "cifras".to_owned(), // c/i/f/r outside the charset
            allow_fallback_font: true,
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("system_font.pdf"), &target, &edits).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(0, "cifras").unwrap().len(), 1);
    assert!(document.find_text(0, "datos").unwrap().is_empty());

    // The substitute is the embedded system font as a Type0/Identity-H CID
    // font — it cannot be a simple font, because subsetting removes the
    // cmap a simple font would resolve character codes through.
    let reloaded = Document::load(&target).unwrap();
    let substitutes = substitute_fonts(&reloaded, 1);
    assert_eq!(substitutes.len(), 1, "one substitute on the page");
    let (_, type0) = &substitutes[0];
    assert_eq!(name_of(type0, b"Subtype"), "Type0");
    assert_eq!(name_of(type0, b"Encoding"), "Identity-H");
    assert!(type0.get(b"ToUnicode").is_ok(), "search/copy needs /ToUnicode");

    // A subset must announce itself with a six-letter tag (PDF 32000 §9.6.4).
    let base = name_of(type0, b"BaseFont");
    let (tag, family) = base.split_once('+').expect("subset tag");
    assert_eq!(tag.len(), 6);
    assert!(tag.chars().all(|c| c.is_ascii_uppercase()), "{base}");
    assert_eq!(family, "OpenSans-Bold");

    let cid_font = descendant(&reloaded, type0);
    assert_eq!(name_of(&cid_font, b"Subtype"), "CIDFontType2");
    assert_eq!(name_of(&cid_font, b"CIDToGIDMap"), "Identity");
    assert!(cid_font.get(b"W").is_ok(), "CID fonts carry /W, not /Widths");
    let program = font_program(&reloaded, type0);
    assert!(program.dict.get(b"Length1").is_ok(), "the font program is embedded");

    // The fractional size survives: original Tf, substitute Tf, restore Tf
    // all carry 9.5.
    let tf_ops = page_tf_ops(&target, 1);
    assert_eq!(tf_ops.len(), 3);
    assert!(tf_ops.iter().all(|(_, size)| (*size - 9.5).abs() < 0.001), "{tf_ops:?}");
    assert!(tf_ops[1].0.starts_with(SUBSTITUTE_PREFIX), "{tf_ops:?}");

    std::fs::remove_file(target).unwrap();
}

#[test]
fn an_unmatchable_base_font_still_gets_the_base14_substitute() {
    // system_font.pdf p2 names a font that cannot exist anywhere;
    // fc-match's nearest guess must be rejected and base-14 Helvetica used
    // (no embedded font program), still at the original 9.5pt.
    let target = temp_target("system-font-miss");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 1,
            original: "datos".to_owned(),
            replacement: "cifras".to_owned(),
            allow_fallback_font: true,
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("system_font.pdf"), &target, &edits).unwrap();

    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.find_text(1, "cifras").unwrap().len(), 1);

    let reloaded = Document::load(&target).unwrap();
    let substitutes = substitute_fonts(&reloaded, 2);
    assert_eq!(substitutes.len(), 1);
    let (_, substitute) = &substitutes[0];
    // Unchanged from before the CID rework: the base-14 path is still a
    // plain simple Type1 font with nothing embedded.
    assert_eq!(name_of(substitute, b"Subtype"), "Type1");
    assert_eq!(name_of(substitute, b"BaseFont"), "Helvetica");
    assert_eq!(name_of(substitute, b"Encoding"), "WinAnsiEncoding");
    assert!(substitute.get(b"FontDescriptor").is_err(), "base-14: nothing embedded");

    let tf_ops = page_tf_ops(&target, 2);
    assert!(tf_ops.iter().all(|(_, size)| (*size - 9.5).abs() < 0.001), "{tf_ops:?}");

    std::fs::remove_file(target).unwrap();
}

/// How many pixels of a rendered page are not white.
fn ink(path: &Path, page: usize) -> usize {
    let document = PopplerDocument::open(path).unwrap();
    let rendered = document
        .render_page(page, 2.0, pdf_core::Rotation::R0)
        .unwrap();
    rendered
        .pixels
        .chunks_exact(4)
        .filter(|px| px[0] < 200 || px[1] < 200 || px[2] < 200)
        .count()
}

#[test]
fn the_substitute_actually_renders() {
    // The load-bearing assumption of the CID design: a viewer renders a
    // /CIDFontType2 whose embedded program has no cmap, addressed through
    // /CIDToGIDMap /Identity. If that were wrong the failure mode is
    // *blank text with working search* — find_text reads /ToUnicode, not
    // the glyphs — so only counting actual ink can catch it.
    if !open_sans_bold_available() {
        eprintln!("skipping: Open Sans Bold not installed");
        return;
    }
    let target = temp_target("renders");
    let _ = std::fs::remove_file(&target);

    // Replace 5 characters with 40: were the substitute rendering blank,
    // the page would *lose* the original run's ink and drop well below the
    // baseline. A large increase can only come from real glyphs.
    let before = ink(&corpus("system_font.pdf"), 0);
    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "datos".to_owned(),
            replacement: "cifras exactas rendidas con la fuente".to_owned(),
            allow_fallback_font: true,
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("system_font.pdf"), &target, &edits).unwrap();

    let after = ink(&target, 0);
    assert!(
        after > before * 2,
        "the substitute must draw real glyphs, not blanks: {before} → {after}"
    );

    std::fs::remove_file(target).unwrap();
}

#[test]
fn the_embedded_substitute_is_subsetted_and_compressed() {
    // The whole point: a ~220 kB font must not travel whole into the PDF
    // for a six-letter replacement.
    if !open_sans_bold_available() {
        eprintln!("skipping: Open Sans Bold not installed");
        return;
    }
    let on_disk = font_file("OpenSans-Bold")
        .map(|path| std::fs::metadata(path).unwrap().len())
        .unwrap();
    let target = temp_target("subsetted");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "datos".to_owned(),
            replacement: "cifras".to_owned(),
            allow_fallback_font: true,
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("system_font.pdf"), &target, &edits).unwrap();

    let reloaded = Document::load(&target).unwrap();
    let substitutes = substitute_fonts(&reloaded, 1);
    let program = font_program(&reloaded, &substitutes[0].1);

    // /Length1 is the *uncompressed* subset; the stream itself is Flate.
    let uncompressed = program.dict.get(b"Length1").unwrap().as_i64().unwrap() as u64;
    assert!(
        uncompressed * 5 < on_disk,
        "subset should be a fraction of the {on_disk}-byte file, got {uncompressed}"
    );
    assert_eq!(
        name_of(&program.dict, b"Filter"),
        "FlateDecode",
        "the font program must be compressed"
    );
    assert!(
        (program.content.len() as u64) < uncompressed,
        "compressed content must be smaller than /Length1"
    );

    // And the file as a whole stays close to the original, not megabytes.
    let source_size = std::fs::metadata(corpus("system_font.pdf")).unwrap().len();
    let saved_size = std::fs::metadata(&target).unwrap().len();
    assert!(
        saved_size < source_size + 40_000,
        "editing grew the file by {} bytes",
        saved_size - source_size
    );

    std::fs::remove_file(target).unwrap();
}

#[test]
fn several_fonts_on_one_page_keep_distinct_resources() {
    // multi_font.pdf draws four runs in three fonts on ONE page. Every
    // substitute used to be registered under a single fixed resource name,
    // so the last font silently retypefaced all the earlier edits and the
    // orphaned fonts were still written out. Each distinct font must now
    // get its own name — and the font shared by runs 1 and 4, the same one.
    if !(open_sans_bold_available() && font_available("DejaVuSans")) {
        eprintln!("skipping: Open Sans Bold / DejaVu Sans not installed");
        return;
    }
    let target = temp_target("multi-font");
    let _ = std::fs::remove_file(&target);

    let edit = |original: &str, replacement: &str| TextEdit {
        page: 0,
        original: original.to_owned(),
        replacement: replacement.to_owned(),
        allow_fallback_font: true,
        ..TextEdit::default()
    };
    let edits = Edits {
        text_edits: vec![
            edit("datos", "cifras"),
            edit("libro", "manual"),
            edit("papel", "carton"),
            edit("sota", "reyes"),
        ],
        ..Edits::default()
    };
    save_with_edits(&corpus("multi_font.pdf"), &target, &edits).unwrap();

    // All four replacements survive, none of the originals.
    let document = PopplerDocument::open(&target).unwrap();
    for replacement in ["cifras", "manual", "carton", "reyes"] {
        assert_eq!(
            document.find_text(0, replacement).unwrap().len(),
            1,
            "{replacement} missing"
        );
    }
    for original in ["datos", "libro", "papel", "sota"] {
        assert!(
            document.find_text(0, original).unwrap().is_empty(),
            "{original} still present"
        );
    }

    // Three distinct fonts → three distinct resource names.
    let reloaded = Document::load(&target).unwrap();
    let substitutes = substitute_fonts(&reloaded, 1);
    assert_eq!(substitutes.len(), 3, "one resource per distinct font");

    // Runs 1 and 4 share a font, so they must share one resource: exactly
    // two of the three Tf selections point at the same name.
    let selected: Vec<String> = page_tf_ops(&target, 1)
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| name.starts_with(SUBSTITUTE_PREFIX))
        .collect();
    assert_eq!(selected.len(), 4, "one substitute Tf per edit: {selected:?}");
    let distinct: std::collections::BTreeSet<&String> = selected.iter().collect();
    assert_eq!(distinct.len(), 3, "runs 1 and 4 must share a font: {selected:?}");
    assert_eq!(selected[0], selected[3], "same font, same resource");

    std::fs::remove_file(target).unwrap();
}

#[test]
fn a_font_used_twice_is_embedded_once() {
    // Pins the "7 edits = 7 full font copies" regression: the number of
    // embedded font programs must follow the number of distinct *fonts*,
    // not the number of edits.
    if !(open_sans_bold_available() && font_available("DejaVuSans")) {
        eprintln!("skipping: Open Sans Bold / DejaVu Sans not installed");
        return;
    }
    let target = temp_target("embed-once");
    let _ = std::fs::remove_file(&target);

    let edit = |original: &str, replacement: &str| TextEdit {
        page: 0,
        original: original.to_owned(),
        replacement: replacement.to_owned(),
        allow_fallback_font: true,
        ..TextEdit::default()
    };
    let edits = Edits {
        text_edits: vec![
            edit("datos", "cifras"),
            edit("libro", "manual"),
            edit("sota", "reyes"), // same font as the first edit
        ],
        ..Edits::default()
    };
    save_with_edits(&corpus("multi_font.pdf"), &target, &edits).unwrap();

    // Two system fonts were used across three edits → two font programs.
    let reloaded = Document::load(&target).unwrap();
    let programs = reloaded
        .objects
        .values()
        .filter_map(|object| object.as_stream().ok())
        .filter(|stream| stream.dict.get(b"Length1").is_ok())
        .count();
    assert_eq!(programs, 2, "one embedded program per distinct font");

    std::fs::remove_file(target).unwrap();
}

#[test]
fn a_rewritten_multi_stream_page_is_compressed() {
    // lopdf compresses the content stream it rewrites — except when
    // /Contents was an array of several streams, where it drops in a fresh
    // uncompressed one.
    let target = temp_target("content-compressed");
    let _ = std::fs::remove_file(&target);

    // lopdf's `compress` declines when Flate would not save more than 19
    // bytes, so the payload has to be big enough for the answer to mean
    // something — a paragraph-sized, highly compressible replacement.
    let replacement = "texto largo y repetido ".repeat(40);
    let edits = Edits {
        text_edits: vec![TextEdit {
            page: 0,
            original: "part second".to_owned(),
            replacement,
            ..TextEdit::default()
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("multistream.pdf"), &target, &edits).unwrap();

    let reloaded = Document::load(&target).unwrap();
    let page_id = *reloaded.get_pages().get(&1).unwrap();
    let contents = reloaded.get_dictionary(page_id).unwrap().get(b"Contents").unwrap();
    let ids: Vec<lopdf::ObjectId> = match contents {
        lopdf::Object::Reference(id) => vec![*id],
        lopdf::Object::Array(items) => {
            items.iter().filter_map(|i| i.as_reference().ok()).collect()
        }
        other => panic!("unexpected /Contents: {other:?}"),
    };
    assert!(!ids.is_empty());
    for id in ids {
        let stream = reloaded.get_object(id).unwrap().as_stream().unwrap();
        assert_eq!(
            name_of(&stream.dict, b"Filter"),
            "FlateDecode",
            "the rewritten page content must be compressed"
        );
    }

    std::fs::remove_file(target).unwrap();
}
