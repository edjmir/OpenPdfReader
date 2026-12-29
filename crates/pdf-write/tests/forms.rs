//! Reading and filling AcroForm fields: list the corpus form, fill it, and
//! confirm the written values come back — and that Poppler still opens it.

use std::path::{Path, PathBuf};

use pdf_core::{FormFieldKind, FormFill, FormValue, PdfDocument, Rotation};
use pdf_render::PopplerDocument;
use pdf_write::{list_fields, save_with_edits, Change, Edits, WriteError};

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name)
}

fn temp_target(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("openpdfreader-forms-test-{name}.pdf"))
}

fn field_kind(path: &Path, name: &str) -> FormFieldKind {
    list_fields(path, None)
        .unwrap()
        .into_iter()
        .find(|field| field.name == name)
        .unwrap_or_else(|| panic!("field {name} not found"))
        .kind
}

#[test]
fn lists_the_corpus_form_fields_with_current_values() {
    let fields = list_fields(&corpus("form.pdf"), None).unwrap();
    // text + checkbox + two radio options.
    assert_eq!(fields.len(), 4);

    let text = fields.iter().find(|f| f.name == "fullname").unwrap();
    assert_eq!(text.label, "fullname");
    assert_eq!(
        text.kind,
        FormFieldKind::Text {
            value: "World".to_owned(),
            multiline: false,
        }
    );

    let checkbox = fields.iter().find(|f| f.name == "subscribe").unwrap();
    assert_eq!(
        checkbox.kind,
        FormFieldKind::Checkbox {
            checked: false,
            on_state: "Yes".to_owned(),
        }
    );

    // Widget geometry, top-left origin on the 200x100 page. Text field
    // /Rect [20 60 180 80] → y = 100 - 80 = 20.
    assert_eq!(text.page, 0);
    assert_eq!((text.rect.x, text.rect.y), (20.0, 20.0));
    assert_eq!((text.rect.width, text.rect.height), (160.0, 20.0));
    // Checkbox /Rect [20 20 40 40] → y = 100 - 40 = 60.
    assert_eq!((checkbox.rect.x, checkbox.rect.y), (20.0, 60.0));

    // The radio group emits one field per option, sharing the name.
    let radio: Vec<_> = fields.iter().filter(|f| f.name == "gender").collect();
    assert_eq!(radio.len(), 2);
    let selected: Vec<_> = radio
        .iter()
        .filter_map(|f| match &f.kind {
            FormFieldKind::Radio { on_state, selected } => Some((on_state.as_str(), *selected)),
            _ => None,
        })
        .collect();
    assert!(selected.contains(&("M", true)), "M is the current value: {selected:?}");
    assert!(selected.contains(&("F", false)), "F is not selected: {selected:?}");
    // Each option carries its own widget position ([20 5 32 17] → y = 83).
    assert!(radio.iter().any(|f| (f.rect.x, f.rect.y) == (20.0, 83.0)));
    assert!(radio.iter().any(|f| f.rect.x == 50.0));
}

#[test]
fn documents_without_a_form_list_nothing() {
    assert!(list_fields(&corpus("text.pdf"), None).unwrap().is_empty());
}

#[test]
fn filling_writes_the_values_and_poppler_still_opens_it() {
    let target = temp_target("filled");
    let _ = std::fs::remove_file(&target);

    let edits = Edits {
        form_values: vec![
            FormFill {
                name: "fullname".to_owned(),
                value: FormValue::Text("Ada Lovelace".to_owned()),
            },
            FormFill {
                name: "subscribe".to_owned(),
                value: FormValue::Checkbox(true),
            },
        ],
        ..Edits::default()
    };
    save_with_edits(&corpus("form.pdf"), &target, &edits).unwrap();

    // The values round-trip back through the reader.
    assert_eq!(
        field_kind(&target, "fullname"),
        FormFieldKind::Text {
            value: "Ada Lovelace".to_owned(),
            multiline: false,
        }
    );
    assert_eq!(
        field_kind(&target, "subscribe"),
        FormFieldKind::Checkbox {
            checked: true,
            on_state: "Yes".to_owned(),
        }
    );

    // Poppler (the read engine) still opens the filled copy.
    let document = PopplerDocument::open(&target).unwrap();
    assert_eq!(document.page_count(), 1);
    assert!(document.has_form_fields());

    std::fs::remove_file(target).unwrap();
}

#[test]
fn selecting_a_radio_option_moves_the_group_value() {
    let target = temp_target("radio");
    let _ = std::fs::remove_file(&target);

    // Switch the "gender" group from M (the default) to F.
    let edits = Edits {
        form_values: vec![FormFill {
            name: "gender".to_owned(),
            value: FormValue::Radio("F".to_owned()),
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("form.pdf"), &target, &edits).unwrap();

    // Re-reading, F is now selected and M is not.
    let selected: Vec<(String, bool)> = list_fields(&target, None)
        .unwrap()
        .into_iter()
        .filter_map(|field| match field.kind {
            FormFieldKind::Radio { on_state, selected } => Some((on_state, selected)),
            _ => None,
        })
        .collect();
    assert!(selected.contains(&("F".to_owned(), true)));
    assert!(selected.contains(&("M".to_owned(), false)));

    assert!(PopplerDocument::open(&target).is_ok());
    std::fs::remove_file(target).unwrap();
}

#[test]
fn a_field_that_is_not_there_writes_no_file() {
    let target = temp_target("unknown");
    let _ = std::fs::remove_file(&target);
    let edits = Edits {
        form_values: vec![FormFill {
            name: "does-not-exist".to_owned(),
            value: FormValue::Text("x".to_owned()),
        }],
        ..Edits::default()
    };
    let result = save_with_edits(&corpus("form.pdf"), &target, &edits);
    assert!(
        matches!(&result, Err(WriteError::NotIncluded(Change::Field(name))) if name == "does-not-exist"),
        "{result:?}"
    );
    assert!(!target.exists());
}

/// Dark pixels of the first page inside `[x0, y0, x1, y1]`, in points.
fn ink(path: &Path, [x0, y0, x1, y1]: [u32; 4]) -> usize {
    let page = PopplerDocument::open(path).unwrap().render_page(0, 2.0, Rotation::R0).unwrap();
    (y0 * 2..y1 * 2)
        .flat_map(|y| (x0 * 2..x1 * 2).map(move |x| (x, y)))
        .filter(|(x, y)| page.pixels[((y * page.width + x) * 4) as usize] < 128)
        .count()
}

/// The printing filters of the system draw the looks of the fields, not their
/// values. qpdf does the same when it flattens a document.
#[test]
fn what_is_filled_in_is_there_when_only_the_looks_are_drawn() {
    let field = [20, 20, 180, 40];
    // Greek is not in Helvetica: an installed font draws it.
    for (name, text) in [("latin", "Año nuevo"), ("greek", "Ωμέγα")] {
        let target = temp_target(name);
        let flat = temp_target(&format!("{name}-flat"));
        let edits = Edits {
            form_values: vec![
                FormFill { name: "fullname".to_owned(), value: FormValue::Text(text.to_owned()) },
                FormFill { name: "subscribe".to_owned(), value: FormValue::Checkbox(true) },
            ],
            ..Edits::default()
        };
        save_with_edits(&corpus("form.pdf"), &target, &edits).unwrap();
        assert!(ink(&target, field) > 50, "{name}: a reader draws it");

        let flattened = std::process::Command::new("qpdf")
            .args(["--generate-appearances", "--flatten-annotations=print"])
            .args([&target, &flat])
            .status();
        if flattened.is_err() {
            eprintln!("skipping: qpdf is not installed");
            continue;
        }
        assert!(ink(&flat, field) > 50, "{name}: a printing filter draws it");
        assert!(ink(&flat, [20, 60, 40, 80]) > 50, "{name}: and the ticked box");
        std::fs::remove_file(target).unwrap();
        std::fs::remove_file(flat).unwrap();
    }
}

#[test]
fn a_field_left_as_it_was_keeps_its_look() {
    let target = temp_target("untouched");
    let filled = |text: &str| Edits {
        form_values: vec![FormFill {
            name: "fullname".to_owned(),
            value: FormValue::Text(text.to_owned()),
        }],
        ..Edits::default()
    };
    save_with_edits(&corpus("form.pdf"), &target, &filled("World")).unwrap();
    let page = |path: &Path| {
        PopplerDocument::open(path).unwrap().render_page(0, 1.0, Rotation::R0).unwrap().pixels
    };
    assert_eq!(page(&target), page(&corpus("form.pdf")));
    std::fs::remove_file(target).unwrap();
}
