//! What the fuzz targets share: from the bytes of the fuzzer to a file that
//! gets past the first checks.

use std::path::{Path, PathBuf};

/// Calls `open` with a file that holds `data`, as a whole PDF.
///
/// The fuzzer moves bytes, and then the index of a PDF points to the wrong
/// places and nothing opens. So data that brings no index of its own (that has
/// no `startxref`) gets one made for it.
///
/// Protected files are left out: reading them is the work of qpdf, which is
/// another program.
pub fn with_file(data: &[u8], open: impl FnOnce(&Path)) {
    if contains(data, b"/Encrypt") {
        return;
    }
    let path = path();
    let written = match contains(data, b"startxref") {
        true => std::fs::write(&path, data),
        false => std::fs::write(&path, indexed(data)),
    };
    written.expect("the temporary folder can be written");
    open(&path);
}

/// A page whose content is `content`, with a font `F`, a picture `I` and a form
/// `X`. `cmap` says which letter is each code of a second font, `C`.
pub fn page(content: &[u8], cmap: &[u8]) -> Vec<u8> {
    let mut file = b"%PDF-1.7
1 0 obj
<</Type/Catalog/Pages 2 0 R>>
endobj
2 0 obj
<</Type/Pages/Kids[3 0 R]/Count 1>>
endobj
3 0 obj
<</Type/Page/Parent 2 0 R/MediaBox[0 0 300 200]/Contents 4 0 R/Resources<</Font<</F 5 0 R/C 6 0 R>>/XObject<</I 8 0 R/X 9 0 R>>>>>>
endobj
5 0 obj
<</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding/WinAnsiEncoding>>
endobj
6 0 obj
<</Type/Font/Subtype/Type1/BaseFont/Helvetica/FirstChar 65/LastChar 68/Widths[600 500 400 300]/ToUnicode 7 0 R>>
endobj
"
    .to_vec();
    stream(&mut file, 4, b"", content);
    stream(&mut file, 7, b"", cmap);
    stream(&mut file, 8, b"/Type/XObject/Subtype/Image/Width 1/Height 1/ColorSpace/DeviceGray/BitsPerComponent 8", b"x");
    stream(&mut file, 9, b"/Type/XObject/Subtype/Form/BBox[0 0 300 200]/Resources<</Font<</F 5 0 R>>>>", content);
    file
}

fn stream(file: &mut Vec<u8>, number: u32, entries: &[u8], data: &[u8]) {
    file.extend_from_slice(format!("{number} 0 obj\n<</Length {}", data.len()).as_bytes());
    file.extend_from_slice(entries);
    file.extend_from_slice(b">>\nstream\n");
    file.extend_from_slice(data);
    file.extend_from_slice(b"\nendstream\nendobj\n");
}

/// `objects` with the index that tells where each one is. The catalog is the
/// first object that says it is one.
fn indexed(objects: &[u8]) -> Vec<u8> {
    let mut file = objects.to_vec();
    let mut places = std::collections::BTreeMap::new();
    for at in 0..objects.len() {
        let starts_line = at == 0 || matches!(objects[at - 1], b'\n' | b'\r');
        if let Some(number) = starts_line.then(|| object_number(&objects[at..])).flatten() {
            places.insert(number, at);
        }
    }
    let catalog = places
        .iter()
        .find(|(_, &at)| {
            let object = &objects[at..];
            let end = find(object, b"endobj").unwrap_or(object.len());
            contains(&object[..end], b"/Catalog")
        })
        .map_or(1, |(&number, _)| number);
    let start = file.len() + 1;
    file.extend_from_slice(b"\nxref\n0 1\n0000000000 65535 f \n");
    for (number, at) in &places {
        file.extend_from_slice(format!("{number} 1\n{at:010} 00000 n \n").as_bytes());
    }
    let size = places.keys().next_back().map_or(1, |last| last + 1);
    file.extend_from_slice(
        format!("trailer\n<</Size {size}/Root {catalog} 0 R>>\nstartxref\n{start}\n%%EOF\n").as_bytes(),
    );
    file
}

/// The number of the object that starts here (`12 0 obj`).
fn object_number(text: &[u8]) -> Option<u32> {
    let digits = text.iter().take(7).take_while(|byte| byte.is_ascii_digit()).count();
    text[digits..].starts_with(b" 0 obj").then(|| std::str::from_utf8(&text[..digits]).ok()?.parse().ok()).flatten()
}

fn find(text: &[u8], word: &[u8]) -> Option<usize> {
    text.windows(word.len()).position(|window| window == word)
}

fn contains(text: &[u8], word: &[u8]) -> bool {
    find(text, word).is_some()
}

/// In memory where there is such a folder: this is written thousands of times.
fn path() -> PathBuf {
    let memory = Path::new("/dev/shm");
    let folder = if memory.is_dir() { memory.to_path_buf() } else { std::env::temp_dir() };
    folder.join(format!("openpdfreader-fuzz-{}.pdf", std::process::id()))
}
