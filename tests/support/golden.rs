//! Pages drawn and compared with a reference image, in `tests/golden/`.
//!
//! Shared by the `golden.rs` of pdf-render, which compares, and by its example
//! `update_golden`, which is the only thing that writes reference images. See
//! `docs/REFERENCE_IMAGES.md`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use image::RgbImage;
use pdf_core::{
    FontStyle, FormFill, FormValue, FreeText, Markup, MarkupKind, OcrWord, PageRect, PageText, Rgb, Rotation,
    Stamp, StampPicture, TextLook, TextRun,
};
use pdf_render::PopplerDocument;
use pdf_write::Edits;

/// 100 % on screen.
const SCALE: f64 = 96.0 / 72.0;
/// Says that this process already sees only the fonts of the tests.
const OWN_FONTS: &str = "OPENPDFREADER_OWN_FONTS";

fn tests() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests").canonicalize().expect("the tests are there")
}

/// Where the reference images are.
pub fn references() -> PathBuf {
    tests().join("golden")
}

/// One of the files made for these images.
pub fn page(name: &str) -> PathBuf {
    tests().join("corpus/golden").join(name)
}

/// This same program again with `arguments`, with the fonts of `tests/fonts/`
/// and no others, or `None` if it is already like that. Fontconfig reads its
/// configuration only once, so it can't be changed in a program that runs.
pub fn with_own_fonts(arguments: &[String]) -> Option<Command> {
    if std::env::var_os(OWN_FONTS).is_some() {
        return None;
    }
    let program = std::env::current_exe().expect("the program knows where it is");
    let mut command = Command::new(&program);
    command
        .args(arguments)
        .env(OWN_FONTS, "1")
        .env("FONTCONFIG_FILE", tests().join("fonts/fonts.conf"))
        .env("XDG_CACHE_HOME", program.with_file_name("golden-cache"));
    Some(command)
}

/// What draws the pages. Another version may draw them in another way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Versions {
    pub poppler: String,
    pub cairo: String,
    pub freetype: String,
}

impl Versions {
    /// Those of this computer.
    pub fn here() -> Self {
        Self {
            poppler: poppler::version().map_or_else(|| "unknown".into(), |version| version.to_string()),
            cairo: cairo::version_string().to_owned(),
            freetype: freetype_version().unwrap_or_else(|| "unknown".into()),
        }
    }

    /// Those that the reference images were made with.
    pub fn official() -> Self {
        let path = references().join("versions.txt");
        let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let of = |name: &str| {
            let line = text.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(' '));
            line.unwrap_or_else(|| panic!("{} does not say the version of {name}", path.display())).to_owned()
        };
        Self { poppler: of("poppler"), cairo: of("cairo"), freetype: of("freetype") }
    }

    /// The contents of `versions.txt`.
    pub fn described(&self, system: &str) -> String {
        let Self { poppler, cairo, freetype } = self;
        format!("system {system}\npoppler {poppler}\ncairo {cairo}\nfreetype {freetype}\n")
    }

    /// The folder with the images that only these versions draw in another way.
    pub fn folder(&self) -> PathBuf {
        references().join(format!("poppler-{}_cairo-{}_freetype-{}", self.poppler, self.cairo, self.freetype))
    }
}

impl std::fmt::Display for Versions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Poppler {}, cairo {}, FreeType {}", self.poppler, self.cairo, self.freetype)
    }
}

/// Asked of the library that is loaded, which Poppler and cairo use: nothing of
/// ours links it.
#[cfg(unix)]
fn freetype_version() -> Option<String> {
    use std::ffi::{c_char, c_int, c_void};
    extern "C" {
        fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    type Start = unsafe extern "C" fn(*mut *mut c_void) -> c_int;
    type Version = unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int, *mut c_int);
    type End = unsafe extern "C" fn(*mut c_void) -> c_int;
    // `RTLD_DEFAULT`: wherever it is.
    let anywhere = if cfg!(target_vendor = "apple") { -2_isize as *mut c_void } else { std::ptr::null_mut() };
    // SAFETY: the names are C strings, the types are those of freetype.h, and
    // the library is only used between its start and its end.
    unsafe {
        let start = dlsym(anywhere, c"FT_Init_FreeType".as_ptr());
        let version = dlsym(anywhere, c"FT_Library_Version".as_ptr());
        let end = dlsym(anywhere, c"FT_Done_FreeType".as_ptr());
        if start.is_null() || version.is_null() || end.is_null() {
            return None;
        }
        let start: Start = std::mem::transmute(start);
        let version: Version = std::mem::transmute(version);
        let end: End = std::mem::transmute(end);
        let mut library = std::ptr::null_mut();
        if start(&mut library) != 0 {
            return None;
        }
        let (mut major, mut minor, mut patch) = (0, 0, 0);
        version(library, &mut major, &mut minor, &mut patch);
        end(library);
        Some(format!("{major}.{minor}.{patch}"))
    }
}

#[cfg(not(unix))]
fn freetype_version() -> Option<String> {
    None
}

/// A page that is compared.
pub struct Case {
    pub name: &'static str,
    /// The image it must look like.
    pub reference: &'static str,
    file: PathBuf,
    page: usize,
    view: Rotation,
    edits: Option<Edits>,
}

impl Case {
    fn new(name: &'static str, file: &str) -> Self {
        let file = tests().join("corpus").join(file);
        Self { name, reference: name, file, page: 0, view: Rotation::R0, edits: None }
    }

    fn edited(self, edits: Edits) -> Self {
        Self { edits: Some(edits), ..self }
    }

    pub fn draw(&self) -> RgbImage {
        match &self.edits {
            None => drawn(&self.file, self.page, self.view),
            Some(edits) => drawn_with(&self.file, edits),
        }
    }
}

/// The first page of `file` with `edits`.
pub fn drawn_with(file: &Path, edits: &Edits) -> RgbImage {
    let written = pdf_write::scratch_with_edits(file, edits).expect("the changes can be written");
    drawn(written.path(), 0, Rotation::R0)
}

/// A page as it is on screen at 100 %.
pub fn drawn(file: &Path, page: usize, view: Rotation) -> RgbImage {
    let document = PopplerDocument::open(file).unwrap_or_else(|error| panic!("{}: {error}", file.display()));
    // The call that `render_worker.rs` makes for the pages of the window.
    let mut size = (0, 0);
    let allocate = |width: u32, height: u32| {
        size = (width, height);
        Some(vec![0; width as usize * height as usize * 4])
    };
    let drawn = document.render_into(page, None, SCALE, view, allocate).expect("the page can be drawn");
    let pixels = drawn.chunks_exact(4).flat_map(|pixel| {
        assert_eq!(pixel[3], 255, "the page lets what is behind show through");
        [pixel[0], pixel[1], pixel[2]]
    });
    RgbImage::from_raw(size.0, size.1, pixels.collect()).expect("the picture is complete")
}

/// Every page that is compared.
pub fn cases() -> Vec<Case> {
    let form = vec![
        FormFill { name: "name".into(), value: FormValue::Text("Filled in".into()) },
        FormFill { name: "check".into(), value: FormValue::Checkbox(true) },
    ];
    let words = vec![OcrWord { text: "Invisible".into(), rect: area(20.0, 20.0, 120.0, 30.0) }];
    vec![
        Case::new("fonts", "golden/fonts.pdf"),
        Case::new("embedded_type1", "typeset_pdftex.pdf"),
        Case::new("embedded_truetype", "typeset_libreoffice.pdf"),
        Case::new("embedded_cff", "typeset_xetex.pdf"),
        Case::new("image_wide", "images.pdf"),
        Case { page: 1, ..Case::new("image_shared", "images.pdf") },
        Case::new("turned_page", "golden/turned.pdf"),
        Case { view: Rotation::R90, ..Case::new("turned_view", "text.pdf") },
        Case::new("drawing", "golden/drawing.pdf"),
        Case::new("marks", "text.pdf").edited(marks(HIGHLIGHT)),
        Case::new("text_boxes", "text.pdf").edited(text_boxes()),
        Case::new("stamps", "text.pdf").edited(stamps()),
        Case::new("form", "golden/form.pdf"),
        Case::new("form_filled", "golden/form.pdf").edited(Edits { form_values: form, ..Edits::default() }),
        Case::new("scan", "scan.pdf"),
        // The layer of recognized text must not be seen.
        Case { reference: "scan", ..Case::new("scan_with_ocr", "scan.pdf") }
            .edited(Edits { ocr_text: vec![PageText { page: 0, words }], ..Edits::default() }),
    ]
}

fn area(x: f64, y: f64, width: f64, height: f64) -> PageRect {
    PageRect { x, y, width, height }
}

/// The colour of the highlight of `marks.png`.
pub const HIGHLIGHT: Rgb = Rgb::new(0xff, 0xe6, 0x00);

pub fn marks(highlight: Rgb) -> Edits {
    let mark = |kind, rect, color| Markup { page: 0, rects: vec![rect], kind, color };
    Edits {
        markups: vec![
            mark(MarkupKind::Highlight, area(20.0, 28.0, 60.0, 15.0), highlight),
            mark(MarkupKind::Underline, area(20.0, 48.0, 27.0, 13.0), Rgb::new(0xe5, 0x39, 0x35)),
            mark(MarkupKind::StrikeOut, area(50.0, 51.0, 29.0, 12.0), Rgb::new(0x1e, 0x88, 0xe5)),
        ],
        ..Edits::default()
    }
}

fn text_boxes() -> Edits {
    let run = |text: &str, bold, italic, underline, color| TextRun {
        len: text.len(),
        look: TextLook { font: None, style: FontStyle { bold, italic }, underline, color },
    };
    let pieces = ["Plain, ", "bold, ", "italic ", "and underlined ñ"];
    let runs = vec![
        run(pieces[0], false, false, false, Rgb::new(0, 0, 0)),
        run(pieces[1], true, false, false, Rgb::new(0xe5, 0x39, 0x35)),
        run(pieces[2], false, true, false, Rgb::new(0, 0, 0xff)),
        run(pieces[3], true, true, true, Rgb::new(0, 0x78, 0)),
    ];
    let text = |rect, rotation| FreeText {
        page: 0,
        rect,
        text: pieces.concat(),
        runs: runs.clone(),
        font_size: 10.0,
        rotation,
    };
    Edits {
        free_texts: vec![
            text(area(10.0, 64.0, 110.0, 34.0), Rotation::R0),
            text(area(140.0, 5.0, 50.0, 90.0), Rotation::R90),
        ],
        ..Edits::default()
    }
}

/// A ring whose edge fades out.
fn stamps() -> Edits {
    let (width, height) = (60, 30);
    let pixels = (0..height).flat_map(|y| (0..width).map(move |x| (f64::from(x) - 30.0, f64::from(y) * 2.0 - 30.0)));
    let pixels = pixels.flat_map(|(x, y)| {
        let away = ((x * x + y * y).sqrt() - 20.0).abs();
        [20, 40, 160, (255.0 - away * 40.0).clamp(0.0, 255.0) as u8]
    });
    let picture = Arc::new(StampPicture { width, height, pixels: pixels.collect() });
    let stamp = |rect, rotation| Stamp { page: 0, rect, picture: picture.clone(), rotation };
    Edits {
        stamps: vec![
            stamp(area(20.0, 15.0, 80.0, 40.0), Rotation::R0),
            stamp(area(140.0, 20.0, 30.0, 60.0), Rotation::R270),
        ],
        ..Edits::default()
    }
}

/// How a page differs from its reference image.
pub struct Difference {
    pub said: String,
    /// The reference, faint, with the pixels that are others in red. Not if
    /// their sizes differ.
    pub picture: Option<RgbImage>,
}

/// `None` if every pixel is the same. There is no tolerance: an accent or the dot
/// of a letter is only 4 pixels, and the same page is always drawn identical.
pub fn difference(expected: &RgbImage, obtained: &RgbImage) -> Option<Difference> {
    if expected.dimensions() != obtained.dimensions() {
        let ((a, b), (c, d)) = (expected.dimensions(), obtained.dimensions());
        return Some(Difference { said: format!("it is {c}x{d} pixels and not {a}x{b}"), picture: None });
    }
    let (mut others, mut strongest) = (0, 0);
    let mut picture = expected.clone();
    for (pixel, new) in picture.pixels_mut().zip(obtained.pixels()) {
        let change = pixel.0.iter().zip(new.0).map(|(old, new)| old.abs_diff(new)).max().unwrap_or(0);
        strongest = strongest.max(change);
        others += usize::from(change > 0);
        pixel.0 = match change {
            0 => pixel.0.map(|color| 191 + color / 4),
            _ => [255, 0, 0],
        };
    }
    (others > 0).then(|| Difference {
        said: format!("{others} pixels are others; the strongest change is {strongest} of 255"),
        picture: Some(picture),
    })
}

/// Writes a PNG, in grey if it has no colour: it takes half as much.
pub fn write(path: &Path, picture: &RgbImage) {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    let file = std::fs::File::create(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let encoder = PngEncoder::new_with_quality(file, CompressionType::Best, FilterType::Adaptive);
    let grey = picture.pixels().all(|pixel| pixel.0[0] == pixel.0[1] && pixel.0[1] == pixel.0[2]);
    let written = match grey {
        true => image::DynamicImage::from(picture.clone()).to_luma8().write_with_encoder(encoder),
        false => picture.write_with_encoder(encoder),
    };
    written.expect("the image can be written");
}

pub fn read(path: &Path) -> Option<RgbImage> {
    path.is_file().then(|| image::open(path).unwrap_or_else(|error| panic!("{}: {error}", path.display())).to_rgb8())
}

/// The reference images in `folder` that no page uses.
pub fn left_over(folder: &Path) -> Vec<PathBuf> {
    let used: BTreeSet<String> = cases().iter().map(|case| format!("{}.png", case.reference)).collect();
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    entries
        .map(|entry| entry.expect("the folder can be read").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "png"))
        .filter(|path| !path.file_name().is_some_and(|name| used.contains(&*name.to_string_lossy())))
        .collect()
}
