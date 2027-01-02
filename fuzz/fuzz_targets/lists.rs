//! What is listed when a document is opened.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    openpdfreader_fuzz::with_file(data, |path| {
        let _ = pdf_write::protection(path, None);
        let _ = pdf_write::is_signed(path);
        let _ = pdf_write::signature_coverage(path, None);
        let _ = pdf_write::list_annotations(path, None);
        let _ = pdf_write::list_fields(path, None);
        let _ = pdf_write::list_images(path, None);
    });
});
