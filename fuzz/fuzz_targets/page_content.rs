//! The operators of a page: where its pictures are, and its words.
#![no_main]

use libfuzzer_sys::fuzz_target;
use pdf_core::TextEdit;

fuzz_target!(|data: &[u8]| {
    openpdfreader_fuzz::with_file(&openpdfreader_fuzz::page(data, b""), |path| {
        let _ = pdf_write::list_images(path, None);
        let edit = TextEdit { original: "Hello".into(), replacement: "Other".into(), ..Default::default() };
        let _ = pdf_write::review_text_edit(path, None, &[], &edit);
    });
});
