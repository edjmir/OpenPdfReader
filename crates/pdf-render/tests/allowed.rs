//! What a document allows, as other programs wrote it.

use std::path::{Path, PathBuf};

use pdf_core::{Allowed, PdfDocument, PdfError};
use pdf_render::PopplerDocument;

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus").join(name)
}

const NOTHING: Allowed = Allowed {
    print: false,
    print_sharp: false,
    copy: false,
    change: false,
    pages: false,
    comment: false,
    fill_forms: false,
};

#[test]
fn the_limits_that_other_programs_set_are_read() {
    let only_forms = Allowed { print: true, fill_forms: true, ..NOTHING };
    for (name, password, expected) in [
        ("text.pdf", None, Allowed::EVERYTHING),
        // One password for everything: whoever has it is the owner.
        ("encrypted.pdf", Some("secret"), Allowed::EVERYTHING),
        ("restricted_libreoffice.pdf", None, only_forms),
        ("restricted_pypdf.pdf", None, only_forms),
        ("restricted_mupdf.pdf", Some("open"), Allowed { print: true, print_sharp: true, ..NOTHING }),
        ("restricted_all.pdf", None, NOTHING),
    ] {
        let document = match password {
            Some(password) => PopplerDocument::open_with_password(&corpus(name), password),
            None => PopplerDocument::open(&corpus(name)),
        };
        assert_eq!(document.unwrap().allowed(), expected, "{name}");
    }
    let first_kind = PopplerDocument::open(&corpus("restricted_ghostscript.pdf")).unwrap().allowed();
    assert!(first_kind.print && first_kind.print_sharp && first_kind.copy);
    assert!(!first_kind.change && !first_kind.comment);
}

#[test]
fn the_permissions_password_allows_everything() {
    for name in ["ghostscript", "libreoffice", "pypdf", "mupdf", "all"] {
        let path = corpus(&format!("restricted_{name}.pdf"));
        let document = PopplerDocument::open_with_password(&path, "permissions").unwrap();
        // (Of low-resolution printing Poppler says the same as without it.)
        assert_eq!(Allowed { print_sharp: true, ..document.allowed() }, Allowed::EVERYTHING, "{name}");
        let wrong = PopplerDocument::open_with_password(&path, "wrong").err();
        assert!(matches!(wrong, Some(PdfError::PasswordRequired)), "{name}");
    }
}

#[test]
fn text_can_be_found_whatever_the_document_allows() {
    let document = PopplerDocument::open(&corpus("restricted_libreoffice.pdf")).unwrap();
    assert_eq!(document.find_text(0, "quick brown").unwrap().len(), 1);
}

#[test]
fn as_pictures_the_pages_are_the_same_and_have_no_text() {
    let document = PopplerDocument::open(&corpus("three-pages.pdf")).unwrap();
    let path = std::env::temp_dir().join(format!("openpdfreader-pictures-{}.pdf", std::process::id()));
    std::fs::write(&path, document.as_pictures(150.0).unwrap()).unwrap();
    let pictures = PopplerDocument::open(&path);
    let text = PopplerDocument::open(&corpus("text.pdf")).unwrap().as_pictures(150.0).unwrap();
    let pictures = pictures.unwrap();
    for page in 0..3 {
        let (wide, high) = pictures.page_size(page).unwrap();
        let (width, height) = document.page_size(page).unwrap();
        assert!((wide - width).abs() < 0.1 && (high - height).abs() < 0.1, "{page}");
    }
    assert_eq!(pictures.page_count(), 3);
    std::fs::write(&path, text).unwrap();
    let pictures = PopplerDocument::open(&path);
    std::fs::remove_file(&path).unwrap();
    let pictures = pictures.unwrap();
    assert!(pictures.is_image_only(0).unwrap());
    let page = pictures.render_page(0, 1.0, pdf_core::Rotation::R0).unwrap();
    assert!(page.pixels.chunks(4).any(|pixel| pixel[0] < 128), "the text is still seen");
}
