//! Tesseract-backed OCR (the recognition side of Phase 5).
//!
//! Input: a page rasterized by the read path (`RenderedPage`, RGBA8).
//! Output: recognized words with their boxes in page points (top-left
//! origin, the project-wide convention) — ready for pdf-write to lay an
//! invisible text layer over the scan. No PDF structures in this crate.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};
use leptess::LepTess;
use pdf_core::{OcrWord, PageRect, RenderedPage};
use thiserror::Error;

/// Default Tesseract language spec, per the roadmap: Spanish + English.
/// Callers fall back to plain "eng" when the spa pack is missing.
pub const DEFAULT_LANGUAGES: &str = "spa+eng";

/// Installed language packs, sorted: the `*.traineddata` stems in the
/// first tessdata directory that contains any — mirroring the engine,
/// which loads from a single directory. `osd` (orientation/script
/// detection, not a language) is excluded. Empty when no directory is
/// found; the engine may still work through its compiled-in data path.
pub fn available_languages() -> Vec<String> {
    tessdata_candidates()
        .iter()
        .map(|dir| languages_in_dir(dir))
        .find(|languages| !languages.is_empty())
        .unwrap_or_default()
}

/// Where distros put Tesseract language packs, in the engine's own
/// resolution order: `TESSDATA_PREFIX` first, then system locations.
fn tessdata_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(prefix) = std::env::var_os("TESSDATA_PREFIX") {
        candidates.push(PathBuf::from(prefix));
    }
    candidates.extend(
        [
            "/usr/share/tesseract/tessdata",          // Fedora
            "/usr/share/tessdata",                    // Arch
            "/usr/local/share/tessdata",              // source installs
            "/usr/share/tesseract-ocr/5/tessdata",    // Debian/Ubuntu
            "/usr/share/tesseract-ocr/4.00/tessdata", // older Debian/Ubuntu
        ]
        .iter()
        .map(PathBuf::from),
    );
    candidates
}

/// Language codes in one tessdata directory (unreadable → empty).
fn languages_in_dir(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut languages: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension()? != "traineddata" {
                return None;
            }
            let stem = path.file_stem()?.to_str()?;
            (stem != "osd").then(|| stem.to_owned())
        })
        .collect();
    languages.sort();
    languages
}

/// Words below this Tesseract confidence (0-100) are dropped: garbage in
/// the invisible layer would pollute search and copy.
const MIN_WORD_CONFIDENCE: i32 = 30;

/// Errors produced by the OCR engine. Messages may be shown to the user.
#[derive(Debug, Error)]
pub enum OcrError {
    #[error("Could not initialize Tesseract for '{language}' (is the language pack installed?): {reason}")]
    Init { language: String, reason: String },

    #[error("Could not run OCR: {0}")]
    Recognize(String),
}

/// Recognizes text on `page`, which was rendered at `scale` (1.0 = one
/// pixel per PDF point / 72 dpi). Word boxes come back in page points.
/// `languages` is a Tesseract spec such as "spa+eng".
pub fn recognize(
    page: &RenderedPage,
    scale: f64,
    languages: &str,
) -> Result<Vec<OcrWord>, OcrError> {
    let mut engine = LepTess::new(None, languages).map_err(|error| OcrError::Init {
        language: languages.to_owned(),
        reason: error.to_string(),
    })?;

    // Tesseract ingests encoded images; PNG round-trips RGBA8 losslessly.
    // Straight from the page's own pixels: a big one is hundreds of megabytes.
    if page.pixels.len() != page.width as usize * page.height as usize * 4 {
        return Err(OcrError::Recognize("render buffer size mismatch".to_owned()));
    }
    let mut encoded = Cursor::new(Vec::new());
    PngEncoder::new(&mut encoded)
        .write_image(&page.pixels, page.width, page.height, ExtendedColorType::Rgba8)
        .map_err(|error| OcrError::Recognize(error.to_string()))?;

    engine
        .set_image_from_mem(encoded.get_ref())
        .map_err(|error| OcrError::Recognize(error.to_string()))?;
    drop(encoded);
    // Real dpi stops Tesseract from guessing one (and skewing box sizes).
    engine.set_source_resolution((72.0 * scale).round() as i32);

    let hocr = engine
        .get_hocr_text(0)
        .map_err(|error| OcrError::Recognize(error.to_string()))?;
    Ok(parse_hocr(&hocr, scale))
}

/// Extracts word boxes from Tesseract's hOCR output, mapping pixel
/// coordinates back to page points via `scale`. Pure parsing — unit
/// tested without the engine.
///
/// Words look like:
/// `<span class='ocrx_word' id='…' title='bbox 10 20 30 40; x_wconf 96'>Hi</span>`
fn parse_hocr(hocr: &str, scale: f64) -> Vec<OcrWord> {
    let mut words = Vec::new();
    // Every chunk after a marker starts inside the word's opening tag.
    for chunk in hocr.split("ocrx_word").skip(1) {
        let Some(word) = parse_word_chunk(chunk, scale) else {
            continue;
        };
        words.push(word);
    }
    words
}

/// One `ocrx_word` chunk: `… title='bbox x0 y0 x1 y1; x_wconf NN'>text</span>…`
fn parse_word_chunk(chunk: &str, scale: f64) -> Option<OcrWord> {
    // The bbox lives in the title attribute, before the tag closes.
    let tag_end = chunk.find('>')?;
    let tag = &chunk[..tag_end];
    let bbox = tag.find("bbox ").map(|start| &tag[start + 5..])?;
    let mut numbers = bbox
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .map_while(|part| part.parse::<f64>().ok());
    let (x0, y0, x1, y1) = (
        numbers.next()?,
        numbers.next()?,
        numbers.next()?,
        numbers.next()?,
    );
    if x1 <= x0 || y1 <= y0 {
        return None;
    }

    // Low-confidence garbage stays out of the text layer.
    if let Some(confidence) = tag
        .find("x_wconf ")
        .and_then(|start| tag[start + 8..].split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|digits| digits.parse::<i32>().ok())
    {
        if confidence < MIN_WORD_CONFIDENCE {
            return None;
        }
    }

    let inner = &chunk[tag_end + 1..chunk[tag_end..].find("</span>")? + tag_end];
    let text = strip_markup(inner);
    if text.trim().is_empty() {
        return None;
    }

    Some(OcrWord {
        text,
        rect: PageRect {
            x: x0 / scale,
            y: y0 / scale,
            width: (x1 - x0) / scale,
            height: (y1 - y0) / scale,
        },
    })
}

/// Drops nested tags (`<strong>`, `<em>`) and unescapes the entities
/// hOCR emits inside word text.
fn strip_markup(input: &str) -> String {
    let mut text = String::with_capacity(input.len());
    let mut in_tag = false;
    for c in input.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => text.push(c),
            _ => {}
        }
    }
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_words_with_boxes_scaled_back_to_points() {
        // Two words at 2x scale; pixels halve back into points.
        let hocr = "<span class='ocrx_word' id='word_1' \
                    title='bbox 20 40 120 60; x_wconf 96'>Hello</span> \
                    <span class='ocrx_word' id='word_2' \
                    title='bbox 130 40 200 60; x_wconf 91'><strong>world!</strong></span>";
        let words = parse_hocr(hocr, 2.0);
        assert_eq!(words.len(), 2);
        assert_eq!(words[0].text, "Hello");
        assert_eq!(
            words[0].rect,
            PageRect { x: 10.0, y: 20.0, width: 50.0, height: 10.0 }
        );
        assert_eq!(words[1].text, "world!", "nested markup stripped");
        assert_eq!(words[1].rect.x, 65.0);
    }

    #[test]
    fn drops_low_confidence_empty_and_degenerate_words() {
        let hocr = "<span class='ocrx_word' title='bbox 0 0 10 10; x_wconf 12'>noise</span>\
                    <span class='ocrx_word' title='bbox 0 0 10 10; x_wconf 90'> </span>\
                    <span class='ocrx_word' title='bbox 10 10 10 30; x_wconf 90'>flat</span>\
                    <span class='ocrx_word' title='bbox 5 5 25 15; x_wconf 90'>keep</span>";
        let words = parse_hocr(hocr, 1.0);
        assert_eq!(words.len(), 1);
        assert_eq!(words[0].text, "keep");
    }

    #[test]
    fn lists_traineddata_stems_sorted_excluding_osd() {
        let dir = std::env::temp_dir().join("openpdfreader-ocr-langs-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("configs")).unwrap();
        for name in ["spa.traineddata", "eng.traineddata", "osd.traineddata", "notes.txt"] {
            std::fs::write(dir.join(name), b"").unwrap();
        }
        assert_eq!(languages_in_dir(&dir), ["eng", "spa"]);
        assert!(languages_in_dir(&dir.join("missing")).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unescapes_hocr_entities() {
        let hocr = "<span class='ocrx_word' title='bbox 0 0 50 10; x_wconf 88'>R&amp;D</span>";
        let words = parse_hocr(hocr, 1.0);
        assert_eq!(words[0].text, "R&D");
    }
}
