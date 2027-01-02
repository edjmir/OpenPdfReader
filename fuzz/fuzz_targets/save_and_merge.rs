//! Saving with changes of every kind, and merging.
#![no_main]

use libfuzzer_sys::fuzz_target;
use pdf_core::{
    FormFieldKind, FormFill, FormValue, Markup, MarkupKind, OcrWord, PageRect, PageRotation, PageText, Rgb, Rotation,
};
use pdf_write::{Edits, Purpose};

fuzz_target!(|data: &[u8]| {
    openpdfreader_fuzz::with_file(data, |path| {
        let rect = PageRect { x: 20.0, y: 20.0, width: 100.0, height: 30.0 };
        let fields = pdf_write::list_fields(path, None).unwrap_or_default();
        let form_values = fields.into_iter().map(|field| {
            let value = match field.kind {
                FormFieldKind::Text { .. } => FormValue::Text("new".into()),
                FormFieldKind::Checkbox { checked, .. } => FormValue::Checkbox(!checked),
                FormFieldKind::Choice { options, .. } => FormValue::Choice(options.last().cloned().unwrap_or_default()),
                FormFieldKind::Radio { on_state, .. } => FormValue::Radio(on_state),
            };
            FormFill { name: field.name, value }
        });
        let all = Edits {
            markups: vec![Markup { page: 0, rects: vec![rect], kind: MarkupKind::Underline, color: Rgb::new(1, 2, 3) }],
            deleted_annotations: pdf_write::list_annotations(path, None)
                .unwrap_or_default()
                .iter()
                .take(1)
                .map(|annotation| annotation.id)
                .collect(),
            rotations: vec![PageRotation { page: 0, rotation: Rotation::R90 }],
            page_order: vec![0],
            ocr_text: vec![PageText { page: 0, words: vec![OcrWord { text: "word Ω".into(), rect }] }],
            form_values: form_values.collect(),
            merge_with: vec![path.to_path_buf()],
            ..Default::default()
        };
        let merged = Edits { merge_with: all.merge_with.clone(), ..Default::default() };
        let extracted = Edits { page_order: vec![0], purpose: Purpose::NewFile, ..Default::default() };
        let printed = Edits { purpose: Purpose::Paper, ..Default::default() };
        for edits in [merged, all, extracted, printed] {
            if let Ok(written) = pdf_write::scratch_with_edits(path, &edits) {
                pdf_write::list_annotations(written.path(), None).expect("what we write can be read");
            }
        }
    });
});
