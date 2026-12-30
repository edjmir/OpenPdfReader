//! The start, the middle or the end of a line stays where it was when some of
//! its words change (`aligned_*.pdf` of `tests/corpus/generate_typeset.py`).

use std::path::{Path, PathBuf};

use pdf_core::{PageRect, PageRotation, PdfDocument, RenderedPage, Rotation, SearchOptions, TextAlignment, TextEdit};
use pdf_render::PopplerDocument;
use pdf_write::{review_text_edit, save_with_edits, Edits, TextEditability};
use TextAlignment::{Center, Justified, Left, Right};

const PROGRAMS: [&str; 4] = ["pdftex", "luatex", "xetex", "libreoffice"];
const SCALE: f64 = 2.0;
/// What the start, the middle or the end may be off by, in points.
const EXACT: f64 = 0.1;

fn source(program: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../tests/corpus/aligned_{program}.pdf"))
}

fn change(original: &str, replacement: &str, alignment: TextAlignment) -> TextEdit {
    TextEdit {
        original: original.to_owned(),
        replacement: replacement.to_owned(),
        allow_fallback_font: true,
        alignment,
        ..TextEdit::default()
    }
}

/// A document that goes away with its file.
struct Opened(PopplerDocument, PathBuf);

impl Drop for Opened {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.1);
    }
}

fn saved(source: &Path, name: &str, edits: Edits) -> Opened {
    let target = std::env::temp_dir().join(format!("openpdfreader-align-{}-{name}.pdf", std::process::id()));
    save_with_edits(source, &target, &edits).unwrap_or_else(|error| panic!("{name}: {error}"));
    Opened(PopplerDocument::open(&target).unwrap(), target)
}

fn edited(source: &Path, name: &str, text_edits: Vec<TextEdit>) -> Opened {
    saved(source, name, Edits { text_edits, ..Edits::default() })
}

fn place(document: &PopplerDocument, text: &str) -> PageRect {
    let exact = SearchOptions { match_case: true, whole_words: !text.contains(' '), ..SearchOptions::default() };
    let found = document.find_text_with(0, text, exact).unwrap();
    assert_eq!(found.len(), 1, "“{text}” is there {} times", found.len());
    found[0]
}

/// Where the line that has `text` starts and ends, by its first and last words.
fn sides(document: &PopplerDocument, first: &str, last: &str) -> (f64, f64) {
    let end = place(document, last);
    (place(document, first).x, end.x + end.width)
}

fn picture(document: &PopplerDocument) -> RenderedPage {
    document.render_page(0, SCALE, Rotation::R0).unwrap()
}

/// Nothing above or below the line of `text` differs in a single pixel.
fn only_line_changed(before: &RenderedPage, after: &RenderedPage, line: PageRect, case: &str) {
    assert_eq!((before.width, before.height), (after.width, after.height), "{case}");
    let row = before.width as usize * 4;
    let mut changed = false;
    for (y, (one, other)) in before.pixels.chunks_exact(row).zip(after.pixels.chunks_exact(row)).enumerate() {
        let y = y as f64 / SCALE;
        if one != other {
            changed = true;
            assert!(y > line.y - 4.0 && y < line.y + line.height + 4.0, "{case}: differs at {y}, the line is at {line:?}");
        }
    }
    assert!(changed, "{case}");
}

struct Line {
    first: &'static str,
    last: &'static str,
    original: &'static str,
    shorter: &'static str,
    longer: &'static str,
    alignment: TextAlignment,
}

const fn line(
    first: &'static str,
    last: &'static str,
    [original, shorter, longer]: [&'static str; 3],
    alignment: TextAlignment,
) -> Line {
    Line { first, last, original, shorter, longer, alignment }
}

/// Every kind of line there is to tell apart.
const LINES: [Line; 26] = [
    line("Un título", "en el centro", ["título", "tú", "encabezamiento"], Center),
    line("La primavera", "consigo una luz", ["valles", "ríos", "bosques"], Justified),
    line("luz distinta", "camina por", ["tarde", "día", "verano"], Justified),
    line("que nada", "por terminar.", ["prisa", "fin", "importancia"], Left),
    line("Un párrafo", "y sigue", ["empieza", "va", "comenzaba"], Center),
    line("con unas", "en medio", ["palabras", "voces", "explicaciones"], Center),
    line("hasta este", "enlace corto", ["hasta", "a", "terminando"], Center),
    line("Lugo, a", "de mayo", ["tres", "dos", "veinticinco"], Right),
    line("de un año", "poco sol", ["poco", "un", "poquísimo"], Right),
    line("Firmado en", "la oficina", ["Firmado", "Fin", "Certificado"], Right),
    line("Esta línea va", "a la izquierda", ["línea", "vez", "anotación"], Left),
    line("y esta otra", "lo está", ["otra", "no", "siguiente"], Left),
    line("Primer paso", "paso de la lista", ["Primer", "Un", "Penúltimo"], Left),
    line("Punto suelto", "suelto de la lista", ["Punto", "Uno", "Elemento"], Left),
    line("Aviso dentro", "del recuadro", ["Aviso", "Voz", "Comentario"], Center),
    line("Figura del", "valle nevado", ["Figura", "Foto", "Ilustración"], Center),
    line("Norte", "Norte", ["Norte", "Este", "Noroeste"], Left),
    line("Sur y este", "Sur y este", ["este", "aún", "nordeste"], Left),
    line("Lista", "Lista", ["Lista", "Ya", "Terminada"], Center),
    line("En marcha", "En marcha", ["marcha", "pie", "preparación"], Center),
    line("25", "25", ["25", "7", "31250"], Right),
    line("1430", "1430", ["1430", "9", "20430"], Right),
    line("Pan", "Pan", ["Pan", "Té", "Aceite"], Left),
    line("barato", "barato", ["barato", "bajo", "asequible"], Center),
    line("3 euros", "3 euros", ["3", "20", "35000"], Right),
    line("4210 euros", "4210 euros", ["4210", "42", "654210"], Right),
];

/// LibreOffice breaks the justified paragraph elsewhere.
fn lines(program: &str) -> [Line; 26] {
    let mut lines = LINES;
    if program != "libreoffice" {
        lines[1].last = "trae consigo una";
        return lines;
    }
    (lines[2].first, lines[2].last) = ("distinta, que", "por la orilla");
    (lines[3].first, lines[3].original) = ("eso tiene", "prisa");
    lines
}

/// The first and last words once `old` is `new`.
fn ends(line: &Line, new: &str) -> (String, String) {
    let swap = |text: &str| text.replacen(line.original, new, 1);
    (swap(line.first), swap(line.last))
}

#[test]
fn the_alignment_of_every_kind_of_line_is_told() {
    let mut wrong = Vec::new();
    for program in PROGRAMS {
        let document = PopplerDocument::open(&source(program)).unwrap();
        for line in &lines(program) {
            let mut edit = change(line.original, line.original, Left);
            edit.anchor = Some(place(&document, line.first));
            let review = review_text_edit(&source(program), None, &[], &edit);
            let right = review.verdict == TextEditability::Ok && review.alignment == line.alignment;
            println!("{program}\t{}\t{:?}\t{:?}", line.first, line.alignment, review.alignment);
            if !right {
                wrong.push(format!("{program}: {} is {:?}, not {:?}", line.first, line.alignment, review));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn each_alignment_keeps_its_place_and_the_other_lines_stay() {
    std::thread::scope(|scope| {
        for program in PROGRAMS {
            scope.spawn(move || check_program(program));
        }
    });
}

fn check_program(program: &str) {
    let source = source(program);
    // Written with no change in it: writing rounds the numbers of the file, which
    // is worth a shade in some pixels.
    let copy = edited(&source, &format!("same-{program}"), Vec::new());
    let before = &copy.0;
    let page = picture(before);
    let original = picture(&PopplerDocument::open(&source).unwrap());
    let shade = page.pixels.iter().zip(&original.pixels).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(shade < Some(8), "{program}: {shade:?}");
    for (index, line) in lines(program).iter().enumerate() {
        let (from, to) = sides(before, line.first, line.last);
        let mut wanted = vec![Left, Center, Right];
        if line.alignment == Justified {
            wanted.push(Justified);
        }
        for alignment in wanted {
            for new in [line.shorter, line.longer] {
                let case = format!("{program}: {} → {new}, {alignment:?}", line.original);
                let mut edit = change(line.original, new, alignment);
                edit.anchor = Some(place(before, line.first));
                let after = edited(&source, &format!("{program}-{index}-{alignment:?}-{}", new.len()), vec![edit]);
                let (first, last) = ends(line, new);
                let (left, right) = sides(&after.0, &first, &last);
                let off = match alignment {
                    Left => left - from,
                    Center => (left + right - from - to) / 2.0,
                    Right => right - to,
                    Justified => (left - from).abs().max((right - to).abs()),
                };
                assert!(off.abs() < EXACT, "{case}: {off} pt away");
                assert!(((right - left) - (to - from)).abs() > 0.5 || alignment == Justified, "{case}");
                only_line_changed(&page, &picture(&after.0), place(before, line.first), &case);
            }
        }
    }
}

#[test]
fn a_line_with_other_fonts_a_formula_and_a_link_moves_whole() {
    for program in PROGRAMS {
        let source = source(program);
        let before = PopplerDocument::open(&source).unwrap();
        for (old, new, words) in [
            ("empieza", "comenzaba", ["párrafo", "algo en negrita", "sigue"].as_slice()),
            ("palabras", "explicaciones", &["unas", "en medio"]),
            ("poco", "poquísimo", &["muy lluvioso", "sol"]),
        ] {
            for alignment in [Left, Center, Right] {
                let case = format!("{program}: {old} → {new}, {alignment:?}");
                let after = edited(&source, &format!("whole-{program}-{old}-{alignment:?}"), vec![change(old, new, alignment)]);
                let grown = place(&after.0, new).width - place(&before, old).width;
                let step = match alignment { Center => -grown / 2.0, Right => -grown, _ => 0.0 };
                let middle = place(&before, old).x;
                for word in words {
                    let (was, is) = (place(&before, word), place(&after.0, word));
                    let wanted = if was.x > middle { step + grown } else { step };
                    assert!((is.x - was.x - wanted).abs() < EXACT, "{case}: {word} moved {}", is.x - was.x);
                    assert!((is.y - was.y).abs() < 0.01, "{case}: {word}");
                }
            }
        }
        // The underline (its ink) and the link go with their words.
        let after = edited(&source, &format!("link-{program}"), vec![change("hasta", "terminando", Center)]);
        let step = place(&after.0, "este final").x - place(&before, "este final").x;
        let link = |document: &PopplerDocument| document.links(0).unwrap()[0].rect.x;
        assert!(step > 3.0 && (link(&after.0) - link(&before) - step).abs() < EXACT, "{program}");
        let line = |document: &PopplerDocument| {
            let words = place(document, "este final");
            let picture = document.render_page(0, 8.0, Rotation::R0).unwrap();
            let width = picture.width as usize;
            // The longest dark row under the words.
            (((words.y + words.height * 0.6) * 8.0) as usize..((words.y + words.height + 3.0) * 8.0) as usize)
                .map(|y| {
                    let row = &picture.pixels[y * width * 4..(y + 1) * width * 4];
                    let start = ((words.x - 3.0) * 8.0) as usize;
                    let dark: Vec<usize> = (start..start + ((words.width + 6.0) * 8.0) as usize)
                        .filter(|x| row[x * 4] < 128)
                        .collect();
                    (dark.len(), dark.first().copied().unwrap_or(0))
                })
                .max()
                .unwrap()
        };
        let ((long, from), (still, to)) = (line(&before), line(&after.0));
        assert!(long.abs_diff(still) <= 2, "{program}: the underline was {long} px long, and is {still}");
        assert!(((to as f64 - from as f64) / 8.0 - step).abs() < 0.3, "{program}: the underline");
    }
}

#[test]
fn a_line_very_close_to_another_does_not_drag_it() {
    for program in PROGRAMS {
        let source = source(program);
        let before = PopplerDocument::open(&source).unwrap();
        let (above, below) = ("Cartel muy grande", "con otra línea muy cerca");
        let step = place(&before, below).y - place(&before, above).y;
        assert!(step < 25.0, "{program}: {step}");
        for (old, new, other, end) in [("grande", "importante", below, "importante"), ("cerca", "arriba", above, "arriba")] {
            for alignment in [Left, Center, Right] {
                let case = format!("{program}: {old} → {new}, {alignment:?}");
                let edit = change(old, new, alignment);
                assert_eq!(review_text_edit(&source, None, &[], &edit).alignment, Center, "{case}");
                let after = edited(&source, &format!("close-{program}-{old}-{alignment:?}"), vec![edit]);
                assert!((place(&before, other).x - place(&after.0, other).x).abs() < 0.001, "{case}");
                place(&after.0, end);
            }
        }
    }
}

#[test]
fn a_dash_alone_in_its_cell_is_no_bullet() {
    for program in PROGRAMS {
        let source = source(program);
        let before = PopplerDocument::open(&source).unwrap();
        for dash in before.find_text(0, "—").unwrap() {
            let edit = TextEdit { anchor: Some(dash), ..change("—", "—", Left) };
            let review = review_text_edit(&source, None, &[], &edit);
            // (In LibreOffice the table could be aligned to the right.)
            let expected = if program == "libreoffice" { Right } else { Center };
            assert_eq!((review.verdict, review.alignment), (TextEditability::Ok, expected), "{program}: {dash:?}");
        }
        // The cell beside it stays.
        let after = edited(&source, &format!("cell-{program}"), vec![change("Frecuente", "Fino", Center)]);
        assert!((place(&before, "Muy grave").x - place(&after.0, "Muy grave").x).abs() < 0.001, "{program}");
    }
}

#[test]
fn editing_a_line_again_does_not_add_up() {
    for program in PROGRAMS {
        let source = source(program);
        let before = PopplerDocument::open(&source).unwrap();
        let page = picture(&before);
        for (line, alignment) in [(0, Center), (7, Right), (2, Justified)] {
            let line = &lines(program)[line];
            let (from, to) = sides(&before, line.first, line.last);
            let words = [line.original, line.shorter, line.longer, line.shorter, line.longer, line.original];
            // The first one is aligned to the left: the line it came from counts.
            let edits: Vec<TextEdit> = words
                .windows(2)
                .enumerate()
                .map(|(index, pair)| {
                    let mut edit = change(pair[0], pair[1], if index == 0 { Left } else { alignment });
                    edit.anchor = Some(place(&before, line.first));
                    edit
                })
                .collect();
            for count in 2..=edits.len() {
                let case = format!("{program}: {} edits of {}, {alignment:?}", count, line.first);
                let review = review_text_edit(&source, None, &edits[..count - 1], &edits[count - 1]);
                assert_eq!(review.alignment, edits[count - 2].alignment, "{case}: it is remembered");
                let after = edited(&source, &format!("again-{program}-{alignment:?}"), edits[..count].to_vec());
                let (first, last) = ends(line, words[count]);
                let (left, right) = sides(&after.0, &first, &last);
                let off = match alignment {
                    Center => (left + right - from - to) / 2.0,
                    Right => right - to,
                    _ => (left - from).abs().max((right - to).abs()),
                };
                assert!(off.abs() < 0.02, "{case}: {off} pt away");
                let same_font = (1..=count).all(|count| {
                    review_text_edit(&source, None, &edits[..count - 1], &edits[count - 1]).verdict == TextEditability::Ok
                });
                if count == edits.len() && same_font {
                    // The words it had are where they were.
                    assert!((left - from).abs() < 0.02 && (right - to).abs() < 0.02, "{case}: {left} {right}, not {from} {to}");
                    let most = page.pixels.iter().zip(&picture(&after.0).pixels).map(|(a, b)| a.abs_diff(*b)).max();
                    // (Letters are placed to a fraction of a pixel.)
                    assert!(most < Some(96), "{case}: differs by {most:?}");
                }
            }
        }
    }
}

#[test]
fn turned_pages_work_the_same() {
    for program in PROGRAMS {
        for rotation in [Rotation::R90, Rotation::R180, Rotation::R270] {
            let turned = saved(
                &source(program),
                &format!("turned-{program}-{rotation:?}"),
                Edits { rotations: vec![PageRotation { page: 0, rotation }], ..Edits::default() },
            );
            for (line, along) in [(0, Center), (7, Right)] {
                let line = &lines(program)[line];
                let case = format!("{program}, {rotation:?}: {}", line.first);
                // Along the line, as it is read.
                let sides = |document: &PopplerDocument, first: &str, last: &str| {
                    let (a, b) = (place(document, first), place(document, last));
                    match rotation {
                        Rotation::R90 => (a.y, b.y + b.height),
                        Rotation::R180 => (-a.x - a.width, -b.x),
                        _ => (-a.y - a.height, -b.y),
                    }
                };
                let mut edit = change(line.original, line.longer, along);
                edit.anchor = Some(place(&turned.0, line.first));
                assert_eq!(review_text_edit(&turned.1, None, &[], &edit).alignment, along, "{case}");
                let after = edited(&turned.1, &format!("turned-{program}-{rotation:?}-{along:?}"), vec![edit]);
                let (first, last) = ends(line, line.longer);
                let ((from, to), (left, right)) = (sides(&turned.0, line.first, line.last), sides(&after.0, &first, &last));
                let off = if along == Center { (left + right - from - to) / 2.0 } else { right - to };
                assert!(off.abs() < EXACT && right - left > to - from + 1.0, "{case}: {off}");
            }
        }
    }
}

#[test]
fn both_sides_are_checked_and_justifying_has_a_limit() {
    for program in PROGRAMS {
        let source = source(program);
        let review = |old: &str, new: &str, alignment| review_text_edit(&source, None, &[], &change(old, new, alignment));
        // Longer by more than fits, whichever side it grows to.
        let long = "título larguísimo que no cabe en el ancho que tiene esta página porque sigue y sigue y sigue";
        for alignment in [Left, Center, Right] {
            assert!(review("título", long, alignment).crowding.past_margin, "{program}: {alignment:?}");
            assert_eq!(review("título", "encabezamiento", alignment).crowding, Default::default(), "{program}: {alignment:?}");
        }
        // The cells beside: the one before when it grows to the left.
        let wide = "4210 y otros muchos que ya no caben en la columna de este lado";
        assert!(review("4210", wide, Right).crowding.overlaps, "{program}");
        assert!(review("barato", "barato de verdad y además muy bueno, como casi todo lo que venden en esta tienda", Center).crowding.overlaps, "{program}");
        assert!(review("1430", "1430 y muchísimos más que no caben", Right).crowding.overlaps, "{program}: the wall");

        // Justified: the spaces are not left too wide or too narrow.
        let verdict = |new: &str| review("valles", new, Justified).verdict;
        assert_eq!(verdict("ríos"), TextEditability::Ok, "{program}");
        assert_eq!(verdict("valles y bosques lejanos"), TextEditability::BadSpacing, "{program}");
        assert_eq!(review("primavera llega despacio a los valles", "luz", Justified).verdict, TextEditability::BadSpacing, "{program}");
        // One word has no spaces.
        assert_eq!(review("barato", "caro", Justified).verdict, TextEditability::BadSpacing, "{program}");
        // In another font too, spaces included.
        let edit = change("los valles", "«ŠŠ» ½ ±", Justified);
        if review_text_edit(&source, None, &[], &edit).verdict == TextEditability::OkWithFallbackFont {
            let before = PopplerDocument::open(&source).unwrap();
            let last = lines(program)[1].last;
            let after = edited(&source, &format!("other-font-{program}"), vec![edit]);
            let ((from, to), (left, right)) =
                (sides(&before, "La primavera", last), sides(&after.0, "La primavera", last));
            assert!((left - from).abs() < EXACT && (right - to).abs() < EXACT, "{program}: {left} {right}");
        }
    }
}

#[test]
fn another_reader_sees_the_same_places() {
    let run = |file: &Path| {
        std::process::Command::new("mutool").args(["draw", "-F", "stext", "-o", "-"]).arg(file).output().ok()
    };
    if run(&source("pdftex")).is_none() {
        eprintln!("skipping: mutool is not installed");
        return;
    }
    /// The first and last glyph of the line that has `text`.
    fn sides(page: &str, text: &str) -> (f64, f64) {
        let squeezed = |text: &str| text.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        for line in page.split("<line ").skip(1) {
            let mut chars = Vec::new();
            for char in line.split("<char ").skip(1) {
                let value = |name: &str| char.split(&format!("{name}=\"")).nth(1).unwrap().split('"').next().unwrap();
                let quad: Vec<f64> = value("quad").split(' ').map(|number| number.parse().unwrap()).collect();
                if value("c").trim() != "" {
                    chars.push((value("c").to_owned(), quad[0], quad[2]));
                }
            }
            let all: String = chars.iter().map(|(c, ..)| c.as_str()).collect();
            if all.replace("&#xed;", "í").contains(&squeezed(text)) {
                return (chars[0].1, chars[chars.len() - 1].2);
            }
        }
        panic!("“{text}” is not there");
    }
    let page = |file: &Path| String::from_utf8(run(file).unwrap().stdout).unwrap();
    for program in PROGRAMS {
        let source = source(program);
        let before = page(&source);
        for (old, new, was, is, alignment) in [
            ("título", "encabezamiento", "en el centro", "en el centro", Center),
            ("Firmado", "Certificado", "en la oficina", "en la oficina", Right),
            ("valles", "bosques", "primavera", "primavera", Justified),
        ] {
            let after = edited(&source, &format!("mupdf-{program}-{alignment:?}"), vec![change(old, new, alignment)]);
            let ((from, to), (left, right)) = (sides(&before, was), sides(&page(&after.1), is));
            let off = match alignment {
                Center => (left + right - from - to) / 2.0,
                Right => right - to,
                _ => (left - from).abs().max((right - to).abs()),
            };
            assert!(off.abs() < EXACT, "{program}, {alignment:?}: {off}");
        }
    }
}
