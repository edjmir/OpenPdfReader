//! Damaged files must end in an error or in a document, never in a crash or a
//! hang. Needs qpdf, for the ones that say they are protected.

#[path = "../../../tests/support/damage.rs"]
mod damage;

use std::path::Path;

use pdf_core::{
    FormFieldKind, FormFill, FormValue, Markup, MarkupKind, OcrWord, PageRect, PageRotation, PageText, Rgb, Rotation,
    TextEdit,
};
use pdf_write::Edits;

/// All that is read from a file when it is opened, and all that can be written
/// without a picture. Returns whether it opened.
fn read_and_write(path: &Path) -> bool {
    let _ = pdf_write::protection(path, None);
    let _ = pdf_write::is_signed(path);
    let _ = pdf_write::signature_coverage(path, None);
    let _ = pdf_write::list_images(path, None);
    let fields = pdf_write::list_fields(path, None).unwrap_or_default();
    let listed = pdf_write::list_annotations(path, None);
    let opened = listed.is_ok();

    let rect = PageRect { x: 20.0, y: 20.0, width: 100.0, height: 30.0 };
    let form_values = fields.into_iter().map(|field| {
        let value = match field.kind {
            FormFieldKind::Text { .. } => FormValue::Text("new".into()),
            FormFieldKind::Checkbox { checked, .. } => FormValue::Checkbox(!checked),
            FormFieldKind::Choice { options, .. } => FormValue::Choice(options.last().cloned().unwrap_or_default()),
            FormFieldKind::Radio { on_state, .. } => FormValue::Radio(on_state),
        };
        FormFill { name: field.name, value }
    });
    let edits = Edits {
        markups: vec![Markup { page: 0, rects: vec![rect], kind: MarkupKind::Highlight, color: Rgb::new(1, 2, 3) }],
        deleted_annotations: listed.unwrap_or_default().iter().take(1).map(|annotation| annotation.id).collect(),
        rotations: vec![PageRotation { page: 0, rotation: Rotation::R90 }],
        page_order: vec![0],
        ocr_text: vec![PageText { page: 0, words: vec![OcrWord { text: "word Ω".into(), rect }] }],
        form_values: form_values.collect(),
        merge_with: vec![path.to_path_buf()],
        ..Default::default()
    };
    // One by one too: an impossible change stops the others.
    let alone = [
        Edits { page_order: vec![0], ..Default::default() },
        Edits { form_values: edits.form_values.clone(), ..Default::default() },
        Edits { merge_with: edits.merge_with.clone(), ..Default::default() },
    ];
    for edits in alone.iter().chain([&edits]) {
        if let Ok(written) = pdf_write::scratch_with_edits(path, edits) {
            pdf_write::list_annotations(written.path(), None).expect("what we write can be read");
        }
    }
    for original in ["Hello", "a"] {
        let edit = TextEdit {
            original: original.into(),
            replacement: "Other".into(),
            allow_fallback_font: true,
            ..Default::default()
        };
        let _ = pdf_write::review_text_edit(path, None, &[], &edit);
        let _ = pdf_write::scratch_with_edits(path, &Edits { text_edits: vec![edit], ..Default::default() });
    }
    opened
}

#[test]
fn every_broken_file_ends_well() {
    damage::every_broken_file("every_broken_file_ends_well", read_and_write);
}

#[test]
fn files_changed_at_random_end_well() {
    damage::mutations("files_changed_at_random_end_well", 200, read_and_write);
}
