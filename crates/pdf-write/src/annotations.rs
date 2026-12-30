//! Writing, listing and removing annotations with lopdf.
//!
//! Input rectangles use the project-wide convention (points, top-left
//! origin, relative to the page as *displayed* — Poppler renders the crop
//! box, turned by the page's `/Rotate`); [`PageFrame`] maps them into PDF
//! space (bottom-left origin of the unrotated crop/media box).

use std::collections::HashSet;
use std::path::Path;

use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use pdf_core::{
    AnnotationId, AnnotationKind, FreeTextContent, Markup, MarkupKind, PageRect, PdfAnnotation,
    Rgb, Rotation, TextLook, TextRun,
};

use crate::rich_text::{look_from_style, runs_from_rich_text};
use crate::rotation::inherited_rotation;
use crate::text_lines::{Bounds, LineShift};
use crate::{Change, WriteError};

/// Annotation flag bit 3: print the annotation along with the page.
pub(crate) const FLAG_PRINT: i64 = 4;

/// Adds `markups` to `document` as text-markup annotations (in memory —
/// saving and verification live in the crate root).
pub(crate) fn add_markups(document: &mut Document, markups: &[Markup]) -> Result<(), WriteError> {
    // 1-based in lopdf; collect in page order for 0-based indexing.
    let pages: Vec<ObjectId> = document.get_pages().into_values().collect();

    for markup in markups {
        let &page_id = pages
            .get(markup.page)
            .ok_or(WriteError::PageOutOfBounds(markup.page))?;
        let mut annotation = build_annotation(document, page_id, markup)?;
        let appearance = document.add_object(markup_appearance(&annotation, markup.kind, markup.color));
        let mut states = Dictionary::new();
        states.set("N", Object::Reference(appearance));
        annotation.set("AP", Object::Dictionary(states));
        let annotation_id = document.add_object(annotation);
        attach_to_page(document, page_id, annotation_id)?;
    }
    Ok(())
}

/// Every annotation the editor can act on — text markup, free-text boxes
/// and stamps — in page order, then in `/Annots` order. Other kinds (links, form
/// widgets, pop-ups…) are not listed.
pub fn list_annotations(
    source: &Path,
    password: Option<&str>,
) -> Result<Vec<PdfAnnotation>, WriteError> {
    let source_file = crate::encrypt::resolve_source(source, password, source)?;
    let document =
        Document::load(source_file.path()).map_err(|error| WriteError::Load(error.to_string()))?;
    Ok(collect_annotations(&document))
}

/// [`list_annotations`] against an already-loaded document.
fn collect_annotations(document: &Document) -> Vec<PdfAnnotation> {
    let mut found = Vec::new();
    for (number, page_id) in document.get_pages() {
        let page = number.saturating_sub(1) as usize;
        let Ok(frame) = PageFrame::of(document, page_id) else {
            continue;
        };
        for id in annotation_refs(document, page_id) {
            let Ok(dictionary) = document.get_dictionary(id) else {
                continue;
            };
            let kind = match dictionary.get(b"Subtype").and_then(Object::as_name) {
                Ok(b"Highlight") => AnnotationKind::Markup(MarkupKind::Highlight),
                Ok(b"Underline") => AnnotationKind::Markup(MarkupKind::Underline),
                Ok(b"StrikeOut") => AnnotationKind::Markup(MarkupKind::StrikeOut),
                Ok(b"FreeText") => AnnotationKind::FreeText,
                Ok(b"Stamp") => AnnotationKind::Stamp,
                _ => continue,
            };
            let Some(numbers) = numbers_at(document, dictionary, b"Rect") else {
                continue;
            };
            let &[ax, ay, bx, by] = numbers.as_slice() else {
                continue;
            };
            let bounds = [ax.min(bx), ay.min(by), ax.max(bx), ay.max(by)];

            // Text markup covers its quadrilaterals — one per line fragment
            // — which is much tighter than /Rect on a multi-line passage.
            let quads = match kind {
                AnnotationKind::Markup(_) => numbers_at(document, dictionary, b"QuadPoints"),
                AnnotationKind::FreeText | AnnotationKind::Stamp => None,
            };
            let mut rects: Vec<PageRect> = quads
                .iter()
                .flat_map(|values| values.chunks_exact(8))
                .map(|quad| {
                    let xs = [quad[0], quad[2], quad[4], quad[6]];
                    let ys = [quad[1], quad[3], quad[5], quad[7]];
                    frame.to_display([
                        xs.iter().copied().fold(f64::INFINITY, f64::min),
                        ys.iter().copied().fold(f64::INFINITY, f64::min),
                        xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                        ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                    ])
                })
                .collect();
            if rects.is_empty() {
                rects.push(frame.to_display(bounds));
            }

            found.push(PdfAnnotation {
                id: AnnotationId {
                    number: id.0,
                    generation: id.1,
                },
                page,
                kind,
                rects,
                native_rect: frame.relative(bounds),
                free_text: match kind {
                    AnnotationKind::FreeText => {
                        Some(free_text_content(document, dictionary, frame.rotation()))
                    }
                    AnnotationKind::Markup(_) | AnnotationKind::Stamp => None,
                },
            });
        }
    }
    found
}

/// Font size assumed for a text box whose `/DA` names none (or 0, "auto").
const DEFAULT_FREE_TEXT_SIZE: f64 = 12.0;

/// Reads what a `/FreeText` annotation says and how: the text from
/// `/Contents`, size and colour from the `/DA` default-appearance string,
/// and the text's turn from its appearance stream's `/Matrix` (less the
/// page's own `/Rotate`, which the writer adds back). Missing pieces fall
/// back to 12pt black upright text — what viewers assume too.
fn free_text_content(
    document: &Document,
    dictionary: &Dictionary,
    page_rotation: Rotation,
) -> FreeTextContent {
    let string_at = |key: &[u8]| -> Option<&[u8]> {
        let (_, resolved) = document.dereference(dictionary.get(key).ok()?).ok()?;
        match resolved {
            Object::String(bytes, _) => Some(bytes.as_slice()),
            _ => None,
        }
    };
    let text = string_at(b"Contents")
        .map(crate::forms::decode_pdf_string)
        .unwrap_or_default()
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let declared = string_at(b"DS").map(crate::forms::decode_pdf_string).unwrap_or_default();
    let (font_size, color) = string_at(b"DA")
        .map(parse_default_appearance)
        .unwrap_or((DEFAULT_FREE_TEXT_SIZE, Rgb::new(0, 0, 0)));
    let look = look_from_style(&declared, &TextLook { color, ..TextLook::default() });
    let rich = match dictionary.get(b"RC").ok().and_then(|entry| document.dereference(entry).ok()) {
        Some((_, Object::String(bytes, _))) => Some(crate::forms::decode_pdf_string(bytes)),
        Some((_, Object::Stream(stream))) => stream
            .decompressed_content()
            .ok()
            .or_else(|| Some(stream.content.clone()))
            .map(|bytes| crate::forms::decode_pdf_string(&bytes)),
        _ => None,
    };
    let runs = rich
        .and_then(|rich| runs_from_rich_text(&rich, &text, &look))
        .unwrap_or_else(|| vec![TextRun { len: text.len(), look }]);

    // The quarter turns the appearance is drawn with: [a b c d …] is a
    // rotation, so (a, b) alone tells which.
    let matrix_turns = dictionary
        .get(b"AP")
        .ok()
        .and_then(|entry| document.dereference(entry).ok())
        .and_then(|(_, appearance)| appearance.as_dict().ok())
        .and_then(|appearance| appearance.get(b"N").ok())
        .and_then(|normal| document.dereference(normal).ok())
        .and_then(|(_, stream)| stream.as_stream().ok())
        .and_then(|stream| numbers_at(document, &stream.dict, b"Matrix"))
        .map_or(0, |matrix| match matrix.as_slice() {
            [a, b, ..] if *b > 0.5 && a.abs() < 0.5 => 1,
            [a, b, ..] if *a < -0.5 && b.abs() < 0.5 => 2,
            [a, b, ..] if *b < -0.5 && a.abs() < 0.5 => 3,
            _ => 0,
        });
    let rotation = match (matrix_turns - page_rotation.degrees() / 90).rem_euclid(4) {
        1 => Rotation::R90,
        2 => Rotation::R180,
        3 => Rotation::R270,
        _ => Rotation::R0,
    };

    FreeTextContent {
        text,
        runs,
        font_size,
        rotation,
    }
}

/// Font size and fill colour out of a `/DA` string such as
/// `/Helv 12 Tf 0.898 0.224 0.208 rg`: the operand before `Tf`, and the
/// operands of the last `rg` (RGB) or `g` (gray).
fn parse_default_appearance(bytes: &[u8]) -> (f64, Rgb) {
    let (size, color) = declared_size_and_color(bytes);
    (size.unwrap_or(DEFAULT_FREE_TEXT_SIZE), color)
}

/// The same, with no size when it says none or 0, "auto".
pub(crate) fn declared_size_and_color(bytes: &[u8]) -> (Option<f64>, Rgb) {
    let text = String::from_utf8_lossy(bytes);
    let tokens: Vec<&str> = text.split_ascii_whitespace().collect();
    let number = |index: usize| tokens.get(index).and_then(|token| token.parse::<f64>().ok());
    let channel = |value: f64| (value.clamp(0.0, 1.0) * 255.0).round() as u8;

    let mut size = None;
    let mut color = Rgb::new(0, 0, 0);
    for (index, token) in tokens.iter().enumerate() {
        match *token {
            "Tf" if index >= 1 => {
                if let Some(value) = number(index - 1).filter(|value| *value > 0.0) {
                    size = Some(value);
                }
            }
            "rg" if index >= 3 => {
                if let (Some(red), Some(green), Some(blue)) =
                    (number(index - 3), number(index - 2), number(index - 1))
                {
                    color = Rgb::new(channel(red), channel(green), channel(blue));
                }
            }
            "g" if index >= 1 => {
                if let Some(gray) = number(index - 1) {
                    color = Rgb::new(channel(gray), channel(gray), channel(gray));
                }
            }
            _ => {}
        }
    }
    (size, color)
}

/// Removes the listed annotations from `document` (in memory): each one's
/// reference leaves its page's `/Annots` — together with any pop-up that
/// belongs to it — and the objects are dropped. One that is not there fails:
/// it would stay in the file without a word.
pub(crate) fn delete_annotations(document: &mut Document, ids: &[AnnotationId]) -> Result<(), WriteError> {
    if ids.is_empty() {
        return Ok(());
    }
    let doomed: Vec<ObjectId> = ids.iter().map(|id| (id.number, id.generation)).collect();
    let pages: Vec<ObjectId> = document.get_pages().into_values().collect();
    let listed: HashSet<ObjectId> =
        pages.iter().flat_map(|&page_id| annotation_refs(document, page_id)).collect();
    if doomed.iter().any(|id| !listed.contains(id)) {
        return Err(WriteError::NotIncluded(Change::DeletedAnnotation));
    }
    for page_id in pages {
        let refs = annotation_refs(document, page_id);
        let removed: Vec<ObjectId> = refs
            .iter()
            .copied()
            .filter(|id| {
                doomed.contains(id)
                    // A pop-up names the annotation it belongs to in /Parent.
                    || document
                        .get_dictionary(*id)
                        .ok()
                        .and_then(|dictionary| dictionary.get(b"Parent").ok())
                        .and_then(|parent| parent.as_reference().ok())
                        .is_some_and(|parent| doomed.contains(&parent))
            })
            .collect();
        if removed.is_empty() {
            continue;
        }
        let kept: Vec<Object> = refs
            .into_iter()
            .filter(|id| !removed.contains(id))
            .map(Object::Reference)
            .collect();
        // Written back inline: whether /Annots was an array or a reference
        // to one, the page ends up owning exactly the surviving entries.
        let page = document
            .get_dictionary_mut(page_id)
            .map_err(|error| WriteError::Malformed(error.to_string()))?;
        if kept.is_empty() {
            page.remove(b"Annots");
        } else {
            page.set("Annots", Object::Array(kept));
        }
        for id in removed {
            document.objects.remove(&id);
        }
    }
    Ok(())
}

/// The annotation objects a page lists, in `/Annots` order (the array may
/// be inline or behind a reference; non-reference entries are skipped).
fn annotation_refs(document: &Document, page_id: ObjectId) -> Vec<ObjectId> {
    let Some(entry) = document
        .get_dictionary(page_id)
        .ok()
        .and_then(|page| page.get(b"Annots").ok())
    else {
        return Vec::new();
    };
    let Ok((_, resolved)) = document.dereference(entry) else {
        return Vec::new();
    };
    match resolved {
        Object::Array(array) => array
            .iter()
            .filter_map(|object| object.as_reference().ok())
            .collect(),
        _ => Vec::new(),
    }
}

/// Moves the links and the marks over a line of text that has moved.
pub(crate) fn shift_annotations(document: &mut Document, page_id: ObjectId, shift: &LineShift) {
    for id in annotation_refs(document, page_id) {
        let Ok(annotation) = document.get_dictionary(id) else { continue };
        let kind = match annotation.get(b"Subtype") {
            Ok(Object::Name(kind)) => kind.as_slice(),
            _ => continue,
        };
        if !matches!(kind, b"Link" | b"Highlight" | b"Underline" | b"StrikeOut" | b"Squiggly") {
            continue;
        }
        let mut moved = false;
        let mut follow = |area: &[f64]| {
            let points: Vec<_> = area.chunks_exact(2).map(|point| (point[0], point[1])).collect();
            let area = Bounds::of(&points);
            shift.follow(area).map(|area| (area, points)).inspect(|_| moved = true)
        };
        // One quadrilateral for each stretch of text it covers.
        let quads = numbers_at(document, annotation, b"QuadPoints").filter(|quads| quads.len() >= 8);
        let new_quads = quads.map(|mut quads| {
            for quad in quads.chunks_exact_mut(8) {
                let Some((Bounds([x0, y0, x1, y1]), points)) = follow(quad) else { continue };
                let Bounds([a, b, _, _]) = Bounds::of(&points);
                for (index, (x, y)) in points.into_iter().enumerate() {
                    quad[2 * index] = if x - a < 1e-3 { x0 } else { x1 };
                    quad[2 * index + 1] = if y - b < 1e-3 { y0 } else { y1 };
                }
            }
            quads
        });
        let rect = numbers_at(document, annotation, b"Rect").filter(|rect| rect.len() == 4);
        let new_rect = match &new_quads {
            Some(quads) => {
                // The same border around the text as before.
                let points = |list: &[f64]| list.chunks_exact(2).map(|point| (point[0], point[1])).collect::<Vec<_>>();
                let old = numbers_at(document, annotation, b"QuadPoints").unwrap_or_default();
                rect.map(|rect| {
                    let (old, new) = (Bounds::of(&points(&old)).0, Bounds::of(&points(quads)).0);
                    [0, 1, 2, 3].map(|side| rect[side] + new[side] - old[side])
                })
            }
            None => rect.and_then(|rect| follow(&rect)).map(|(Bounds(rect), _)| rect),
        };
        if !moved {
            continue;
        }
        let list = |values: &[f64]| Object::Array(values.iter().map(|&value| Object::Real(value as f32)).collect());
        if let Ok(annotation) = document.get_dictionary_mut(id) {
            if let Some(quads) = &new_quads {
                annotation.set("QuadPoints", list(quads));
            }
            if let Some(rect) = &new_rect {
                annotation.set("Rect", list(rect));
            }
        }
    }
}

/// The numbers of the array stored under `key`, following a reference.
fn numbers_at(document: &Document, dictionary: &Dictionary, key: &[u8]) -> Option<Vec<f64>> {
    let (_, resolved) = document.dereference(dictionary.get(key).ok()?).ok()?;
    resolved
        .as_array()
        .ok()?
        .iter()
        .map(|object| object.as_float().ok().map(f64::from))
        .collect()
}

/// The annotation `/Subtype` that draws `kind`.
fn subtype(kind: MarkupKind) -> &'static [u8] {
    match kind {
        MarkupKind::Highlight => b"Highlight",
        MarkupKind::Underline => b"Underline",
        MarkupKind::StrikeOut => b"StrikeOut",
    }
}

/// Builds the annotation dictionary for one markup.
fn build_annotation(
    document: &Document,
    page_id: ObjectId,
    markup: &Markup,
) -> Result<Dictionary, WriteError> {
    let frame = PageFrame::of(document, page_id)?;

    // QuadPoints: one quadrilateral per rectangle, each as top-left,
    // top-right, bottom-left, bottom-right *of the text as read* — the
    // de-facto (Acrobat) ordering that viewers expect. Mapping the displayed
    // corners one by one keeps that order on a rotated page, where the quad
    // is no longer upright in PDF space.
    let mut quad_points: Vec<Object> = Vec::with_capacity(markup.rects.len() * 8);
    let mut bounds: Option<(f32, f32, f32, f32)> = None;
    for rect in &markup.rects {
        let (left, right) = (rect.x, rect.x + rect.width);
        let (top, bottom) = (rect.y, rect.y + rect.height);
        for corner in [(left, top), (right, top), (left, bottom), (right, bottom)] {
            let (x, y) = frame.to_pdf(corner);
            let (x, y) = (x as f32, y as f32);
            quad_points.push(Object::Real(x));
            quad_points.push(Object::Real(y));
            bounds = Some(match bounds {
                None => (x, y, x, y),
                Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
            });
        }
    }
    let (x0, y0, x1, y1) =
        bounds.ok_or_else(|| WriteError::Malformed("markup without rectangles".into()))?;

    let mut annotation = Dictionary::new();
    annotation.set("Type", Object::Name(b"Annot".to_vec()));
    annotation.set("Subtype", Object::Name(subtype(markup.kind).to_vec()));
    annotation.set(
        "Rect",
        Object::Array(vec![
            Object::Real(x0),
            Object::Real(y0),
            Object::Real(x1),
            Object::Real(y1),
        ]),
    );
    annotation.set("QuadPoints", Object::Array(quad_points));
    annotation.set(
        "C",
        Object::Array(markup.color.components().map(Object::Real).to_vec()),
    );
    annotation.set("F", Object::Integer(FLAG_PRINT));
    Ok(annotation)
}

/// How thick an underline or a strike-through is, as a part of the height of
/// the line, and at least, in points.
const LINE_THICKNESS: f32 = 0.07;
const LEAST_THICKNESS: f32 = 0.75;

/// How a markup looks. Without this each reader would choose a look of its
/// own, and what prints through the system would not have it at all.
///
/// A highlight fills its quadrilaterals with its colour, which multiplies with
/// the page, so that the text under it stays as dark as it is. The two lines
/// fill a strip of them.
fn markup_appearance(annotation: &Dictionary, kind: MarkupKind, color: Rgb) -> Stream {
    let [red, green, blue] = color.components();
    let mut content = format!("{red} {green} {blue} rg");
    let mut resources = Dictionary::new();
    if kind == MarkupKind::Highlight {
        content.insert_str(0, "/Multiply gs ");
        let state = dictionary! { "Type" => "ExtGState", "BM" => "Multiply" };
        resources.set("ExtGState", dictionary! { "Multiply" => state });
    }
    let corners: Vec<f32> = annotation
        .get(b"QuadPoints")
        .and_then(Object::as_array)
        .map(|numbers| numbers.iter().filter_map(|number| number.as_float().ok()).collect())
        .unwrap_or_default();
    for quad in corners.chunks_exact(8) {
        // As they were written: top left, top right, bottom left, bottom right.
        let height = (quad[0] - quad[4]).hypot(quad[1] - quad[5]).max(f32::EPSILON);
        let thickness = ((height * LINE_THICKNESS).max(LEAST_THICKNESS) / height).min(1.0);
        // The part that is painted, from the bottom (0) to the top (1).
        let (low, high) = match kind {
            MarkupKind::Highlight => (0.0, 1.0),
            MarkupKind::Underline => (0.0, thickness),
            MarkupKind::StrikeOut => (0.5 - thickness / 2.0, 0.5 + thickness / 2.0),
        };
        let at = |side: usize, part: f32| {
            let (top, bottom) = (side * 2, side * 2 + 4);
            (
                quad[bottom] + (quad[top] - quad[bottom]) * part,
                quad[bottom + 1] + (quad[top + 1] - quad[bottom + 1]) * part,
            )
        };
        for ((x, y), operator) in
            [(at(0, high), "m"), (at(1, high), "l"), (at(1, low), "l"), (at(0, low), "l")]
        {
            content.push_str(&format!(" {x} {y} {operator}"));
        }
        content.push_str(" h");
    }
    content.push_str(" f");

    let mut form = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Form",
        "Resources" => resources,
    };
    // Same space as the page: the box is the annotation's own.
    if let Ok(rect) = annotation.get(b"Rect") {
        form.set("BBox", rect.clone());
    }
    Stream::new(form, content.into_bytes())
}

/// Appends `annotation_id` to the page's /Annots array, creating it when
/// absent and following an indirect reference when present.
pub(crate) fn attach_to_page(
    document: &mut Document,
    page_id: ObjectId,
    annotation_id: ObjectId,
) -> Result<(), WriteError> {
    // /Annots may be an inline array or a reference to an array object.
    let annots_ref = document
        .get_dictionary(page_id)
        .ok()
        .and_then(|page| page.get(b"Annots").ok())
        .and_then(|entry| entry.as_reference().ok());

    if let Some(array_id) = annots_ref {
        let array = document
            .get_object_mut(array_id)
            .ok()
            .and_then(|object| match object {
                Object::Array(array) => Some(array),
                _ => None,
            })
            .ok_or_else(|| WriteError::Malformed("/Annots is not an array".into()))?;
        array.push(Object::Reference(annotation_id));
        return Ok(());
    }

    let page = document
        .get_dictionary_mut(page_id)
        .map_err(|error| WriteError::Malformed(error.to_string()))?;
    match page.get_mut(b"Annots") {
        Ok(Object::Array(array)) => array.push(Object::Reference(annotation_id)),
        Ok(_) => return Err(WriteError::Malformed("/Annots is not an array".into())),
        Err(_) => page.set(
            "Annots",
            Object::Array(vec![Object::Reference(annotation_id)]),
        ),
    }
    Ok(())
}

/// Where a page's displayed box sits in PDF space, and how the page is
/// turned for display — everything needed to map a point from the displayed
/// page (top-left origin) to PDF coordinates.
#[derive(Debug, Clone)]
pub(crate) struct PageFrame {
    /// Left edge of the displayed box, in PDF coordinates.
    left: f64,
    /// *Top* edge of the displayed box, in PDF coordinates.
    top: f64,
    /// Unrotated `(width, height)` of the displayed box.
    size: (f64, f64),
    /// The page's effective `/Rotate`.
    rotation: Rotation,
}

impl PageFrame {
    /// Reads the frame of `page_id`: crop box when present, media box
    /// otherwise, plus `/Rotate` — all inheritable through the page tree.
    pub(crate) fn of(document: &Document, page_id: ObjectId) -> Result<Self, WriteError> {
        let [x0, y0, x1, y1] = displayed_box(document, page_id)?;
        let rotation = match inherited_rotation(document, page_id) {
            90 => Rotation::R90,
            180 => Rotation::R180,
            270 => Rotation::R270,
            // 0, or a value that is not a quarter turn: viewers ignore it.
            _ => Rotation::R0,
        };
        Ok(Self {
            left: x0,
            top: y1,
            size: (x1 - x0, y1 - y0),
            rotation,
        })
    }

    /// The displayed box, in PDF coordinates.
    pub(crate) fn edges(&self) -> [f64; 4] {
        [self.left, self.top - self.size.1, self.left + self.size.0, self.top]
    }

    /// The page's effective `/Rotate`.
    pub(crate) fn rotation(&self) -> Rotation {
        self.rotation
    }

    /// Maps a PDF-space rectangle (`[x0 y0 x1 y1]`, normalized) onto the
    /// displayed page — the inverse of [`Self::to_pdf`] for rectangles.
    pub(crate) fn to_display(&self, [x0, y0, x1, y1]: [f64; 4]) -> PageRect {
        let unrotated = PageRect {
            x: x0 - self.left,
            y: self.top - y1,
            width: x1 - x0,
            height: y1 - y0,
        };
        self.rotation.apply_to_rect(unrotated, self.size)
    }

    /// A PDF-space rectangle relative to the displayed box's bottom-left
    /// corner — how the rendering engine reports annotation rectangles.
    pub(crate) fn relative(&self, [x0, y0, x1, y1]: [f64; 4]) -> [f64; 4] {
        let bottom = self.top - self.size.1;
        [x0 - self.left, y0 - bottom, x1 - self.left, y1 - bottom]
    }

    /// The PDF-space bounds (`[x0 y0 x1 y1]`) of a displayed rectangle,
    /// whatever way the page is turned — an annotation's `/Rect`.
    pub(crate) fn bounds(&self, rect: PageRect) -> [f64; 4] {
        let (ax, ay) = self.to_pdf((rect.x, rect.y));
        let (bx, by) = self.to_pdf((rect.x + rect.width, rect.y + rect.height));
        [ax.min(bx), ay.min(by), ax.max(bx), ay.max(by)]
    }

    /// The `/Matrix` that makes an appearance stream read upright in a view
    /// turned by `rotation` on top of the stored page: counter-clockwise in
    /// PDF space, undoing the clockwise turn the page is displayed with.
    /// Viewers fit the turned `/BBox` onto `/Rect`, so it needs no
    /// translation.
    pub(crate) fn upright_matrix(&self, rotation: Rotation) -> Object {
        let turns = (self.rotation.degrees() + rotation.degrees()) / 90;
        let matrix: [i64; 6] = match turns % 4 {
            1 => [0, 1, -1, 0, 0, 0],
            2 => [-1, 0, 0, -1, 0, 0],
            3 => [0, -1, 1, 0, 0, 0],
            _ => [1, 0, 0, 1, 0, 0],
        };
        Object::Array(matrix.map(Object::Integer).to_vec())
    }

    /// Maps a point on the displayed page to PDF coordinates: undo the
    /// page's rotation, then flip onto the box's bottom-left origin.
    pub(crate) fn to_pdf(&self, point: (f64, f64)) -> (f64, f64) {
        let (x, y) = self.rotation.unapply_to_point(point, self.size);
        (self.left + x, self.top - y)
    }
}

/// The page's displayed box, normalized to `[x0 y0 x1 y1]`.
fn displayed_box(document: &Document, page_id: ObjectId) -> Result<[f64; 4], WriteError> {
    inherited_box(document, page_id, b"CropBox")
        .or_else(|| inherited_box(document, page_id, b"MediaBox"))
        .ok_or_else(|| WriteError::Malformed("page has no MediaBox".into()))
}

/// Left edge and *top* edge of the page's displayed box in PDF coordinates
/// (crop box when present, media box otherwise; both inheritable through
/// the page tree). Rendered top-left-origin rects are offset by these.
/// Ignores `/Rotate` — callers that take displayed geometry on a rotated
/// page want [`PageFrame`] instead.
pub(crate) fn page_box_top_left(document: &Document, page_id: ObjectId) -> Result<(f64, f64), WriteError> {
    let [x0, _y0, _x1, y1] = displayed_box(document, page_id)?;
    Ok((x0, y1))
}

/// Resolves `key` ([x0 y0 x1 y1]) on the page or, failing that, its
/// ancestors — MediaBox/CropBox inherit through /Parent in the page tree.
fn inherited_box(document: &Document, page_id: ObjectId, key: &[u8]) -> Option<[f64; 4]> {
    let mut node_id = page_id;
    // Bounded walk: cycles in /Parent chains must not hang the writer.
    for _ in 0..64 {
        let node = document.get_dictionary(node_id).ok()?;
        if let Ok(entry) = node.get(key) {
            let (_, resolved) = document.dereference(entry).ok()?;
            let array = resolved.as_array().ok()?;
            if let [a, b, c, d] = array.as_slice() {
                let mut values = [0.0f64; 4];
                for (value, object) in values.iter_mut().zip([a, b, c, d]) {
                    *value = object.as_float().ok()? as f64;
                }
                // Normalize: the spec allows corners in any order.
                return Some([
                    values[0].min(values[2]),
                    values[1].min(values[3]),
                    values[0].max(values[2]),
                    values[1].max(values[3]),
                ]);
            }
            return None;
        }
        node_id = node.get(b"Parent").ok()?.as_reference().ok()?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_appearance_yields_size_and_colour() {
        assert_eq!(
            parse_default_appearance(b"/Helv 9.5 Tf 1 0 0.2 rg"),
            (9.5, Rgb::new(255, 0, 51))
        );
        // Gray fill, operators in the other order, extra noise.
        assert_eq!(
            parse_default_appearance(b"0.5 g /F1 14 Tf 2 Tr"),
            (14.0, Rgb::new(128, 128, 128))
        );
        // Size 0 means "auto"; nothing usable means the defaults.
        assert_eq!(parse_default_appearance(b"/Helv 0 Tf"), (12.0, Rgb::new(0, 0, 0)));
        assert_eq!(parse_default_appearance(b""), (12.0, Rgb::new(0, 0, 0)));
        assert_eq!(parse_default_appearance(b"Tf rg g"), (12.0, Rgb::new(0, 0, 0)));
    }
}
