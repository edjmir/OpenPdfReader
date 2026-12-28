#!/usr/bin/env python3
"""Generates the synthetic corpus PDFs (valid, byte-exact xref offsets).

Run from anywhere: paths are relative to this script. Real-world and malformed
corpus files are collected separately; these are the minimal known-good ones.

- minimal.pdf      one 200x100pt page, left half black (pixel-assertable)
- three-pages.pdf  three pages with distinct MediaBoxes (200x100, 300x150,
                   400x200) so tests can tell pages apart by size alone
- text.pdf         two 200x100pt pages with Helvetica text for search tests:
                   page 1 "Hello world" / "hello again", page 2 "world peace"
- accents.pdf      one page, "Página pagina" / "paginado PAGINA" — pins the
                   search options (case, whole words, accents)
- split_text.pdf   one 200x100pt page whose line "Hola mundo cruel" is split
                   across three text operators (Td-spaces + a kerned TJ) —
                   pins whitespace-insensitive, multi-operator text editing
- multistream.pdf  one page whose /Contents is an array of two streams with a
                   sentence crossing the boundary (single match space)
- quote_ops.pdf    text drawn with the ' and " show operators
- ligature.pdf     /ToUnicode maps a byte to the fi ligature (U+FB01) with a
                   tiny charset — pins fold-matching and encode rejection
- compact_cmap.pdf Elsevier-style ToUnicode with `>>def` (no space), which
                   breaks lopdf's CMap parse — pins the normalization pass
- referenced_font.pdf /Resources /Font is an indirect reference (journal
                   style) + tiny charset — pins fallback-font registration
- system_font.pdf  p1 names OpenSans-Bold (embed the real system font),
                   p2 an impossible font (base-14 path); 9.5pt size kept
- multi_font.pdf   four runs, three /BaseFonts on ONE page — pins distinct
                   substitute resource names and one-embed-per-font
- images.pdf       a 2x2 photo in a wide 4:1 frame on p1 (pins aspect-safe
                   padding) plus a logo object drawn on BOTH pages (pins the
                   shared-image warning)
- xobject_text.pdf text inside Form XObjects: a private one (own font) and
                   one shared by two pages (edit reaches / edit refused)
- undecodable.pdf  a subset TrueType font without /Encoding or /ToUnicode
                   next to a normal font — pins the "unreadable font" signal
- repeated_text.pdf the same phrase on two lines — pins anchor-based
                   occurrence disambiguation for text edits
- outline.pdf      three 200x100pt pages with a two-level outline:
                   "Chapter 1" -> p1, "Chapter 2" -> p2, and nested
                   "Section 2.1" -> p3 via a *named* destination (exercises
                   name resolution through the catalog /Dests dictionary)
- inherited.pdf    a *nested* page tree whose pages inherit MediaBox/Rotate
                   from ancestor nodes: p1 inherits 300x150 + Rotate 90 from
                   an intermediate Pages node, p2 overrides the MediaBox
                   (400x200) but inherits the rotation, p3 inherits 200x100
                   from the root (exercises attribute materialization when
                   the tree gets flattened, e.g. by page reordering)
- scan.pdf         the OCR-candidate detector's fixture: p1 draws a raster
                   image and has no text (a "scan"), p2 has Helvetica text,
                   p3 is entirely blank (no text, no image — NOT a scan)
- links.pdf        every kind of link, on a 200x100 page 1: XYZ (with a point,
                   with only a top, with neither), Fit, FitH, a *named*
                   destination, a named destination that does not exist, a URI
                   and a Launch action (not followable);
                   page 3 has a black 40x20 box at top-left (20,70) for
                   region-render checks; page 4 is /Rotate 90 (anchors on a
                   sideways page are not placeable)
- encrypted.pdf    text.pdf encrypted with AES-256 (user password "secret",
                   owner password "owner") via the qpdf CLI — the password
                   prompt's fixture. Regenerated only when qpdf is present;
                   the produced file is checked in so tests never need qpdf.
"""

import os
import shutil
import subprocess

HERE = os.path.dirname(os.path.abspath(__file__))

# Passwords baked into encrypted.pdf; tests know these.
ENCRYPTED_USER_PASSWORD = "secret"
ENCRYPTED_OWNER_PASSWORD = "owner"


def build_pdf(objects: list[bytes]) -> bytes:
    out = bytearray(b"%PDF-1.4\n")
    offsets = []
    for number, body in enumerate(objects, start=1):
        offsets.append(len(out))
        out += str(number).encode() + b" 0 obj\n" + body + b"\nendobj\n"
    xref_pos = len(out)
    out += b"xref\n0 " + str(len(objects) + 1).encode() + b"\n"
    out += b"0000000000 65535 f \n"
    for offset in offsets:
        out += ("%010d 00000 n \n" % offset).encode()
    out += b"trailer\n<< /Size " + str(len(objects) + 1).encode() + b" /Root 1 0 R >>\n"
    out += b"startxref\n" + str(xref_pos).encode() + b"\n%%EOF\n"
    return bytes(out)


def stream_obj(stream: bytes) -> bytes:
    return (
        b"<< /Length " + str(len(stream)).encode() + b" >>\nstream\n"
        + stream + b"endstream"
    )


def minimal() -> bytes:
    return build_pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>",
        stream_obj(b"0 0 0 rg\n0 0 100 100 re f\n"),
    ])


def three_pages() -> bytes:
    boxes = [(200, 100), (300, 150), (400, 200)]
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>",
    ]
    for width, height in boxes:
        objects.append(
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 "
            + f"{width} {height}".encode() + b"] >>"
        )
    return build_pdf(objects)


def text_pages() -> bytes:
    font = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"
    page_template = (
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] "
        b"/Resources << /Font << /F1 7 0 R >> >> /Contents %d 0 R >>"
    )
    stream1 = b"BT /F1 12 Tf 20 60 Td (Hello world) Tj 0 -20 Td (hello again) Tj ET\n"
    stream2 = b"BT /F1 12 Tf 20 60 Td (world peace) Tj ET\n"
    return build_pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        page_template % 5,
        page_template % 6,
        stream_obj(stream1),
        stream_obj(stream2),
        font,
    ])


def accents() -> bytes:
    """Four spellings of one word, for the search match options."""
    stream = (
        "BT /F1 12 Tf 20 60 Td (P\u00e1gina pagina) Tj "
        "0 -20 Td (paginado PAGINA) Tj ET\n"
    ).encode("latin-1")
    return build_pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] "
        b"/Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        stream_obj(stream),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica "
        b"/Encoding /WinAnsiEncoding >>",
    ])


def split_text() -> bytes:
    """A page whose line "Hola mundo cruel" is split across three text
    operators — two `Tj` with `Td`-created spaces (no space glyph) and a
    kerned `TJ` — to exercise whitespace-insensitive, multi-operator text
    replacement (real PDFs rarely store a line as one clean string)."""
    font = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"
    stream = (
        b"BT /F1 12 Tf 20 60 Td (Hola) Tj 30 0 Td (mundo) Tj "
        b"40 0 Td [(cr) -20 (uel)] TJ ET\n"
    )
    return build_pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] "
        b"/Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        stream_obj(stream),
        font,
    ])


def multistream() -> bytes:
    """A page whose /Contents is an ARRAY of two streams, with a sentence
    crossing the stream boundary — pins that the whole array is a single
    match space for text editing (lopdf concatenates it; PDF 32000 puts
    stream splits between tokens)."""
    font = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"
    first = b"BT /F1 12 Tf 20 60 Td (First part) Tj\n"
    second = b"30 0 Td (second part) Tj ET\n"
    return build_pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] "
        b"/Resources << /Font << /F1 6 0 R >> >> /Contents [4 0 R 5 0 R] >>",
        stream_obj(first),
        stream_obj(second),
        font,
    ])


def quote_ops() -> bytes:
    """Text drawn with the ' and \" show operators (show-text-on-next-line,
    common in word-processor output) — pins that text editing sees them.
    The \" operator's aw/ac spacing operands must survive a replacement."""
    font = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"
    stream = (
        b"BT /F1 12 Tf 14 TL 20 80 Td (First line) Tj\n"
        b"(second via quote) '\n"
        b"1 0 (third via dq) \"\n"
        b"ET\n"
    )
    return build_pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] "
        b"/Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        stream_obj(stream),
        font,
    ])


def ligature() -> bytes:
    """A font whose /ToUnicode CMap maps byte 0x66 to U+FB01 (the fi
    ligature) and a handful of letters to themselves — the page shows
    "(fi)nal word" as a ligature glyph. Pins fold-matching (an ASCII "fi"
    selection must match the ligature) and, because the CMap's charset is
    tiny, doubles as the "font can't encode new chars" fixture."""
    cmap = (
        b"/CIDInit /ProcSet findresource begin\n"
        b"12 dict begin\n"
        b"begincmap\n"
        b"/CMapName /Custom def\n"
        b"1 begincodespacerange\n<00> <FF>\nendcodespacerange\n"
        b"9 beginbfchar\n"
        b"<20> <0020>\n"
        b"<61> <0061>\n"  # a
        b"<64> <0064>\n"  # d
        b"<66> <FB01>\n"  # byte 'f' draws the fi ligature
        b"<6c> <006c>\n"  # l
        b"<6e> <006e>\n"  # n
        b"<6f> <006f>\n"  # o
        b"<72> <0072>\n"  # r
        b"<77> <0077>\n"  # w
        b"endbfchar\n"
        b"endcmap\n"
        b"CMapName currentdict /CMap defineresource pop\n"
        b"end\nend\n"
    )
    font = (
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica "
        b"/ToUnicode 5 0 R >>"
    )
    # Byte 0x66 ('f') decodes to U+FB01: the page text reads "final word"
    # with an fi ligature.
    stream = b"BT /F1 12 Tf 20 60 Td (fnal word) Tj ET\n"
    return build_pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] "
        b"/Resources << /Font << /F1 6 0 R >> >> /Contents 4 0 R >>",
        stream_obj(stream),
        stream_obj(cmap),
        font,
    ])


def compact_cmap() -> bytes:
    """Elsevier-style compact ToUnicode CMap: `/CIDSystemInfo<<...>>def`
    with NO space between `>>` and `def` (plus no-space hex pairs) — this
    exact style silently breaks lopdf's CMap parser, so the editor
    normalizes such streams in memory (`normalize_tounicode_streams`).
    The show bytes are non-ASCII codes (0x01..) so the StandardEncoding
    fallback decodes to nothing — pinning that the raw file is unmatchable
    and only the normalization makes "cool data" editable."""
    cmap = (
        b"/CIDInit/ProcSet findresource begin\n"
        b"12 dict begin begincmap\n"
        b"/CMapName/Adobe-Identity-UCS def\n"
        b"/CIDSystemInfo<</Registry(Adobe)/Ordering(UCS)/Supplement 0>>def\n"
        b"/CMapType 2 def\n"
        b"1 begincodespacerange\n<00><FF>\nendcodespacerange\n"
        b"8 beginbfchar\n"
        b"<01><0063>\n"  # c
        b"<02><006f>\n"  # o
        b"<03><006c>\n"  # l
        b"<04><0020>\n"  # space
        b"<05><0064>\n"  # d
        b"<06><0061>\n"  # a
        b"<07><0074>\n"  # t
        b"<08><0073>\n"  # s
        b"endbfchar\nendcmap\n"
        b"CMapName currentdict/CMap defineresource pop\nend end\n"
    )
    # /Widths matter: without them every glyph advances 0pt, characters
    # overlap and Poppler's extractor drops the "duplicates".
    font = (
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica "
        b"/FirstChar 1 /LastChar 8 "
        b"/Widths [500 500 500 500 500 500 500 500] "
        b"/ToUnicode 5 0 R >>"
    )
    # "cool data" in the custom codes: c=01 o=02 l=03 sp=04 d=05 a=06 t=07.
    stream = b"BT /F1 12 Tf 20 60 Td (\x01\x02\x02\x03\x04\x05\x06\x07\x06) Tj ET\n"
    return build_pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] "
        b"/Resources << /Font << /F1 6 0 R >> >> /Contents 4 0 R >>",
        stream_obj(stream),
        stream_obj(cmap),
        font,
    ])


def referenced_font() -> bytes:
    """A page whose /Resources /Font is a REFERENCE to a dictionary object
    (Elsevier-style — most journal PDFs do this) and whose font has a tiny
    ToUnicode charset. Pins that the fallback-font path can register its
    substitute font through the reference (it used to reject it, so edits
    validated fine but saving failed)."""
    cmap = (
        b"/CIDInit /ProcSet findresource begin\n"
        b"12 dict begin\nbegincmap\n"
        b"/CMapName /Custom def\n/CMapType 2 def\n"
        b"1 begincodespacerange\n<00> <FF>\nendcodespacerange\n"
        b"5 beginbfchar\n"
        b"<01> <0064>\n"  # d
        b"<02> <0061>\n"  # a
        b"<03> <0074>\n"  # t
        b"<04> <006F>\n"  # o
        b"<05> <0073>\n"  # s
        b"endbfchar\nendcmap\n"
        b"CMapName currentdict /CMap defineresource pop\nend\nend\n"
    )
    font = (
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica "
        b"/FirstChar 1 /LastChar 5 /Widths [500 500 500 500 500] "
        b"/ToUnicode 6 0 R >>"
    )
    # "datos": d=01 a=02 t=03 o=04 s=05.
    stream = b"BT /F1 12 Tf 20 60 Td (\x01\x02\x03\x04\x05) Tj ET\n"
    return build_pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] "
        b"/Resources << /Font 7 0 R >> /Contents 4 0 R >>",
        stream_obj(stream),
        font,
        stream_obj(cmap),
        b"<< /F1 5 0 R >>",  # the referenced /Font dictionary
    ])


def system_font() -> bytes:
    """Two pages exercising the system-font upgrade of the fallback path,
    both with tiny ToUnicode charsets (so a replacement outside them needs
    the substitute font) and a FRACTIONAL font size (9.5) that the
    substitute must preserve. Page 1 names /ABCDEF+OpenSans-Bold (a font
    developers commonly have installed; the test skips if absent) — the
    substitute should be the real embedded Open Sans Bold. Page 2 names a
    font that cannot exist, so the substitute must be base-14 Helvetica."""
    def cmap() -> bytes:
        return (
            b"/CIDInit /ProcSet findresource begin\n"
            b"12 dict begin\nbegincmap\n"
            b"/CMapName /Custom def\n/CMapType 2 def\n"
            b"1 begincodespacerange\n<00> <FF>\nendcodespacerange\n"
            b"5 beginbfchar\n"
            b"<01> <0064>\n"  # d
            b"<02> <0061>\n"  # a
            b"<03> <0074>\n"  # t
            b"<04> <006F>\n"  # o
            b"<05> <0073>\n"  # s
            b"endbfchar\nendcmap\n"
            b"CMapName currentdict /CMap defineresource pop\nend\nend\n"
        )

    def font(base: bytes, cmap_ref: bytes) -> bytes:
        return (
            b"<< /Type /Font /Subtype /TrueType /BaseFont /" + base +
            b" /FirstChar 1 /LastChar 5 /Widths [500 500 500 500 500] "
            b"/ToUnicode " + cmap_ref + b" >>"
        )

    page = (
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] "
        b"/Resources << /Font << /F1 %d 0 R >> >> /Contents %d 0 R >>"
    )
    # "datos" at a fractional 9.5pt size.
    stream = b"BT /F1 9.5 Tf 20 60 Td (\x01\x02\x03\x04\x05) Tj ET\n"
    return build_pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        page % (7, 5),
        page % (8, 6),
        stream_obj(stream),
        stream_obj(stream),
        font(b"ABCDEF+OpenSans-Bold", b"9 0 R"),
        font(b"AAAAAA+NoSuchFontQx7", b"10 0 R"),
        stream_obj(cmap()),
        stream_obj(cmap()),
    ])


def multi_font() -> bytes:
    """Four runs on ONE page across three distinct /BaseFonts, each with a
    tiny ToUnicode charset (so every replacement needs a substitute) and a
    fractional 9.5pt size. Pins two things at once: that several substitute
    fonts coexist on a page under distinct resource names (they used to
    share one name, so the last font silently retypefaced the earlier
    edits), and that a font used by two runs is embedded only once.

    Charsets are disjoint so each run's decoded text is unique in the folded
    haystack and edits target it without needing an anchor."""

    def cmap(pairs: list[tuple[int, int]]) -> bytes:
        body = b"".join(
            b"<%02X> <%04X>\n" % (code, uni) for code, uni in pairs
        )
        return (
            b"/CIDInit /ProcSet findresource begin\n"
            b"12 dict begin\nbegincmap\n"
            b"/CMapName /Custom def\n/CMapType 2 def\n"
            b"1 begincodespacerange\n<00> <FF>\nendcodespacerange\n"
            + str(len(pairs)).encode() + b" beginbfchar\n" + body +
            b"endbfchar\nendcmap\n"
            b"CMapName currentdict /CMap defineresource pop\nend\nend\n"
        )

    def font(base: bytes, cmap_ref: int, count: int) -> bytes:
        widths = b" ".join(b"500" for _ in range(count))
        return (
            b"<< /Type /Font /Subtype /TrueType /BaseFont /" + base +
            b" /FirstChar 1 /LastChar " + str(count).encode() +
            b" /Widths [" + widths + b"] "
            b"/ToUnicode " + str(cmap_ref).encode() + b" 0 R >>"
        )

    # Codes 1.. map to the letters of each run's own word.
    datos = [(1, 0x64), (2, 0x61), (3, 0x74), (4, 0x6F), (5, 0x73)]   # d a t o s
    libro = [(1, 0x6C), (2, 0x69), (3, 0x62), (4, 0x72), (5, 0x6F)]   # l i b r o
    papel = [(1, 0x70), (2, 0x61), (3, 0x65), (4, 0x6C)]              # p a e l
    stream = (
        b"BT /F1 9.5 Tf 20 90 Td (\x01\x02\x03\x04\x05) Tj ET\n"      # datos
        b"BT /F2 9.5 Tf 20 65 Td (\x01\x02\x03\x04\x05) Tj ET\n"      # libro
        b"BT /F3 9.5 Tf 20 40 Td (\x01\x02\x01\x03\x04) Tj ET\n"      # papel
        b"BT /F1 9.5 Tf 20 15 Td (\x05\x04\x03\x02) Tj ET\n"          # sota
    )
    return build_pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 120] "
        b"/Resources << /Font << /F1 5 0 R /F2 6 0 R /F3 7 0 R >> >> "
        b"/Contents 4 0 R >>",
        stream_obj(stream),
        font(b"ABCDEF+OpenSans-Bold", 8, 5),
        font(b"ABCDEF+DejaVuSans", 9, 5),
        font(b"AAAAAA+NoSuchFontQx7", 10, 4),
        stream_obj(cmap(datos)),
        stream_obj(cmap(libro)),
        stream_obj(cmap(papel)),
    ])


def images() -> bytes:
    """Two pages exercising image replacement. A 2x2 RGB "photo" is drawn
    once on page 1 inside a WIDE frame (160x40pt, aspect 4:1 — pins that a
    replacement is padded rather than stretched), and a separate 1x1 "logo"
    is drawn on BOTH pages from a single object (pins the shared-image
    warning: swapping it changes every page)."""
    photo = bytes([255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 0])  # 2x2 RGB
    logo = bytes([0, 0, 0])                                        # 1x1 RGB

    def image_obj(data: bytes, width: int, height: int) -> bytes:
        return (
            b"<< /Type /XObject /Subtype /Image /Width " + str(width).encode() +
            b" /Height " + str(height).encode() +
            b" /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length "
            + str(len(data)).encode() + b" >>\nstream\n" + data + b"\nendstream"
        )

    # `cm` maps the unit square onto the frame: width 0 0 height x y cm.
    page1 = (
        b"q 160 0 0 40 20 140 cm /Photo Do Q\n"
        b"q 30 0 0 30 20 20 cm /Logo Do Q\n"
    )
    page2 = b"q 30 0 0 30 20 20 cm /Logo Do Q\n"
    return build_pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] "
        b"/Resources << /XObject << /Photo 7 0 R /Logo 8 0 R >> >> "
        b"/Contents 5 0 R >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] "
        b"/Resources << /XObject << /Logo 8 0 R >> >> /Contents 6 0 R >>",
        stream_obj(page1),
        stream_obj(page2),
        image_obj(photo, 2, 2),
        image_obj(logo, 1, 1),
    ])


def xobject_text() -> bytes:
    """Text inside Form XObjects: page 1 draws a *private* XObject (with its
    own /Resources font, "Inside box") and both pages draw a *shared* one
    ("Shared header") — pins that text editing reaches XObject text and
    refuses to edit an XObject reachable from several pages."""

    def form(stream: bytes, resources: bytes) -> bytes:
        return (
            b"<< /Type /XObject /Subtype /Form /BBox [0 0 200 100] "
            b"/Resources " + resources + b" /Length "
            + str(len(stream)).encode()
            + b" >>\nstream\n" + stream + b"endstream"
        )

    helvetica = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"
    times = b"<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman >>"
    return build_pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] "
        b"/Resources << /Font << /F1 9 0 R >> "
        b"/XObject << /Priv 5 0 R /Hdr 6 0 R >> >> /Contents 7 0 R >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] "
        b"/Resources << /XObject << /Hdr 6 0 R >> >> /Contents 8 0 R >>",
        form(
            b"BT /FX 12 Tf 10 30 Td (Inside box) Tj ET\n",
            b"<< /Font << /FX 10 0 R >> >>",
        ),
        form(
            b"BT /F1 10 Tf 10 88 Td (Shared header) Tj ET\n",
            b"<< /Font << /F1 9 0 R >> >>",
        ),
        stream_obj(b"BT /F1 12 Tf 20 60 Td (Page one text) Tj ET\n/Priv Do\n/Hdr Do\n"),
        stream_obj(b"/Hdr Do\n"),
        helvetica,
        times,
    ])


def undecodable() -> bytes:
    """A page mixing a normal font with a subset-prefixed TrueType font that
    has neither /Encoding nor /ToUnicode — lopdf can only guess its bytes,
    so a failed match on this page should report "unreadable font" instead
    of a generic not-found."""
    good = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"
    bad = b"<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Fake >>"
    stream = (
        b"BT /F1 12 Tf 20 60 Td (Good text) Tj "
        b"/FX 12 Tf 0 -20 Td (mystery) Tj ET\n"
    )
    return build_pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] "
        b"/Resources << /Font << /F1 5 0 R /FX 6 0 R >> >> /Contents 4 0 R >>",
        stream_obj(stream),
        good,
        bad,
    ])


def repeated_text() -> bytes:
    """The same phrase on two lines ("magic word here" at y=80, "magic word
    again" at y=40) — pins that a text edit's selection anchor picks the
    occurrence the user actually selected, not just the first one."""
    font = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"
    stream = (
        b"BT /F1 12 Tf 20 80 Td (magic word here) Tj "
        b"0 -40 Td (magic word again) Tj ET\n"
    )
    return build_pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] "
        b"/Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        stream_obj(stream),
        font,
    ])


def outline() -> bytes:
    page = b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] >>"
    return build_pdf([
        b"<< /Type /Catalog /Pages 2 0 R /Outlines 6 0 R /Dests 10 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>",
        page,
        page,
        page,
        b"<< /Type /Outlines /First 7 0 R /Last 8 0 R /Count 3 >>",
        b"<< /Title (Chapter 1) /Parent 6 0 R /Next 8 0 R "
        b"/Dest [3 0 R /XYZ null null null] >>",
        b"<< /Title (Chapter 2) /Parent 6 0 R /Prev 7 0 R "
        b"/First 9 0 R /Last 9 0 R /Count 1 "
        b"/Dest [4 0 R /XYZ null null null] >>",
        b"<< /Title (Section 2.1) /Parent 8 0 R /Dest /sec21 >>",
        b"<< /sec21 [5 0 R /XYZ null null null] >>",
    ])


def links() -> bytes:
    def link(rect: str, action: bytes) -> bytes:
        return (
            b"<< /Type /Annot /Subtype /Link /Rect [" + rect.encode()
            + b"] /Border [0 0 0] " + action + b" >>"
        )

    box = stream_obj(b"0 0 0 rg 20 10 40 20 re f\n")
    return build_pdf([
        # 1 catalog (with the name tree the named link resolves through)
        b"<< /Type /Catalog /Pages 2 0 R /Dests 16 0 R >>",
        # 2
        b"<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R] /Count 4 >>",
        # 3 page 1, carrying ten links
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] "
        b"/Annots [7 0 R 8 0 R 9 0 R 10 0 R 11 0 R 12 0 R 13 0 R 14 0 R 15 0 R 19 0 R] >>",
        # 4 page 2
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] >>",
        # 5 page 3 (a black box to look for)
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 18 0 R >>",
        # 6 page 4, turned
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Rotate 90 "
        b"/Annots [17 0 R] >>",
        # 7..15 the links of page 1
        link("10 70 60 90", b"/Dest [4 0 R /XYZ 30 40 null]"),
        link("70 70 120 90", b"/A << /S /GoTo /D /acro >>"),
        link("130 70 190 90", b"/A << /S /URI /URI (https://example.org/a?b=1) >>"),
        link("10 40 60 60", b"/Dest [4 0 R /Fit]"),
        link("70 40 120 60", b"/Dest [5 0 R /FitH 25]"),
        link("130 40 190 60", b"/Dest [4 0 R /XYZ null null null]"),
        link("10 10 60 30", b"/A << /S /Launch /F (other.pdf) >>"),
        link("70 10 120 30", b"/Dest [6 0 R /XYZ 10 20 null]"),
        link("130 10 190 30", b"/Dest [4 0 R /XYZ null 70 null]"),
        # 16 the named destination
        b"<< /acro [5 0 R /XYZ 20 50 null] >>",
        # 17 the link on the turned page
        link("10 10 50 40", b"/Dest [3 0 R /Fit]"),
        # 18 content of page 3
        box,
        # 19 a thin strip down the right edge leading to a named
        # destination nobody defined (a glossary entry never printed)
        link("193 0 200 100", b"/A << /S /GoTo /D (nowhere) >>"),
    ])


def inherited() -> bytes:
    return build_pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 3 /MediaBox [0 0 200 100] >>",
        b"<< /Type /Pages /Parent 2 0 R /Kids [4 0 R 5 0 R] /Count 2 "
        b"/MediaBox [0 0 300 150] /Rotate 90 >>",
        b"<< /Type /Page /Parent 3 0 R >>",
        b"<< /Type /Page /Parent 3 0 R /MediaBox [0 0 400 200] >>",
        b"<< /Type /Page /Parent 2 0 R >>",
    ])


def scan() -> bytes:
    # 2x2 raw RGB image, scaled to cover the whole 200x100 page.
    image = bytes([255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 0])
    image_obj = (
        b"<< /Type /XObject /Subtype /Image /Width 2 /Height 2 "
        b"/ColorSpace /DeviceRGB /BitsPerComponent 8 /Length "
        + str(len(image)).encode()
        + b" >>\nstream\n" + image + b"\nendstream"
    )
    return build_pdf([
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] "
        b"/Resources << /XObject << /Im0 7 0 R >> >> /Contents 6 0 R >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] "
        b"/Resources << /Font << /F1 9 0 R >> >> /Contents 8 0 R >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] >>",
        stream_obj(b"q 200 0 0 100 0 0 cm /Im0 Do Q\n"),
        image_obj,
        stream_obj(b"BT /F1 12 Tf 20 60 Td (Searchable text) Tj ET\n"),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ])


def form_xobject(stream: bytes) -> bytes:
    return (
        b"<< /Type /XObject /Subtype /Form /BBox [0 0 20 20] /Length "
        + str(len(stream)).encode()
        + b" >>\nstream\n"
        + stream
        + b"endstream"
    )


def form() -> bytes:
    # An AcroForm with a text field ("fullname" = "World"), a checkbox
    # ("subscribe", Off; on-state "Yes"), and a radio group ("gender", value
    # /M) with two options: widget 10 (on-state "M", selected) and widget 11
    # (on-state "F"). The form-fill tests read and write these; the /AP /N
    # keys pin on-state detection, and the shared 7/8 streams are the on/off
    # appearances.
    return build_pdf([
        b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 5 0 R 9 0 R] "
        b"/NeedAppearances false /DR << /Font << /Helv 6 0 R >> >> >> >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] "
        b"/Annots [4 0 R 5 0 R 10 0 R 11 0 R] >>",
        b"<< /FT /Tx /T (fullname) /V (World) /Rect [20 60 180 80] "
        b"/Subtype /Widget /Type /Annot /P 3 0 R /F 4 >>",
        b"<< /FT /Btn /T (subscribe) /V /Off /AS /Off /Rect [20 20 40 40] "
        b"/Subtype /Widget /Type /Annot /P 3 0 R /F 4 "
        b"/AP << /N << /Yes 7 0 R /Off 8 0 R >> >> >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        form_xobject(b"0 0 20 20 re f\n"),  # /Yes (and radio-on) appearance
        form_xobject(b""),  # /Off appearance (empty)
        # Radio group field + its two option widgets.
        b"<< /FT /Btn /Ff 32768 /T (gender) /V /M /Kids [10 0 R 11 0 R] >>",
        b"<< /Subtype /Widget /Type /Annot /Parent 9 0 R /Rect [20 5 32 17] "
        b"/AS /M /AP << /N << /M 7 0 R /Off 8 0 R >> >> /P 3 0 R >>",
        b"<< /Subtype /Widget /Type /Annot /Parent 9 0 R /Rect [50 5 62 17] "
        b"/AS /Off /AP << /N << /F 7 0 R /Off 8 0 R >> >> /P 3 0 R >>",
    ])


def main() -> None:
    for name, data in [
        ("minimal.pdf", minimal()),
        ("three-pages.pdf", three_pages()),
        ("text.pdf", text_pages()),
        ("accents.pdf", accents()),
        ("split_text.pdf", split_text()),
        ("multistream.pdf", multistream()),
        ("quote_ops.pdf", quote_ops()),
        ("ligature.pdf", ligature()),
        ("compact_cmap.pdf", compact_cmap()),
        ("referenced_font.pdf", referenced_font()),
        ("system_font.pdf", system_font()),
        ("multi_font.pdf", multi_font()),
        ("images.pdf", images()),
        ("xobject_text.pdf", xobject_text()),
        ("undecodable.pdf", undecodable()),
        ("repeated_text.pdf", repeated_text()),
        ("outline.pdf", outline()),
        ("links.pdf", links()),
        ("inherited.pdf", inherited()),
        ("scan.pdf", scan()),
        ("form.pdf", form()),
    ]:
        path = os.path.join(HERE, name)
        with open(path, "wb") as handle:
            handle.write(data)
        print(f"wrote {name}: {len(data)} bytes")

    write_encrypted()


def write_encrypted() -> None:
    """Encrypts text.pdf into encrypted.pdf with AES-256 via qpdf.

    Skipped (with a note) when qpdf is not installed — the checked-in file
    stays as is, so the test suite never depends on qpdf being present.
    """
    if shutil.which("qpdf") is None:
        print("skipped encrypted.pdf: qpdf not found (keeping the checked-in copy)")
        return
    source = os.path.join(HERE, "text.pdf")
    target = os.path.join(HERE, "encrypted.pdf")
    if os.path.exists(target):
        os.remove(target)
    subprocess.run(
        [
            "qpdf",
            "--encrypt",
            ENCRYPTED_USER_PASSWORD,
            ENCRYPTED_OWNER_PASSWORD,
            "256",
            "--",
            source,
            target,
        ],
        check=True,
    )
    print(f"wrote encrypted.pdf: {os.path.getsize(target)} bytes")


if __name__ == "__main__":
    main()
