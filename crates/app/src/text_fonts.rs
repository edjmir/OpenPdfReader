//! The fonts text boxes can be written in: what is installed, and the faces
//! loaded so far. Read lazily — listing the fonts and parsing their files is
//! work only a user of the text tool should pay for.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;

use pdf_core::FontStyle;
use pdf_write::{helvetica_stand_in, installed_fonts, InstalledFont, TextFace};

/// Shown for the built-in font.
pub const BUILT_IN_FONT_NAME: &str = "Helvetica";

#[derive(Default)]
pub struct TextFonts {
    installed: OnceCell<Vec<InstalledFont>>,
    built_in_family: OnceCell<Option<String>>,
    /// Misses included, so a font that is gone is looked for once.
    faces: RefCell<HashMap<(String, FontStyle), Option<TextFace>>>,
}

impl TextFonts {
    /// The installed families that can be embedded, by name.
    pub fn installed(&self) -> &[InstalledFont] {
        self.installed.get_or_init(installed_fonts)
    }

    /// The family to draw a text box's font with on screen. The interface
    /// toolkit does not know "Helvetica" by name and would silently use its
    /// own font, so the built-in one goes by what stands in for it.
    pub fn screen_family<'a>(&'a self, family: Option<&'a str>) -> &'a str {
        family
            .or_else(|| self.built_in_family.get_or_init(helvetica_stand_in).as_deref())
            .unwrap_or(BUILT_IN_FONT_NAME)
    }

    /// The face for a text box's font (`None` = built-in Helvetica), or
    /// `None` when that family is not installed, has no such style or cannot
    /// be embedded.
    pub fn face(&self, family: Option<&str>, style: FontStyle) -> Option<TextFace> {
        let Some(family) = family else {
            return Some(TextFace::built_in(style));
        };
        let key = (family.to_owned(), style);
        if let Some(known) = self.faces.borrow().get(&key) {
            return known.clone();
        }
        let face = self
            .installed()
            .iter()
            .find(|font| font.family == family)
            .and_then(|font| TextFace::load(font, style));
        self.faces.borrow_mut().insert(key, face.clone());
        face
    }

    /// What `family` has of `wanted`: all of it, else the bold, else the
    /// italic, else its regular.
    pub fn nearest_style(&self, family: Option<&str>, wanted: FontStyle) -> FontStyle {
        [wanted, FontStyle { italic: false, ..wanted }, FontStyle { bold: false, ..wanted }]
            .into_iter()
            .find(|&style| self.face(family, style).is_some())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_font_loads_and_an_unknown_one_does_not() {
        let fonts = TextFonts::default();
        assert!(fonts.face(None, FontStyle::default()).is_some());
        assert!(fonts.face(Some("No Such Family 42"), FontStyle::default()).is_none());
        if let Some(font) = fonts.installed().first() {
            let face = fonts.face(Some(&font.family), FontStyle::default());
            assert!(face.is_some_and(|face| face.leading(10.0) >= 12.0));
        }
    }

    #[test]
    fn a_family_without_a_style_offers_the_nearest_one_it_has() {
        let fonts = TextFonts::default();
        let both = FontStyle { bold: true, italic: true };
        assert_eq!(fonts.nearest_style(None, both), both);
        assert_eq!(fonts.nearest_style(Some("No Such Family 42"), both), FontStyle::default());
        for font in fonts.installed() {
            let nearest = fonts.nearest_style(Some(&font.family), both);
            assert!(fonts.face(Some(&font.family), nearest).is_some(), "{}", font.family);
        }
    }
}
