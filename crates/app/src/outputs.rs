//! Everything that leaves the program: the saved, protected, extracted and
//! merged copies, the printed pages and the exported pictures.
//!
//! All of them show the document as it is on screen, changes not saved yet
//! included, so all of them start from the same [`Output`]. It is the only
//! place that lists the changes: an output that listed its own would, sooner
//! or later, lack one.

use std::path::{Path, PathBuf};

use pdf_core::{Allowed, PdfDocument, RenderedPage, Rotation};
use pdf_render::PopplerDocument;
use pdf_write::{Edits, Encryption, Keep, Purpose, Scratch};

use crate::app::{allowed_in, AppState};
use crate::error::AppError;
use crate::export::export_scale;
use crate::restrictions::Need;

/// The open document and its pending changes, taken at one moment.
#[derive(Clone)]
pub struct Output {
    pub source: PathBuf,
    pub edits: Edits,
    /// Whether the file on disk is not what is on screen.
    changed: bool,
    /// How much of the protection of the document its saved copy must have.
    pub keep: Keep,
    /// What the document allows.
    pub allowed: Allowed,
    /// The limits of other documents count too.
    respectful: bool,
}

impl Output {
    /// `None` without a document.
    pub fn of(state: &AppState) -> Option<Self> {
        let document = state.document()?;
        // Every field by name, with no defaults: a new kind of change does not
        // compile until it is here.
        let edits = Edits {
            markups: state.pending_markups().to_vec(),
            free_texts: state.pending_free_texts().to_vec(),
            stamps: state.pending_stamps().to_vec(),
            deleted_annotations: state.pending_deleted_annotations().to_vec(),
            rotations: state.page_rotations_edit(),
            page_order: if state.pages_edited() { state.page_order().to_vec() } else { Vec::new() },
            merge_with: Vec::new(),
            ocr_text: state.pending_ocr_text().to_vec(),
            source_password: document.password().map(str::to_owned),
            form_values: state.pending_form_values(),
            text_edits: state.pending_text_edits(),
            image_edits: state.image_edits().to_vec(),
            purpose: Purpose::Document,
        };
        Some(Self {
            source: document.path().to_path_buf(),
            edits,
            changed: state.has_unsaved_edits(),
            keep: Keep::Everything,
            allowed: state.allowed(),
            respectful: state.respects_restrictions(),
        })
    }

    /// Only these pages (as numbered in the file), in this order, for a file of
    /// their own. What was changed on the others is left out with them, and what
    /// is of the document and not of its pages too.
    pub fn only(mut self, pages: Vec<usize>) -> Self {
        let edits = &mut self.edits;
        edits.markups.retain(|markup| pages.contains(&markup.page));
        edits.free_texts.retain(|free_text| pages.contains(&free_text.page));
        edits.stamps.retain(|stamp| pages.contains(&stamp.page));
        edits.rotations.retain(|rotation| pages.contains(&rotation.page));
        edits.ocr_text.retain(|layer| pages.contains(&layer.page));
        edits.text_edits.retain(|edit| pages.contains(&edit.page));
        edits.page_order = pages;
        edits.purpose = Purpose::NewFile;
        self
    }

    /// With these documents after it.
    pub fn followed_by(mut self, files: Vec<PathBuf>) -> Self {
        self.edits.merge_with = files;
        self
    }

    pub fn require(&self, need: Need) -> Result<(), AppError> {
        if need.met_by(&self.allowed) { Ok(()) } else { Err(AppError::NotAllowed(need)) }
    }

    /// Whether `files` may be taken into another one, where they would have no
    /// limits. (Those that need a password can't be, and that is said later.)
    pub fn may_be_followed_by(&self, files: &[PathBuf]) -> Result<(), AppError> {
        if !self.respectful {
            return Ok(());
        }
        let limited = |file: &&PathBuf| allowed_in(file).is_some_and(|allowed| !Need::Everything.met_by(&allowed));
        files.iter().find(limited).map_or(Ok(()), |path| Err(AppError::NotAllowedIn { path: path.clone() }))
    }

    /// The document with its changes, protected as it was.
    pub fn save(&self, target: &Path) -> Result<(), AppError> {
        if self.keep == Keep::Nothing {
            self.require(Need::Everything)?;
        }
        Ok(pdf_write::save_keeping_protection(&self.source, target, &self.edits, self.keep)?)
    }

    /// As [`Self::save`], without the protection of the document: the parts of
    /// it that are taken elsewhere have none. The user is told before.
    pub fn save_open(&self, target: &Path) -> Result<(), AppError> {
        self.require(Need::Everything)?;
        self.may_be_followed_by(&self.edits.merge_with)?;
        Ok(pdf_write::save_with_edits(&self.source, target, &self.edits)?)
    }

    /// The same in a copy that is only to be drawn or printed.
    pub fn scratch(&self) -> Result<Scratch, AppError> {
        let edits = Edits { purpose: Purpose::Paper, ..self.edits.clone() };
        Ok(pdf_write::scratch_with_edits(&self.source, &edits)?)
    }

    /// "Save As…": with nothing changed, the very same file.
    pub fn save_copy(&self, target: &Path) -> Result<(), AppError> {
        if self.changed {
            return self.save(target);
        }
        if self.refuse_source(target).is_err() {
            return Ok(());
        }
        Ok(pdf_write::copy_exactly(&self.source, target)?)
    }

    /// As [`Self::save`], for a file that is not to replace the open document.
    pub fn save_apart(&self, target: &Path) -> Result<(), AppError> {
        self.refuse_source(target)?;
        self.save(target)
    }

    /// As [`Self::save_open`], for a file that is not to replace the open document.
    pub fn save_open_apart(&self, target: &Path) -> Result<(), AppError> {
        self.refuse_source(target)?;
        self.save_open(target)
    }

    pub fn save_protected(&self, target: &Path, encryption: &Encryption) -> Result<(), AppError> {
        self.require(Need::Everything)?;
        self.refuse_source(target)?;
        Ok(pdf_write::save_encrypted(&self.source, target, &self.edits, encryption)?)
    }

    fn refuse_source(&self, target: &Path) -> Result<(), AppError> {
        // A target that does not exist yet has no canonical path.
        match (self.source.canonicalize(), target.canonicalize()) {
            (Ok(source), Ok(target)) if source == target => Err(AppError::SameFile { path: target }),
            _ => Ok(()),
        }
    }

    /// The picture of `page` (as numbered in the file), to export it. It is
    /// drawn from a copy with the changes, so it is what the saved file shows.
    pub fn picture(self, page: usize) -> Result<RenderedPage, AppError> {
        self.require(Need::Copy)?;
        if !self.changed {
            let document = match &self.edits.source_password {
                Some(password) => PopplerDocument::open_with_password(&self.source, password)?,
                None => PopplerDocument::open(&self.source)?,
            };
            return Ok(document.render_page(page, export_scale(), Rotation::R0)?);
        }
        let copy = self.only(vec![page]).scratch()?;
        Ok(PopplerDocument::open(copy.path())?.render_page(0, export_scale(), Rotation::R0)?)
    }
}

/// Removes what versions before this one left in the folder of temporary files
/// when they did not end well: copies of documents, some without the password of
/// the original. Those of another window that is open are left alone.
pub fn clear_leftovers(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(process) = name.to_str().and_then(owner_of_leftover) else { continue };
        if is_ours(&entry) && !is_running(process) {
            let path = entry.path();
            let removed = if path.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
            if let Err(error) = removed {
                eprintln!("could not remove {}: {error}", path.display());
            }
        }
    }
}

/// The number of the process that made the file or folder called `name`, if it
/// is one of the copies.
fn owner_of_leftover(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("openpdfreader-")?;
    if let Some(rest) = rest.strip_prefix("signatures-") {
        return rest.split_once(".pdf")?.0.parse().ok();
    }
    let rest = ["text-", "export-", "print-", "copy-"].into_iter().find_map(|purpose| rest.strip_prefix(purpose))?;
    let (process, number) = rest.split_once('-')?;
    number.parse::<u64>().ok()?;
    process.parse().ok()
}

/// Anybody can write in the folder of temporary files.
#[cfg(target_os = "linux")]
fn is_ours(entry: &std::fs::DirEntry) -> bool {
    use std::os::unix::fs::MetadataExt;
    // (Of a link, this is about the link itself.)
    let (Ok(there), Ok(here)) = (entry.metadata(), std::fs::metadata("/proc/self")) else { return false };
    there.uid() == here.uid() && !there.is_symlink()
}

#[cfg(target_os = "linux")]
fn is_running(process: u32) -> bool {
    Path::new("/proc").join(process.to_string()).exists()
}

/// Elsewhere there is no way to tell without `unsafe`: nothing is removed.
#[cfg(not(target_os = "linux"))]
fn is_ours(_entry: &std::fs::DirEntry) -> bool {
    false
}

#[cfg(not(target_os = "linux"))]
fn is_running(_process: u32) -> bool {
    true
}

/// A folder for the files of a test. It goes away with this value.
#[cfg(test)]
pub struct PrivateFolder(PathBuf);

#[cfg(test)]
impl PrivateFolder {
    pub fn new(purpose: &str) -> Result<Self, AppError> {
        static NUMBER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let number = NUMBER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir()
            .join(format!("openpdfreader-{purpose}-{}-{number}", std::process::id()));
        std::fs::create_dir(&path).map_err(|source| AppError::Io { path: path.clone(), source })?;
        Ok(Self(path))
    }

    pub fn file(&self) -> PathBuf {
        self.0.join("copy.pdf")
    }
}

#[cfg(test)]
impl Drop for PrivateFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::Read;
    use std::sync::Arc;

    use pdf_core::{
        AnnotationKind, FormFieldKind, FormValue, FreeText, ImageEdit, MarkupKind, OcrWord,
        PageRect, PageText, Stamp, StampPicture, TextLook, TextRun,
    };
    use pdf_write::{Change, Permissions, WriteError};

    use crate::app::Document;
    use pdf_core::TextEdit;

    /// The pages of the document of these tests, as numbered in its file.
    const FORM: usize = 0;
    const TEXT: usize = 1;
    const MOVED: usize = 2;
    const IMAGES: usize = 3;
    const SCAN: usize = 5;
    const DELETED: usize = 7;
    /// As they are once changed.
    const ORDER: [usize; 7] = [MOVED, FORM, TEXT, IMAGES, 4, SCAN, 6];

    const NEW_IMAGE: [u8; 3] = [10, 200, 30];

    fn corpus(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus").join(name)
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> PageRect {
        PageRect { x, y, width, height }
    }

    /// A document with a form, text, images and a scan, open with one change of
    /// each kind that is not saved.
    fn with_every_change(folder: &PrivateFolder) -> AppState {
        let source = folder.0.join("document.pdf");
        let old_mark = pdf_core::Markup {
            page: 0,
            rects: vec![rect(20.0, 60.0, 60.0, 12.0)],
            kind: MarkupKind::Underline,
            color: pdf_core::Rgb::new(200, 0, 0),
        };
        let marked = folder.0.join("marked.pdf");
        let edits = Edits { markups: vec![old_mark], ..Edits::default() };
        pdf_write::save_with_edits(&corpus("text.pdf"), &marked, &edits).unwrap();
        let parts = Edits {
            merge_with: vec![marked, corpus("images.pdf"), corpus("scan.pdf")],
            ..Edits::default()
        };
        pdf_write::save_with_edits(&corpus("form.pdf"), &source, &parts).unwrap();

        let mut state = AppState::default();
        state.set_document(Document::open(&source).unwrap());
        state.set_form_fields(pdf_write::list_fields(&source, None).unwrap());
        state.set_images(pdf_write::list_images(&source, None).unwrap());
        state.set_annotations(pdf_write::list_annotations(&source, None).unwrap());
        assert!(!state.has_unsaved_edits());

        // An annotation of the file, deleted.
        assert!(state.select_annotation_at(TEXT, (40.0, 66.0)));
        assert!(state.delete_selected_annotation());
        // A form, its text and its boxes.
        state.set_form_value("fullname", FormValue::Text("Año nuevo".to_owned()));
        state.set_form_value("subscribe", FormValue::Checkbox(true));
        state.set_form_value("gender", FormValue::Radio("F".to_owned()));
        // Text of the page.
        let place = state.document().unwrap().find_text(TEXT, "world", Default::default()).unwrap();
        state.add_text_edit(TextEdit {
            page: TEXT,
            original: "Hello world".to_owned(),
            replacement: "Hello earth".to_owned(),
            anchor: crate::app::rect_union(&place),
            ..TextEdit::default()
        }, None);
        // The three marks, a text box and a stamp.
        for kind in [MarkupKind::Highlight, MarkupKind::Underline, MarkupKind::StrikeOut] {
            state.update_selection(MOVED, (0.0, 0.0), (200.0, 100.0)).unwrap();
            assert!(state.mark_current_selection(kind));
        }
        let text = "nota".to_owned();
        state.add_free_text(FreeText {
            page: TEXT,
            rect: rect(110.0, 60.0, 60.0, 20.0),
            runs: vec![TextRun { len: text.len(), look: TextLook::default() }],
            text,
            font_size: 12.0,
            rotation: Rotation::R0,
        });
        state.add_stamp(Stamp {
            page: IMAGES,
            rect: rect(150.0, 70.0, 20.0, 20.0),
            picture: Arc::new(StampPicture { width: 1, height: 1, pixels: vec![0, 0, 250, 255] }),
            rotation: Rotation::R0,
        });
        // Another image.
        let new_image = folder.0.join("new.png");
        image::RgbImage::from_pixel(8, 2, image::Rgb(NEW_IMAGE)).save(&new_image).unwrap();
        let id = pdf_write::list_images(&source, None)
            .unwrap()
            .iter()
            .find(|image| image.page == IMAGES && image.pages_used == 1)
            .unwrap()
            .id;
        state.add_image_edit(ImageEdit { id, replacement: new_image });
        // The text of a scan.
        let word = OcrWord { text: "reconocido".to_owned(), rect: rect(20.0, 40.0, 80.0, 12.0) };
        state.add_ocr_text(PageText { page: SCAN, words: vec![word] });
        // The pages: one turned, one deleted, one moved.
        state.rotate_pages(&[TEXT], true);
        assert!(state.delete_page(DELETED));
        state.move_page(MOVED, 0);
        assert_eq!(state.page_order(), ORDER);
        state
    }

    /// `path` has exactly `pages` first, each with everything changed on it, and
    /// then `more`.
    fn assert_changed(path: &Path, password: Option<&str>, pages: &[usize], more: usize) {
        let document = match password {
            Some(password) => Document::open_with_password(path, password).unwrap(),
            None => Document::open(path).unwrap(),
        };
        assert_eq!(document.page_count(), pages.len() + more, "deleted pages");
        let annotations = pdf_write::list_annotations(path, password).unwrap();
        let fields = pdf_write::list_fields(path, password).unwrap();
        let images = pdf_write::list_images(path, password).unwrap();
        for (position, &page) in pages.iter().enumerate() {
            let finds = |text: &str| {
                !document.find_text(position, text, Default::default()).unwrap().is_empty()
            };
            let kinds: Vec<AnnotationKind> = annotations
                .iter()
                .filter(|annotation| annotation.page == position)
                .map(|annotation| annotation.kind)
                .collect();
            match page {
                FORM => {
                    let holds = |wanted: &dyn Fn(&FormFieldKind) -> bool| {
                        fields.iter().any(|field| field.page == position && wanted(&field.kind))
                    };
                    assert!(holds(&|kind| matches!(kind, FormFieldKind::Text { value, .. } if value == "Año nuevo")));
                    assert!(holds(&|kind| matches!(kind, FormFieldKind::Checkbox { checked: true, .. })));
                    assert!(holds(&|kind| matches!(kind, FormFieldKind::Radio { on_state, selected: true } if on_state == "F")));
                }
                TEXT => {
                    assert!(finds("Hello earth") && !finds("Hello world"), "replaced text");
                    assert_eq!(kinds, [AnnotationKind::FreeText], "text box, and the deleted mark");
                    assert_eq!(document.page_size(position).unwrap(), (100.0, 200.0), "turned");
                }
                MOVED => {
                    assert!(finds("world peace"), "page order");
                    let marks = [MarkupKind::Highlight, MarkupKind::Underline, MarkupKind::StrikeOut];
                    assert_eq!(kinds, marks.map(AnnotationKind::Markup));
                }
                IMAGES => {
                    assert_eq!(kinds, [AnnotationKind::Stamp]);
                    let replaced = images.iter().any(|image| {
                        image.page == position
                            && document.extract_image(position, image.rect).is_ok_and(|picture| {
                                picture.pixels.chunks_exact(4).any(|pixel| pixel[..3] == NEW_IMAGE)
                            })
                    });
                    assert!(replaced, "replaced image");
                }
                SCAN => assert!(finds("reconocido"), "recognized text"),
                _ => assert!(kinds.is_empty()),
            }
        }
    }

    fn everything_allowed(password: &str) -> Encryption {
        Encryption {
            user_password: password.to_owned(),
            owner_password: password.to_owned(),
            permissions: Permissions::default(),
        }
    }

    #[test]
    fn leftovers_of_programs_that_ended_are_removed_and_nothing_else() {
        let own = PrivateFolder::new("leftovers").unwrap();
        let folder = own.file().parent().unwrap().to_path_buf();
        // One that is over: its number is not in use yet.
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let (over, here) = (child.id(), std::process::id());
        child.wait().unwrap();
        let stay = [
            format!("openpdfreader-text-{here}-0"),
            format!("openpdfreader-bindings-test-{over}-0"),
            format!("other-text-{over}-0"),
            "openpdfreader-text-notes-1".to_owned(),
        ];
        let go = [format!("openpdfreader-text-{over}-0"), format!("openpdfreader-print-{over}-12")];
        for name in stay.iter().chain(&go) {
            std::fs::create_dir(folder.join(name)).unwrap();
            std::fs::write(folder.join(name).join("copy.pdf"), "x").unwrap();
        }
        let decrypted = folder.join(format!("openpdfreader-signatures-{over}.pdf.openpdfreader.decrypt"));
        std::fs::write(&decrypted, "x").unwrap();
        // A link of another's making is not followed.
        #[cfg(unix)]
        std::os::unix::fs::symlink(folder.join(&stay[2]), folder.join(format!("openpdfreader-text-{over}-7"))).unwrap();

        clear_leftovers(&folder);
        #[cfg(target_os = "linux")]
        assert!(go.iter().all(|name| !folder.join(name).exists()) && !decrypted.exists());
        assert!(stay.iter().all(|name| folder.join(name).join("copy.pdf").exists()));
    }

    #[test]
    fn every_change_is_in_every_output_and_still_pending_afterwards() {
        let folder = PrivateFolder::new("test-outputs").unwrap();
        let state = with_every_change(&folder);
        let source = state.document().unwrap().path().to_path_buf();
        let before = std::fs::read(&source).unwrap();
        let output = || Output::of(&state).unwrap();
        let target = |name: &str| folder.0.join(name);

        // Save As…, and saving before closing.
        let saved = target("saved.pdf");
        output().save(&saved).unwrap();
        assert_changed(&saved, None, &ORDER, 0);

        // Protected, with some limits.
        let protected = target("protected.pdf");
        let encryption = Encryption {
            user_password: "abrir".to_owned(),
            owner_password: "permisos".to_owned(),
            permissions: Permissions { print: false, modify: false, ..Permissions::default() },
        };
        output().save_protected(&protected, &encryption).unwrap();
        assert!(Document::open(&protected).is_err());
        assert!(Document::open_with_password(&protected, "otra").is_err());
        assert_changed(&protected, Some("abrir"), &ORDER, 0);
        let limits = std::process::Command::new("qpdf")
            .args(["--show-encryption", "--password=abrir"])
            .arg(&protected)
            .output()
            .unwrap();
        let limits = String::from_utf8_lossy(&limits.stdout).into_owned();
        for expected in [
            "print low resolution: not allowed",
            "extract for any purpose: allowed",
            "modify other: not allowed",
        ] {
            assert!(limits.contains(expected), "{expected}: {limits}");
        }

        // One page, and several.
        for pages in ORDER.map(|page| vec![page]).into_iter().chain([vec![TEXT, FORM, SCAN]]) {
            let extracted = target("extracted.pdf");
            output().only(pages.clone()).save_apart(&extracted).unwrap();
            assert_changed(&extracted, None, &pages, 0);
        }

        // Followed by another document.
        let merged = target("merged.pdf");
        output().followed_by(vec![corpus("three-pages.pdf")]).save(&merged).unwrap();
        assert_changed(&merged, None, &ORDER, 3);

        // The pictures are those of the saved copy, which has been checked.
        let (original, saved) = (Document::open(&source).unwrap(), Document::open(&saved).unwrap());
        for (position, page) in ORDER.into_iter().enumerate() {
            let picture = output().picture(page).unwrap();
            let expected = saved.render_page(position, export_scale(), Rotation::R0).unwrap();
            assert_eq!((picture.width, picture.height), (expected.width, expected.height));
            assert!(picture.pixels == expected.pixels, "page {page}");
            let old = original.render_page(page, export_scale(), Rotation::R0).unwrap();
            let visibly_changed = [FORM, TEXT, MOVED, IMAGES].contains(&page);
            assert_eq!(picture.pixels != old.pixels, visibly_changed, "page {page}");
        }

        assert!(state.has_unsaved_edits());
        assert_eq!(std::fs::read(&source).unwrap(), before);
    }

    /// What the printer gets looks like the saved copy, which has been
    /// checked, and leaves nothing for the system's filters to put together.
    #[test]
    fn what_is_printed_is_what_is_saved() {
        let _spool = crate::print::tests::temp_dir_guard();
        let folder = PrivateFolder::new("test-printed").unwrap();
        let state = with_every_change(&folder);
        let output = Output::of(&state).unwrap();
        let saved = folder.0.join("saved.pdf");
        output.save(&saved).unwrap();
        let saved = Document::open(&saved).unwrap();
        for pages in [ORDER.to_vec(), vec![IMAGES, FORM]] {
            let mut bytes = Vec::new();
            crate::print::spool(&output.clone().only(pages.clone())).unwrap().read_to_end(&mut bytes).unwrap();
            let printed = folder.0.join("printed.pdf");
            std::fs::write(&printed, bytes).unwrap();
            assert!(pdf_write::list_annotations(&printed, None).unwrap().is_empty());
            assert!(pdf_write::list_fields(&printed, None).unwrap().is_empty());
            let printed = Document::open(&printed).unwrap();
            assert_eq!(printed.page_count(), pages.len());
            for (position, &page) in pages.iter().enumerate() {
                let on_screen = ORDER.iter().position(|&shown| shown == page).unwrap();
                let draw = |document: &Document, position| {
                    let page = document.render_page(position, 2.0, Rotation::R0).unwrap();
                    (page.width, page.height, page.pixels)
                };
                let (shown, paper) = (draw(&saved, on_screen), draw(&printed, position));
                assert_eq!((shown.0, shown.1), (paper.0, paper.1));
                let mut different: Vec<(usize, usize)> = Vec::new();
                for (index, (a, b)) in shown.2.iter().zip(&paper.2).enumerate() {
                    if a.abs_diff(*b) > 60 {
                        let pixel = index / 4;
                        different.push((pixel % shown.0 as usize / 2, pixel / shown.0 as usize / 2));
                    }
                }
                if page == FORM {
                    // The chosen option of this form is not meant for paper.
                    different.retain(|(x, y)| !(49..=63).contains(x) || !(82..=96).contains(y));
                }
                assert!(different.len() < 200, "page {page}: {different:?}");
            }
        }
    }

    #[test]
    fn a_change_that_cannot_be_included_leaves_no_copy() {
        let _spool = crate::print::tests::temp_dir_guard();
        let folder = PrivateFolder::new("test-left-out").unwrap();
        let state = with_every_change(&folder);
        std::fs::remove_file(folder.0.join("new.png")).unwrap();
        let target = folder.0.join("copy.pdf");
        let output = Output::of(&state).unwrap();
        for result in [
            output.save(&target),
            output.save_protected(&target, &everything_allowed("a")),
            output.clone().picture(IMAGES).map(|_| ()),
            crate::print::spool(&output).map(|_| ()),
        ] {
            assert!(
                matches!(&result, Err(AppError::Write(WriteError::NotIncluded(Change::Image(path)))) if path.ends_with("new.png")),
                "{result:?}"
            );
        }
        // Neither the copy nor anything on its way to be one.
        let mut left: Vec<_> =
            std::fs::read_dir(&folder.0).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["document.pdf", "marked.pdf"]);
        assert!(state.has_unsaved_edits());
    }

    #[test]
    fn a_copy_does_not_replace_the_open_document() {
        let folder = PrivateFolder::new("test-same").unwrap();
        let state = with_every_change(&folder);
        let output = Output::of(&state).unwrap();
        let before = std::fs::read(&output.source).unwrap();
        for result in [
            output.save_protected(&output.source, &everything_allowed("a")),
            output.save_apart(&output.source),
        ] {
            assert!(matches!(result, Err(AppError::SameFile { .. })), "{result:?}");
        }
        assert_eq!(std::fs::read(&output.source).unwrap(), before);
    }

    #[test]
    fn without_qpdf_nothing_comes_out_that_lacks_a_change() {
        let _spool = crate::print::tests::temp_dir_guard();
        const HERE: &str = "OPENPDFREADER_TEST_WITHOUT_QPDF";
        if std::env::var_os(HERE).is_none() {
            // Which programs there are is a matter of the whole process.
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "outputs::tests::without_qpdf_nothing_comes_out_that_lacks_a_change", "--nocapture"])
                .env(HERE, "1")
                .env("PATH", "/nonexistent")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success() && said.contains("1 passed"), "{said}");
            return;
        }
        let folder = PrivateFolder::new("no-qpdf-test").unwrap();
        let mut state = AppState::default();
        state.set_document(Document::open(&corpus("text.pdf")).unwrap());
        state.rotate_pages(&[0], true);
        // Nothing here needs it.
        assert!(crate::print::spool(&Output::of(&state).unwrap()).is_ok());
        state.set_document(Document::open(&corpus("form.pdf")).unwrap());
        state.set_form_value("subscribe", FormValue::Checkbox(true));
        let output = Output::of(&state).unwrap();
        let missing = |result: Result<(), AppError>| {
            assert!(matches!(result, Err(AppError::Write(WriteError::NoQpdf))), "{result:?}");
        };
        missing(crate::print::spool(&output).map(|_| ()));
        let target = folder.file();
        let encryption = Encryption {
            user_password: "a".into(),
            owner_password: "b".into(),
            permissions: Permissions::default(),
        };
        missing(output.save_protected(&target, &encryption));
        assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 0);
    }

    #[test]
    fn attachments_stay_in_the_document_and_out_of_new_files() {
        let folder = PrivateFolder::new("attachments").unwrap();
        let (source, attached) = (folder.0.join("document.pdf"), folder.0.join("attached.txt"));
        std::fs::write(&attached, "attached").unwrap();
        let done = std::process::Command::new("qpdf")
            .arg(corpus("three-pages.pdf"))
            .args(["--add-attachment".as_ref(), attached.as_os_str(), "--".as_ref(), source.as_os_str()])
            .status()
            .unwrap();
        assert!(done.success());
        let has = |path: &Path| Document::open(path).unwrap().has_attachments();

        let mut state = AppState::default();
        state.set_document(Document::open(&source).unwrap());
        assert!(has(&source) && !state.keeps_attachments());
        assert!(state.delete_page(1));
        assert!(state.keeps_attachments(), "it has to be said");
        let output = Output::of(&state).unwrap();
        output.save(&folder.file()).unwrap();
        assert!(has(&folder.file()));
        assert!(!has(output.scratch().unwrap().path()));
        output.only(vec![0]).save_open(&folder.file()).unwrap();
        assert!(!has(&folder.file()));
    }
}
