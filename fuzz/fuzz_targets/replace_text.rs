//! Replacing a word, with what the font says of its letters chosen too: the
//! data is `cmap`, a line with `%%`, and the content of the page.
#![no_main]

use libfuzzer_sys::fuzz_target;
use pdf_core::{TextAlignment, TextEdit};
use pdf_write::Edits;

fuzz_target!(|data: &[u8]| {
    let cut = data.windows(3).position(|window| window == b"%%\n");
    let (cmap, content) = cut.map_or((&[][..], data), |at| (&data[..at], &data[at + 3..]));
    openpdfreader_fuzz::with_file(&openpdfreader_fuzz::page(content, cmap), |path| {
        for (original, replacement, alignment) in [
            ("Hello", "Hello there", TextAlignment::Left),
            ("AB", "BA", TextAlignment::Right),
            ("world", "", TextAlignment::Center),
        ] {
            let edit = TextEdit {
                original: original.into(),
                replacement: replacement.into(),
                alignment,
                // Another font would be looked for in this computer, which is slow.
                allow_fallback_font: false,
                ..Default::default()
            };
            let edits = Edits { text_edits: vec![edit], ..Default::default() };
            if let Ok(written) = pdf_write::scratch_with_edits(path, &edits) {
                pdf_write::list_images(written.path(), None).expect("what we write can be read");
            }
        }
    });
});
