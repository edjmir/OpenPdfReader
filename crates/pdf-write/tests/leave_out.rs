//! Taking pages out of a document, by deleting them or by extracting others:
//! what belongs to them goes with them, and the rest stays.
//!
//! The document of these tests has four pages, and the second and the fourth
//! go. Each text in it says by its first word what must become of it:
//!
//! - `GONE`: it is of a page that goes.
//! - `WHOLE`: it is of the document and not of a page. It stays in it, but a
//!   file made with some of its pages does not have it.
//! - `STAY`: it is of a page that stays.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use lopdf::Document;
use pdf_core::{FormFieldKind, LinkTarget, PdfDocument};
use pdf_render::PopplerDocument;
use pdf_write::{save_encrypted, save_with_edits, scratch_with_edits, Edits, Encryption, Permissions, Purpose};

const ORDER: [usize; 2] = [0, 2];

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus").join(name)
}

/// A file that goes away with the test.
struct File(PathBuf);

impl File {
    fn new(name: &str) -> Self {
        Self(std::env::temp_dir().join(format!("openpdfreader-leave-out-{}-{name}.pdf", std::process::id())))
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn stream(entries: &str, content: &str) -> String {
    format!("<<{entries}/Length {}>>stream\n{content}\nendstream", content.len())
}

/// The bytes of a PDF with these objects, and then those of `later` as an
/// update that is added at its end.
fn pdf(objects: &[(u32, String)], later: &[(u32, String)]) -> Vec<u8> {
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut previous = None;
    let size = objects.iter().chain(later).map(|(id, _)| id + 1).max().unwrap();
    for part in [objects, later].into_iter().filter(|part| !part.is_empty()) {
        let mut places = BTreeMap::new();
        for (id, object) in part {
            places.insert(*id, bytes.len());
            bytes.extend(format!("{id} 0 obj\n{object}\nendobj\n").into_bytes());
        }
        let table = bytes.len();
        bytes.extend(b"xref\n");
        if previous.is_none() {
            bytes.extend(b"0 1\n0000000000 65535 f \n");
        }
        for (id, place) in places {
            bytes.extend(format!("{id} 1\n{place:010} 00000 n \n").into_bytes());
        }
        let before = previous.map(|place: usize| format!("/Prev {place}")).unwrap_or_default();
        bytes.extend(format!("trailer<</Size {size}/Root 1 0 R/Info 90 0 R{before}>>\nstartxref\n{table}\n%%EOF\n").into_bytes());
        previous = Some(table);
    }
    bytes
}

/// `old_names`: the destinations have their names as in PDF 1.1.
fn with_everything(old_names: bool) -> Vec<u8> {
    let (names, old) = if old_names {
        ("", "/Dests<</GONEDESTINATION[4 0 R/Fit]/STAYDESTINATION[5 0 R/Fit]>>")
    } else {
        ("/Dests<</Names[(GONEDESTINATION)[4 0 R/Fit](STAYDESTINATION)[5 0 R/Fit]]>>", "")
    };
    let page = |contents: u32, number: u32, more: &str| {
        format!(
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 300 300]/Resources 7 0 R/Contents {contents} 0 R/StructParents {number}{more}>>"
        )
    };
    let text = |words: &str, more: &str| stream("", &format!("/P <</MCID 0>> BDC BT /F 12 Tf 20 250 Td ({words}) Tj ET EMC {more}"));
    let widget = |page: u32, more: &str| format!("<</Type/Annot/Subtype/Widget/Rect[20 50 120 70]/F 4/P {page} 0 R{more}>>");
    let link = |more: &str| format!("<</Type/Annot/Subtype/Link/Border[0 0 0]/Rect[20 100 120 120]{more}>>");
    let drawing = |words: &str| {
        stream(
            "/Type/XObject/Subtype/Form/BBox[0 0 300 300]/Resources<</Font<</F 8 0 R>>>>",
            &format!("BT /F 12 Tf 20 200 Td ({words}) Tj ET"),
        )
    };
    let objects: Vec<(u32, String)> = [
        (1, format!("<</Type/Catalog/Pages 2 0 R/Outlines 20 0 R/AcroForm 30 0 R/OpenAction 91 0 R/Metadata 92 0 R\
             /Names<</EmbeddedFiles<</Names[(WHOLEATTACHMENTNAME)93 0 R]>>/JavaScript<</Names[(WHOLESCRIPTNAME)91 0 R]>>\
             {names}>>{old}\
             /PageLabels<</Nums[0<</S/D/P(STAYLABEL-)>>1<</S/D/P(GONELABEL-)>>2<</S/D/St 7/P(STAYLABEL-)>>3<</P(GONELABEL)>>]>>\
             /OCProperties<</OCGs[40 0 R 41 0 R]/D<</Order[40 0 R[(GONEHEADING)41 0 R]]/ON[40 0 R 41 0 R]>>>>\
             /StructTreeRoot 50 0 R/MarkInfo<</Marked true>>/Lang(es)/Threads[70 0 R]/PieceInfo<</WHOLEPROGRAM<</Private(WHOLEPRIVATE)>>>>>>")),
        (2, "<</Type/Pages/Kids[3 0 R 4 0 R 5 0 R 6 0 R]/Count 4>>".to_owned()),
        (3, page(10, 0, "/Annots[60 0 R 61 0 R 62 0 R 63 0 R 31 0 R 34 0 R]")),
        (4, page(11, 1, "/Annots[32 0 R 35 0 R 64 0 R 65 0 R]/B[71 0 R]/Metadata 94 0 R")),
        (5, page(12, 2, "/Annots[36 0 R 66 0 R 67 0 R]")),
        (6, page(13, 3, "/Annots[33 0 R]")),
        // One list for every page, as many programs do.
        (7, "<</Font<</F 8 0 R>>/XObject<</One 14 0 R/Two 15 0 R>>/Properties<</La 40 0 R/Lb 41 0 R>>>>".to_owned()),
        (8, "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".to_owned()),
        (10, text("STAYFIRST", "/One Do /OC /La BDC EMC")),
        (11, text("GONESECOND", "/Two Do /OC /Lb BDC EMC")),
        (12, text("STAYTHIRD", "")),
        (13, text("GONEFOURTH", "")),
        (14, drawing("STAYDRAWING")),
        (15, drawing("GONEDRAWING")),
        // Bookmarks: one with others under it, by a name, and by an action.
        (20, "<</Type/Outlines/First 21 0 R/Last 24 0 R/Count 4>>".to_owned()),
        (21, "<</Title(STAYBOOKMARK)/Parent 20 0 R/Next 22 0 R/Dest[3 0 R/Fit]>>".to_owned()),
        (22, "<</Title(GONEBOOKMARK)/Parent 20 0 R/Prev 21 0 R/Next 24 0 R/First 23 0 R/Last 25 0 R/Count 2/Dest(GONEDESTINATION)>>".to_owned()),
        (23, "<</Title(STAYINSIDE)/Parent 22 0 R/Next 25 0 R/Dest(STAYDESTINATION)>>".to_owned()),
        (25, "<</Title(GONEINSIDE)/Parent 22 0 R/Prev 23 0 R/Dest[6 0 R/Fit]>>".to_owned()),
        (24, "<</Title(GONEACTION)/Parent 20 0 R/Prev 22 0 R/A<</S/GoTo/D[6 0 R/Fit]>>>>".to_owned()),
        // Fields: one in each page, a group with a button in two, one in no page.
        (30, "<</Fields[31 0 R 32 0 R 33 0 R 37 0 R 38 0 R]/DR<</Font<</F 8 0 R>>>>/DA(/F 12 Tf 0 g)/CO[32 0 R 31 0 R]/XFA(GONEWHOLEFORM)>>".to_owned()),
        (31, widget(3, "/FT/Tx/T(STAYFIELD)/V(STAYVALUE)/AA<</K 91 0 R>>")),
        (32, widget(4, "/FT/Tx/T(GONEFIELD)/V(GONEVALUE)/DV(GONEDEFAULT)")),
        (33, widget(6, "/FT/Ch/T(GONECHOICE)/Opt[(GONEOPTION)]/V(GONEOPTION)")),
        (34, widget(3, "/Parent 37 0 R/AP<</N<</STAYSTATE 14 0 R>>>>/AS/Off")),
        (35, widget(4, "/Parent 37 0 R/AP<</N<</GONESTATE 15 0 R>>>>/AS/GONESTATE")),
        (36, widget(5, "/FT/Tx/T(STAYUNLISTED)/V(STAYOTHERVALUE)")),
        (37, "<</FT/Btn/Ff 32768/T(STAYGROUP)/V/GONESTATE/Opt[(STAYCHOICE)(GONECHOSEN)]/Kids[34 0 R 35 0 R]>>".to_owned()),
        (38, "<</FT/Tx/T(WHOLEFIELD)/V(WHOLEVALUE)>>".to_owned()),
        (40, "<</Type/OCG/Name(STAYLAYER)>>".to_owned()),
        (41, "<</Type/OCG/Name(GONELAYER)>>".to_owned()),
        // What each text is, for screen readers.
        (50, "<</Type/StructTreeRoot/K 51 0 R/ParentTree<</Nums[0[52 0 R]1[53 0 R]2[54 0 R]3[54 0 R]]>>/IDTree<</Names[(GONEID)53 0 R]>>>>".to_owned()),
        (51, "<</Type/StructElem/S/Document/P 50 0 R/K[52 0 R 53 0 R 54 0 R]>>".to_owned()),
        (52, "<</Type/StructElem/S/P/P 51 0 R/Pg 3 0 R/K 0/ActualText(STAYSPOKEN)>>".to_owned()),
        (53, "<</Type/StructElem/S/P/P 51 0 R/Pg 4 0 R/K 0/ActualText(GONESPOKEN)/ID(GONEID)>>".to_owned()),
        // It goes on in the next page, and its words say both.
        (54, "<</Type/StructElem/S/P/P 51 0 R/Pg 5 0 R/K[0<</Type/MCR/Pg 6 0 R/MCID 0>>]/Alt(GONEBOTH)>>".to_owned()),
        // Links: between pages that stay, and to others that go.
        (60, link("/Dest[5 0 R/Fit]/Contents(STAYLINK)")),
        (61, link("/Dest[4 0 R/Fit]/Contents(GONELINK)")),
        (62, link("/A<</S/GoTo/D(GONEDESTINATION)>>/Contents(GONELINKBYNAME)")),
        (63, link("/A<</S/URI/URI(https://example.org/STAYADDRESS)/Next[<</S/JavaScript/JS(WHOLENEXT)>>]>>")),
        (64, "<</Type/Annot/Subtype/Text/Rect[20 20 40 40]/Contents(GONENOTE)/Popup 65 0 R>>".to_owned()),
        (65, "<</Type/Annot/Subtype/Popup/Rect[20 20 40 40]/Parent 64 0 R/Contents(GONEPOPUP)>>".to_owned()),
        (66, "<</Type/Annot/Subtype/Text/Rect[20 20 40 40]/P 5 0 R/Contents(STAYNOTE)>>".to_owned()),
        // A file attached to a page that stays.
        (67, "<</Type/Annot/Subtype/FileAttachment/Rect[50 20 60 40]/P 5 0 R/FS 96 0 R>>".to_owned()),
        (70, "<</F 71 0 R/I<</Title(GONEARTICLE)>>>>".to_owned()),
        (71, "<</T 70 0 R/N 71 0 R/V 71 0 R/P 4 0 R/R[0 0 9 9]>>".to_owned()),
        (80, "(GONEUNUSED)".to_owned()),
        (90, "<</Title(WHOLETITLE)/Author(WHOLEAUTHOR)>>".to_owned()),
        (91, "<</S/JavaScript/JS(WHOLESCRIPT)>>".to_owned()),
        (92, stream("/Type/Metadata/Subtype/XML", "<x>WHOLEMETADATA</x>")),
        (93, "<</Type/Filespec/F(WHOLEATTACHMENTFILE)/EF<</F 95 0 R>>>>".to_owned()),
        (94, stream("/Type/Metadata/Subtype/XML", "<x>GONEMETADATA</x>")),
        (95, stream("/Type/EmbeddedFile", "WHOLEATTACHMENT")),
        (96, "<</Type/Filespec/F(WHOLEPINNEDFILE)/EF<</F 97 0 R>>>>".to_owned()),
        (97, stream("/Type/EmbeddedFile", "WHOLEPINNED")),
    ]
    .into();
    // An earlier version of a page that stays, in the same file.
    let latest = objects.iter().find(|(id, _)| *id == 12).unwrap().clone();
    let mut first = objects;
    first.iter_mut().find(|(id, _)| *id == 12).unwrap().1 = text("GONEEARLIER", "");
    pdf(&first, &[latest])
}

fn qpdf(arguments: &[&str]) -> Vec<u8> {
    let output = Command::new("qpdf").args(arguments).output().unwrap();
    // One field is not in the list of the form, on purpose, and qpdf says so.
    let problems = String::from_utf8_lossy(&output.stderr).into_owned();
    let expected = |line: &str| line.contains("not reachable from /AcroForm") || line.ends_with("succeeded with warnings");
    assert!(output.status.success() || problems.lines().all(expected), "{problems}");
    output.stdout
}

/// Every word of `path` that says what must become of it, with everything in
/// it decompressed.
fn words(path: &Path) -> Vec<String> {
    let path = path.to_str().unwrap();
    qpdf(&["--check", path]);
    let plain = qpdf(&["--qdf", "--object-streams=disable", "--decode-level=all", "--password=open", path, "-"]);
    let mut all = plain;
    // (The bytes as they are on the disk, too.)
    all.push(b' ');
    all.extend(std::fs::read(path).unwrap());
    let mut words: Vec<String> = all
        .split(|byte| !byte.is_ascii_uppercase())
        .map(|word| String::from_utf8_lossy(word).into_owned())
        .filter(|word| ["GONE", "WHOLE", "STAY"].iter().any(|kind| word.starts_with(kind) && word.len() > kind.len()))
        .collect();
    words.sort();
    words.dedup();
    words
}

fn of_kind(words: &[String], kind: &str) -> Vec<String> {
    words.iter().filter(|word| word.starts_with(kind)).cloned().collect()
}

fn source(name: &str) -> File {
    let source = File::new(name);
    std::fs::write(&source.0, with_everything(false)).unwrap();
    source
}

fn some_pages(purpose: Purpose) -> Edits {
    Edits { page_order: ORDER.to_vec(), purpose, ..Edits::default() }
}

/// The pages that stay are whole, and lead where they led.
fn assert_usable(path: &Path) {
    let document = PopplerDocument::open(path).unwrap();
    for (page, text) in [(0, "STAYFIRST"), (0, "STAYDRAWING"), (1, "STAYTHIRD")] {
        assert_eq!(document.find_text(page, text).unwrap().len(), 1, "{text}");
    }
    let links: Vec<LinkTarget> = document.links(0).unwrap().into_iter().map(|link| link.target).collect();
    assert_eq!(links.len(), 2, "{links:?}");
    assert!(links.iter().any(|target| matches!(target, LinkTarget::Page { page: 1, .. })), "{links:?}");
    let outline = document.outline();
    let outline: Vec<_> = outline.iter().map(|entry| (entry.title.as_str(), entry.page, entry.depth)).collect();
    assert_eq!(outline, [("STAYBOOKMARK", Some(0), 0), ("STAYINSIDE", Some(1), 0)]);
    let fields = pdf_write::list_fields(path, None).unwrap();
    assert!(fields.iter().any(|field| matches!(&field.kind, FormFieldKind::Text { value, .. } if value == "STAYVALUE")));
    assert!(fields.iter().any(|field| matches!(&field.kind, FormFieldKind::Radio { selected: false, .. })));
    let written = Document::load(path).unwrap();
    let labels = written.catalog().unwrap().get(b"PageLabels").unwrap().as_dict().unwrap().get(b"Nums").unwrap();
    let starts: Vec<i64> = labels
        .as_array()
        .unwrap()
        .chunks(2)
        .flat_map(|range| [range[0].as_i64().unwrap(), range[1].as_dict().unwrap().get(b"St").unwrap().as_i64().unwrap()])
        .collect();
    assert_eq!(starts, [0, 1, 1, 7], "each page keeps its label");
}

#[test]
fn the_document_of_these_tests_has_everything() {
    let source = source("whole");
    let words = words(&source.0);
    assert_eq!(of_kind(&words, "GONE").len(), 29, "{words:?}");
    assert_eq!(of_kind(&words, "WHOLE").len(), 15, "{words:?}");
}

#[test]
fn what_belongs_to_the_deleted_pages_goes_with_them() {
    let (source, target) = (source("delete"), File::new("deleted"));
    for old_names in [false, true] {
        std::fs::write(&source.0, with_everything(old_names)).unwrap();
        let before = words(&source.0);
        save_with_edits(&source.0, &target.0, &some_pages(Purpose::Document)).unwrap();
        let after = words(&target.0);
        assert!(of_kind(&after, "GONE").is_empty(), "{:?}", of_kind(&after, "GONE"));
        // Nothing else is touched.
        assert_eq!(of_kind(&after, "WHOLE"), of_kind(&before, "WHOLE"));
        assert_eq!(of_kind(&after, "STAY"), of_kind(&before, "STAY"));
        assert_usable(&target.0);
    }
}

#[test]
fn a_file_of_some_pages_has_nothing_of_the_document() {
    for purpose in [Purpose::NewFile, Purpose::Paper] {
        let (source, target) = (source("extract"), File::new("extracted"));
        let before = words(&source.0);
        save_with_edits(&source.0, &target.0, &some_pages(purpose)).unwrap();
        let after = words(&target.0);
        assert_eq!(after, of_kind(&before, "STAY"), "{purpose:?}");
        assert_usable(&target.0);
    }
}

#[test]
fn a_file_of_every_page_has_nothing_of_the_document_either() {
    let (source, target) = (source("all"), File::new("all-extracted"));
    for page_order in [Vec::new(), vec![0, 1, 2, 3]] {
        let edits = Edits { page_order, purpose: Purpose::NewFile, ..Edits::default() };
        save_with_edits(&source.0, &target.0, &edits).unwrap();
        let after = words(&target.0);
        assert!(of_kind(&after, "WHOLE").is_empty(), "{after:?}");
        for word in ["GONESECOND", "GONEBOOKMARK", "GONEVALUE", "GONELINK", "GONELAYER", "GONESPOKEN"] {
            assert!(after.iter().any(|found| found == word), "{word}");
        }
        assert!(!after.iter().any(|word| word == "GONEEARLIER" || word == "GONEUNUSED"));
    }
}

#[test]
fn compressed_and_protected_documents_are_no_different() {
    let (plain, source, target) = (source("plain"), File::new("compressed"), File::new("from-compressed"));
    for arguments in [&["--object-streams=generate"][..], &["--encrypt", "open", "owner", "256", "--"]] {
        let mut all = arguments.to_vec();
        all.extend([plain.0.to_str().unwrap(), source.0.to_str().unwrap()]);
        qpdf(&all);
        let password = arguments.contains(&"--encrypt").then(|| "open".to_owned());
        for (purpose, wanted) in [(Purpose::Document, &["GONE"][..]), (Purpose::NewFile, &["GONE", "WHOLE"])] {
            let edits = Edits { source_password: password.clone(), ..some_pages(purpose) };
            save_with_edits(&source.0, &target.0, &edits).unwrap();
            let after = words(&target.0);
            assert!(wanted.iter().all(|kind| of_kind(&after, kind).is_empty()), "{after:?}");
            assert_usable(&target.0);
        }
    }
}

#[test]
fn every_way_of_writing_it_leaves_the_same_out() {
    let (source, target) = (source("ways"), File::new("way"));
    let edits = some_pages(Purpose::Document);
    let encryption =
        Encryption { user_password: "open".into(), owner_password: "owner".into(), permissions: Permissions::default() };
    save_encrypted(&source.0, &target.0, &edits, &encryption).unwrap();
    let plain = qpdf(&["--qdf", "--object-streams=disable", "--password=open", target.0.to_str().unwrap(), "-"]);
    assert!(!plain.windows(4).any(|word| word == b"GONE"));

    let merged = Edits { merge_with: vec![source.0.clone()], ..some_pages(Purpose::NewFile) };
    save_with_edits(&source.0, &target.0, &merged).unwrap();
    assert_eq!(PopplerDocument::open(&target.0).unwrap().page_count(), 6);
    // The one that is added is whole, but for what only its catalog had.
    let in_pages = ["WHOLESCRIPT", "WHOLENEXT", "WHOLEPINNED", "WHOLEPINNEDFILE"];
    let after = words(&target.0);
    assert!(!after.iter().any(|word| (word.starts_with("WHOLE") && !in_pages.contains(&word.as_str())) || word == "GONEEARLIER" || word == "GONEUNUSED"), "{after:?}");

    let copy = pdf_write::flatten_for_printing(scratch_with_edits(&source.0, &some_pages(Purpose::Paper)).unwrap()).unwrap();
    let after = words(copy.path());
    assert!(of_kind(&after, "GONE").is_empty() && of_kind(&after, "WHOLE").is_empty(), "{after:?}");
}

#[test]
fn what_is_replaced_or_deleted_does_not_stay_unused() {
    let (source, target) = (source("replaced"), File::new("replaced-saved"));
    let fill = pdf_core::FormFill { name: "GONEFIELD".into(), value: pdf_core::FormValue::Text("another".into()) };
    save_with_edits(&source.0, &target.0, &Edits { form_values: vec![fill], ..Edits::default() }).unwrap();
    let after = words(&target.0);
    assert!(!after.iter().any(|word| ["GONEVALUE", "GONEUNUSED", "GONEEARLIER"].contains(&word.as_str())), "{after:?}");
}

/// Whether anything in `path` says that it is signed.
fn looks_signed(path: &Path) -> bool {
    has_signature(path) || !PopplerDocument::open(path).unwrap().signatures().is_empty()
}

fn has_signature(path: &Path) -> bool {
    let document = Document::load(path).unwrap();
    document.objects.values().any(|object| {
        object.as_dict().is_ok_and(|dictionary| {
            ["ByteRange", "SigFlags", "Perms", "DSS"].iter().any(|key| dictionary.has(key.as_bytes()))
                || dictionary.get(b"FT").and_then(|kind| kind.as_name()).is_ok_and(|kind| kind == b"Sig") && dictionary.has(b"V")
        })
    })
}

#[test]
fn a_new_file_does_not_look_signed() {
    let target = File::new("unsigned");
    for name in ["signed.pdf", "signed_twice.pdf", "signed_added.pdf"] {
        let source = corpus(name);
        assert!(looks_signed(&source), "{name}");
        let extracted = Edits { page_order: vec![0], purpose: Purpose::NewFile, ..Edits::default() };
        let after = Edits { merge_with: vec![corpus("text.pdf")], ..Edits::default() };
        for edits in [&extracted, &after] {
            save_with_edits(&source, &target.0, edits).unwrap();
            qpdf(&["--check", target.0.to_str().unwrap()]);
            assert!(!looks_signed(&target.0), "{name}");
        }
        let before = Edits { merge_with: vec![source.clone()], ..Edits::default() };
        save_with_edits(&corpus("text.pdf"), &target.0, &before).unwrap();
        assert!(!looks_signed(&target.0), "{name}");
    }
}

#[test]
fn on_paper_a_signature_is_still_seen() {
    let source = corpus("signed.pdf");
    let paper = Edits { purpose: Purpose::Paper, ..Edits::default() };
    let copy = scratch_with_edits(&source, &paper).unwrap();
    assert!(!has_signature(copy.path()));
    let draw = |path: &Path| {
        PopplerDocument::open(path).unwrap().render_page(0, 2.0, pdf_core::Rotation::R0).unwrap().pixels
    };
    assert!(draw(copy.path()) == draw(&source));
}

#[test]
fn the_pages_that_stay_look_the_same() {
    let target = File::new("same");
    let mut compared = 0;
    for entry in std::fs::read_dir(corpus("")).unwrap().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".pdf") || name.starts_with("local-") || name == "signed_broken.pdf" {
            continue;
        }
        let Ok(document) = PopplerDocument::open(&path) else { continue };
        let last = document.page_count() - 1;
        for purpose in [Purpose::Document, Purpose::Paper] {
            let edits = Edits { page_order: vec![last], purpose, ..Edits::default() };
            if save_with_edits(&path, &target.0, &edits).is_err() {
                continue;
            }
            let draw = |document: &PopplerDocument, page| {
                document.render_page(page, 1.0, pdf_core::Rotation::R0).unwrap().pixels
            };
            assert!(draw(&PopplerDocument::open(&target.0).unwrap(), 0) == draw(&document, last), "{name}");
            compared += 1;
        }
    }
    assert!(compared > 40, "{compared}");
}
