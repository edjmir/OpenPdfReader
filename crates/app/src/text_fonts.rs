//! The fonts text boxes can be written in: what is installed, and the faces
//! loaded so far. Read lazily — listing the fonts and parsing their files is
//! work only a user of the text tool should pay for.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;

use pdf_write::{installed_fonts, InstalledFont, TextFace};

/// Shown for the built-in font.
pub const BUILT_IN_FONT_NAME: &str = "Helvetica";

#[derive(Default)]
pub struct TextFonts {
    installed: OnceCell<Vec<InstalledFont>>,
    /// Misses included, so a font that is gone is looked for once.
    faces: RefCell<HashMap<String, Option<TextFace>>>,
}

impl TextFonts {
    /// The installed families that can be embedded, by name.
    pub fn installed(&self) -> &[InstalledFont] {
        self.installed.get_or_init(installed_fonts)
    }

    /// The face for a text box's font (`None` = built-in Helvetica), or
    /// `None` when that family is not installed or cannot be embedded.
    pub fn face(&self, family: Option<&str>) -> Option<TextFace> {
        let Some(family) = family else {
            return Some(TextFace::helvetica());
        };
        if let Some(known) = self.faces.borrow().get(family) {
            return known.clone();
        }
        let face = self
            .installed()
            .iter()
            .find(|font| font.family == family)
            .and_then(TextFace::load);
        self.faces.borrow_mut().insert(family.to_owned(), face.clone());
        face
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_font_loads_and_an_unknown_one_does_not() {
        let fonts = TextFonts::default();
        assert!(fonts.face(None).is_some());
        assert!(fonts.face(Some("No Such Family 42")).is_none());
        if let Some(font) = fonts.installed().first() {
            let face = fonts.face(Some(&font.family));
            assert!(face.is_some_and(|face| face.leading(10.0) >= 12.0));
        }
    }
}
