//! The signature library: scanned signature *pictures* the user keeps to
//! place on pages. Nothing here is cryptographic — a stamp proves nothing
//! about who signed (digital signatures live in `pdf-render`).
//!
//! The library is a directory of PNG files, `<config>/openpdfreader/
//! signature-stamps/<name>.png`; the directory itself is the list, so there
//! is no index to fall out of step. Pictures are copied in, so the original
//! may be moved or deleted. Writes are atomic (temp + rename) and, on unix,
//! private to the user: a scanned signature is worth protecting.

use std::fs;
use std::io::{self, Cursor, Write};
use std::path::{Path, PathBuf};

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};

use crate::error::AppError;

const EXTENSION: &str = "png";
/// Not a `.png`, so an interrupted write is never listed as a stamp.
const TEMP_NAME: &str = ".adding.tmp";
/// Longest stamp name, in characters: 4 bytes each still fits, with a
/// " (2).png" suffix, in the 255 bytes file systems allow.
const MAX_NAME_CHARS: usize = 60;

/// One picture of the library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignatureStamp {
    /// Unique in the library (it is the file name without its extension).
    pub name: String,
    pub path: PathBuf,
}

/// The stamps on disk, sorted by name.
#[derive(Default)]
pub struct SignatureStamps {
    stamps: Vec<SignatureStamp>,
    /// `None` (no resolvable config dir, or tests): an empty library that
    /// cannot be added to.
    directory: Option<PathBuf>,
}

impl SignatureStamps {
    /// Loads from the platform config dir.
    pub fn load_default() -> Self {
        match dirs::config_dir() {
            Some(config) => Self::load_from(config.join("openpdfreader").join("signature-stamps")),
            None => Self::default(),
        }
    }

    /// Lists the stamps in `directory`; a missing one is an empty library.
    pub fn load_from(directory: PathBuf) -> Self {
        let mut library = Self {
            stamps: Vec::new(),
            directory: Some(directory),
        };
        library.reload();
        library
    }

    /// Lists the directory again (files may come and go behind the app).
    pub fn reload(&mut self) {
        self.stamps.clear();
        let Some(Ok(entries)) = self.directory.as_ref().map(fs::read_dir) else {
            return;
        };
        for path in entries.flatten().map(|entry| entry.path()) {
            let is_png = path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case(EXTENSION));
            if let (true, true, Some(stem)) = (is_png, path.is_file(), path.file_stem()) {
                self.stamps.push(SignatureStamp {
                    name: stem.to_string_lossy().into_owned(),
                    path: path.clone(),
                });
            }
        }
        self.stamps
            .sort_by_cached_key(|stamp| (stamp.name.to_lowercase(), stamp.name.clone()));
    }

    pub fn stamps(&self) -> &[SignatureStamp] {
        &self.stamps
    }

    /// Copies the PNG or JPEG at `source` into the library, named after the
    /// file (numbered when that name is taken). Returns the stamp's name.
    pub fn add(&mut self, source: &Path) -> Result<String, AppError> {
        let failed = |reason: String| AppError::SignatureStamp { reason };
        let directory = self
            .directory
            .clone()
            .ok_or_else(|| failed("there is no configuration folder".to_owned()))?;
        let picture = load_picture(source)
            .map_err(|error| failed(format!("{}: {error}", source.display())))?;
        let mut png = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(picture.to_rgba8())
            .write_to(&mut png, ImageFormat::Png)
            .map_err(|error| failed(error.to_string()))?;

        let write = || -> io::Result<String> {
            create_private_directory(&directory)?;
            let name = unused_name(&directory, &stamp_name(source));
            let temp = directory.join(TEMP_NAME);
            write_private_file(&temp, png.get_ref())
                .and_then(|()| fs::rename(&temp, directory.join(file_name(&name))))
                .inspect_err(|_| {
                    let _ = fs::remove_file(&temp);
                })?;
            Ok(name)
        };
        let name = write().map_err(|error| failed(error.to_string()))?;
        self.reload();
        Ok(name)
    }

    /// Renames the stamp called `name`. A name that is empty, unusable as a
    /// file name or already taken is refused, never adjusted behind the
    /// user's back. Returns the name it ends up with (trimmed).
    pub fn rename(&mut self, name: &str, new_name: &str) -> Result<String, AppError> {
        let failed = |reason: String| AppError::SignatureStamp { reason };
        let new_name = new_name.trim();
        if new_name == name {
            return Ok(name.to_owned());
        }
        if let Some(problem) = name_problem(new_name) {
            return Err(failed(problem.to_owned()));
        }
        let Some(stamp) = self.stamps.iter().find(|stamp| stamp.name == name) else {
            return Err(failed(format!("“{name}” is no longer in the library")));
        };
        let target = stamp.path.with_file_name(file_name(new_name));
        // Changing only the case finds the file itself on file systems that
        // ignore case; that is not a clash.
        let same_but_case = new_name.to_lowercase() == name.to_lowercase();
        if self.stamps.iter().any(|other| other.name == new_name)
            || (target.exists() && !same_but_case)
        {
            return Err(failed(format!("there is already one called “{new_name}”")));
        }
        fs::rename(&stamp.path, target).map_err(|error| failed(error.to_string()))?;
        self.reload();
        Ok(new_name.to_owned())
    }

    /// Deletes the stamp called `name` from the library. An unknown name is
    /// ignored, and so is a file that is already gone.
    pub fn remove(&mut self, name: &str) -> Result<(), AppError> {
        let Some(stamp) = self.stamps.iter().find(|stamp| stamp.name == name) else {
            return Ok(());
        };
        match fs::remove_file(&stamp.path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(AppError::SignatureStamp {
                    reason: error.to_string(),
                });
            }
            _ => {}
        }
        self.reload();
        Ok(())
    }
}

/// Decodes a picture the right way up: phones store a photo sideways plus
/// an orientation tag, which a plain decode ignores.
pub fn load_picture(path: &Path) -> image::ImageResult<DynamicImage> {
    let mut decoder = ImageReader::open(path)?.with_guessed_format()?.into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut picture = DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);
    Ok(picture)
}

/// Whether any pixel lets the page show through. An opaque scan covers
/// whatever it is placed on with its own paper.
pub fn has_transparency(picture: &DynamicImage) -> bool {
    picture.color().has_alpha() && picture.to_rgba8().pixels().any(|pixel| pixel[3] < u8::MAX)
}

/// Why `name` cannot name a stamp, if it cannot. The characters are the ones
/// some platform forbids in file names, so a library can be copied around.
fn name_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        Some("the name is empty")
    } else if name.starts_with('.') {
        Some("the name cannot start with a dot")
    } else if name.contains(|c: char| c.is_control() || r#"/\:*?"<>|"#.contains(c)) {
        Some(r#"the name cannot contain / \ : * ? " < > |"#)
    } else if name.chars().count() > MAX_NAME_CHARS {
        Some("the name is too long")
    } else {
        None
    }
}

/// A usable stamp name from the picked file's name.
fn stamp_name(source: &Path) -> String {
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    // A leading dot would make a hidden file.
    let name: String = stem.trim_start_matches('.').chars().take(MAX_NAME_CHARS).collect();
    match name.trim() {
        "" => "signature".to_owned(),
        name => name.to_owned(),
    }
}

fn file_name(name: &str) -> String {
    format!("{name}.{EXTENSION}")
}

/// `name`, or `name (2)`, `name (3)`… — never one already on disk.
fn unused_name(directory: &Path, name: &str) -> String {
    let mut candidate = name.to_owned();
    let mut number = 2;
    while directory.join(file_name(&candidate)).exists() {
        candidate = format!("{name} ({number})");
        number += 1;
    }
    candidate
}

fn create_private_directory(directory: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(directory)
}

fn write_private_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(contents)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    /// An empty scratch directory with a `library` path inside (not created).
    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("openpdfreader-stamps-test-{name}"));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    /// A 3x1 signature: ink, half-transparent ink, nothing.
    fn signature() -> RgbaImage {
        RgbaImage::from_fn(3, 1, |x, _| Rgba([10, 20, 90, [255, 128, 0][x as usize]]))
    }

    fn names(library: &SignatureStamps) -> Vec<&str> {
        library.stamps().iter().map(|stamp| stamp.name.as_str()).collect()
    }

    #[test]
    fn a_stamp_keeps_its_pixels_and_outlives_its_original() {
        let root = scratch("round-trip");
        let source = root.join("Mi firma.png");
        signature().save(&source).unwrap();

        let mut library = SignatureStamps::load_from(root.join("library"));
        assert!(library.stamps().is_empty(), "first run");
        assert_eq!(library.add(&source).unwrap(), "Mi firma");
        fs::remove_file(source).unwrap();

        let reloaded = SignatureStamps::load_from(root.join("library"));
        assert_eq!(names(&reloaded), ["Mi firma"]);
        let picture = load_picture(&reloaded.stamps()[0].path).unwrap();
        assert_eq!(picture.to_rgba8(), signature());
        assert!(has_transparency(&picture));
        assert!(!root.join("library").join(TEMP_NAME).exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_taken_name_is_numbered_never_overwritten() {
        let root = scratch("names");
        let source = root.join("firma.png");
        signature().save(&source).unwrap();

        let mut library = SignatureStamps::load_from(root.join("library"));
        for expected in ["firma", "firma (2)", "firma (3)"] {
            assert_eq!(library.add(&source).unwrap(), expected);
        }
        library.remove("firma (2)").unwrap();
        assert_eq!(names(&library), ["firma", "firma (3)"]);
        // Unknown names (or paths posing as one) delete nothing.
        library.remove("../firma").unwrap();
        assert!(source.exists());
        assert_eq!(library.stamps().len(), 2);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn renaming_moves_the_picture_and_never_replaces_another() {
        let root = scratch("rename");
        let source = root.join("firma.png");
        signature().save(&source).unwrap();
        let mut library = SignatureStamps::load_from(root.join("library"));
        library.add(&source).unwrap();
        library.add(&source).unwrap();

        assert_eq!(library.rename("firma", "  Iniciales ñ ").unwrap(), "Iniciales ñ");
        assert_eq!(names(&library), ["firma (2)", "Iniciales ñ"]);
        let picture = load_picture(&library.stamps()[1].path).unwrap();
        assert_eq!(picture.to_rgba8(), signature());
        // Only the case changes; the same name again is not an error.
        assert_eq!(library.rename("Iniciales ñ", "iniciales Ñ").unwrap(), "iniciales Ñ");
        assert_eq!(library.rename("iniciales Ñ", "iniciales Ñ").unwrap(), "iniciales Ñ");

        for refused in ["firma (2)", "", "  ", "../fuera", "a\\b", ".oculta", "a\nb", &"x".repeat(61)] {
            assert!(library.rename("iniciales Ñ", refused).is_err(), "{refused:?}");
        }
        assert!(library.rename("desconocida", "otra").is_err());
        assert_eq!(names(&library), ["firma (2)", "iniciales Ñ"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_jpeg_scan_is_stored_as_an_opaque_png() {
        let root = scratch("jpeg");
        let source = root.join("scan.jpg");
        image::RgbImage::from_pixel(8, 4, image::Rgb([255, 255, 255])).save(&source).unwrap();

        let mut library = SignatureStamps::load_from(root.join("library"));
        library.add(&source).unwrap();
        let path = &library.stamps()[0].path;
        assert_eq!(ImageFormat::from_path(path).unwrap(), ImageFormat::Png);
        let picture = load_picture(path).unwrap();
        assert_eq!((picture.width(), picture.height()), (8, 4));
        assert!(!has_transparency(&picture));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_file_that_is_not_a_picture_leaves_the_library_alone() {
        let root = scratch("invalid");
        let source = root.join("firma.png");
        fs::write(&source, "not a picture").unwrap();

        let mut library = SignatureStamps::load_from(root.join("library"));
        assert!(library.add(&source).is_err());
        assert!(library.stamps().is_empty());
        assert!(!root.join("library").exists());
        // Without a config dir there is nowhere to add to.
        assert!(SignatureStamps::default().add(&source).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn names_are_usable_file_names() {
        assert_eq!(stamp_name(Path::new("/x/.hidden.png")), "hidden");
        assert_eq!(stamp_name(Path::new("/x/ .png")), "signature");
        let long = format!("/x/{}.png", "ñ".repeat(100));
        assert_eq!(stamp_name(Path::new(&long)).chars().count(), MAX_NAME_CHARS);
    }

    #[cfg(unix)]
    #[test]
    fn stamps_are_private_to_the_user() {
        use std::os::unix::fs::PermissionsExt;
        let root = scratch("private");
        let source = root.join("firma.png");
        signature().save(&source).unwrap();
        let mut library = SignatureStamps::load_from(root.join("library"));
        library.add(&source).unwrap();

        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o077;
        assert_eq!(mode(&root.join("library")), 0);
        assert_eq!(mode(&library.stamps()[0].path), 0);
        fs::remove_dir_all(root).unwrap();
    }
}
