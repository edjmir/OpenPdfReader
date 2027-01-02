#!/usr/bin/env python3
"""Generates the damaged PDFs of `broken/`, each wrong in one way.

Nothing here comes from a real document. The `robustness.rs` tests of pdf-write
and pdf-render open them all: a clear error is right, and so is opening them;
a crash or a hang is not. Files that only hang Poppler are not here: reading
them needs a process that can be stopped (#51).
"""

import os
import random
import zlib

HERE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "broken")


def pdf(objects: dict[int, bytes], root: int = 1, extra: bytes = b"") -> bytes:
    out = bytearray(b"%PDF-1.7\n")
    offsets = {}
    for number, body in sorted(objects.items()):
        offsets[number] = len(out)
        out += b"%d 0 obj\n" % number + body + b"\nendobj\n"
    start = len(out)
    size = max(objects) + 1
    out += b"xref\n0 %d\n0000000000 65535 f \n" % size
    for number in range(1, size):
        if number in offsets:
            out += b"%010d 00000 n \n" % offsets[number]
        else:
            out += b"0000000000 65535 f \n"
    out += b"trailer\n<</Size %d/Root %d 0 R%s>>\nstartxref\n%d\n%%%%EOF\n" % (size, root, extra, start)
    return bytes(out)


def stream(data: bytes, entries: bytes = b"", length: int | None = None) -> bytes:
    length = len(data) if length is None else length
    return b"<<%s/Length %d>>\nstream\n" % (entries, length) + data + b"\nendstream"


def packed(data: bytes, entries: bytes = b"") -> bytes:
    return stream(zlib.compress(data, 9), entries + b"/Filter/FlateDecode")


TEXT = b"BT /F 12 Tf 20 50 Td (Hello world) Tj ET"


def page(content: bytes = TEXT, box: bytes = b"[0 0 200 100]", resources: bytes = b"", entries: bytes = b""):
    """One page with Helvetica text: 1 catalog, 2 pages, 3 page, 4 content, 5 font."""
    return {
        1: b"<</Type/Catalog/Pages 2 0 R>>",
        2: b"<</Type/Pages/Kids[3 0 R]/Count 1>>",
        3: b"<</Type/Page/Parent 2 0 R/MediaBox%s/Resources<</Font<</F 5 0 R>>%s>>/Contents 4 0 R%s>>"
        % (box, resources, entries),
        4: packed(content),
        5: b"<</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding/WinAnsiEncoding>>",
    }


def changed(objects: dict[int, bytes], **more: bytes) -> dict[int, bytes]:
    return objects | {int(name[1:]): body for name, body in more.items()}


def form(content: bytes, inner: int) -> bytes:
    resources = b"/Resources<</XObject<</X %d 0 R>>>>" % inner
    return packed(content, b"/Type/XObject/Subtype/Form/BBox[0 0 200 100]" + resources)


def index_stream(widths: bytes) -> bytes:
    """A file whose index is a stream, with fields as wide as `widths` says."""
    out = bytearray(b"%PDF-1.7\n")
    for number, body in sorted(page().items()):
        out += b"%d 0 obj\n" % number + body + b"\nendobj\n"
    start = len(out)
    out += b"6 0 obj\n" + stream(b"\0" * 28, b"/Type/XRef/Size 7/Root 1 0 R/W" + widths) + b"\nendobj\n"
    out += b"startxref\n%d\n%%%%EOF\n" % start
    return bytes(out)


def files() -> dict[str, bytes]:
    whole = pdf(page())
    table = whole.index(b"xref\n0")
    image = b"/Type/XObject/Subtype/Image/ColorSpace/DeviceRGB/BitsPerComponent 8"
    draws = page(b"q 100 0 0 50 0 0 cm /X Do Q", resources=b"/XObject<</X 6 0 R>>")
    truetype = (
        b"<</Type/Font/Subtype/TrueType/BaseFont/ABCDEF+Broken/FirstChar 72/LastChar 72/Widths[600]"
        b"/Encoding/WinAnsiEncoding/FontDescriptor 6 0 R>>"
    )
    descriptor = (
        b"<</Type/FontDescriptor/FontName/ABCDEF+Broken/Flags 32/FontBBox[0 0 1000 1000]/ItalicAngle 0"
        b"/Ascent 800/Descent -200/CapHeight 700/StemV 80/FontFile2 7 0 R>>"
    )
    # A table directory that promises tables far beyond the end.
    font = b"\0\1\0\0\0\4\0\x40\0\2\0\0" + b"".join(
        tag + b"\0\0\0\0\x7f\xff\xff\xf0\x7f\xff\xff\xff" for tag in (b"cmap", b"glyf", b"head", b"loca")
    )
    composite = b"<</Type/Font/Subtype/Type0/BaseFont/A/Encoding/Identity-H/DescendantFonts[5 0 R]>>"
    fields = b"<</Type/Catalog/Pages 2 0 R/AcroForm<</Fields[6 0 R]>>>>"
    outlines = b"<</Type/Catalog/Pages 2 0 R/Outlines 6 0 R>>"
    return {
        "empty": b"",
        "only_header": b"%PDF-1.7\n",
        "garbage": b"%PDF-1.7\n" + random.Random(68).randbytes(4096),
        "truncated_stream": whole[: whole.index(b"stream\n") + 20],
        "truncated_index": whole[: table + 40],
        "no_index": whole[:table],
        "index_offsets": whole[:table] + whole[table:].replace(b"00000 n", b"00007 n").replace(b"00000000", b"99999999"),
        "index_far_away": whole[: whole.rindex(b"startxref")] + b"startxref\n99999999999999999999\n%%EOF\n",
        "index_of_itself": pdf(page(), extra=b"/Prev %d" % table),
        "index_wide_fields": index_stream(b"[1 4294967295 4294967295]"),
        "index_negative_fields": index_stream(b"[1 -2 1]"),
        "no_root": whole.replace(b"/Root 1 0 R", b"           "),
        "root_missing": pdf(page(), root=99),
        "pages_cycle": pdf(changed(page(), _2=b"<</Type/Pages/Kids[2 0 R 3 0 R]/Count 2>>")),
        "pages_count_huge": pdf(changed(page(), _2=b"<</Type/Pages/Kids[3 0 R]/Count 2147483647>>")),
        "pages_count_negative": pdf(changed(page(), _2=b"<</Type/Pages/Kids[3 0 R]/Count -5>>")),
        "pages_none": pdf(changed(page(), _2=b"<</Type/Pages/Kids[]/Count 0>>")),
        "pages_parent_cycle": pdf(changed(page(), _2=b"<</Type/Pages/Parent 2 0 R/Kids[3 0 R]/Count 1>>")),
        "length_long": pdf(changed(page(), _4=stream(TEXT, length=999_999))),
        "length_short": pdf(changed(page(), _4=stream(TEXT, length=3))),
        "length_negative": pdf(changed(page(), _4=stream(TEXT, length=-1))),
        "stream_damaged": pdf(changed(page(), _4=stream(zlib.compress(TEXT)[:-9] + b"\xff" * 9, b"/Filter/FlateDecode"))),
        "font_damaged": pdf(changed(page(), _5=truetype, _6=descriptor, _7=stream(font, b"/Length1 %d" % len(font)))),
        "font_of_itself": pdf(changed(page(), _5=composite)),
        "nested_arrays": pdf(page(entries=b"/Nested " + b"[" * 20_000 + b"]" * 20_000)),
        "nested_dictionaries": pdf(page(entries=b"/Nested " + b"<</A " * 10_000 + b"1" + b">>" * 10_000)),
        "nested_in_content": pdf(page(b"[" * 100_000 + b"]" * 100_000 + b" TJ")),
        "nested_states": pdf(page(b"q " * 50_000 + TEXT)),
        "states_never_saved": pdf(page(b"Q " * 1000 + TEXT + b" ET ET BT (")),
        "form_of_itself": pdf(changed(page(b"/X Do", resources=b"/XObject<</X 6 0 R>>"), _6=form(b"/X Do /X Do", 6))),
        "image_huge": pdf(changed(draws, _6=packed(b"\0" * 1000, image + b"/Width 60000/Height 60000"))),
        "image_negative": pdf(changed(draws, _6=packed(b"abc", image + b"/Width -1/Height 2147483647"))),
        "inline_image_unfinished": pdf(page(b"BI /W 9 /H 9 /BPC 8 /CS /G ID " + b"x" * 50 + b"BI " * 500)),
        "inline_image_without_colours": pdf(page(b"BI /W 1 /H 1 /BPC 8 /Colours /G ID x =EI " + TEXT)),
        "line_very_long": pdf(page(b"BT /F 1 Tf 0 50 Td (" + b"Hello there " * 10_000 + b") Tj ET")),
        "box_huge": pdf(page(box=b"[0 0 1e38 1e38]")),
        "box_empty": pdf(page(box=b"[0 0 0 0]")),
        "box_backwards": pdf(page(box=b"[200 100 0 0]")),
        "encryption_unknown": pdf(page(), extra=b"/Encrypt<</Filter/Nobody/V 9/R 9/O()/U()/P 0>>/ID[()()]"),
        "fields_cycle": pdf(
            changed(page(), _1=fields, _6=b"<</T(a)/Kids[6 0 R 7 0 R]>>", _7=b"<</T(b)/Parent 7 0 R/Kids[6 0 R]>>")
        ),
        "outline_cycle": pdf(
            changed(
                page(),
                _1=outlines,
                _6=b"<</First 7 0 R/Last 7 0 R/Count 1>>",
                _7=b"<</Title(a)/Parent 6 0 R/Next 7 0 R/First 7 0 R/Dest[3 0 R/Fit]>>",
            )
        ),
        "signature_ranges": pdf(
            changed(
                page(),
                _1=fields,
                _6=b"<</T(s)/FT/Sig/Subtype/Widget/Rect[0 0 9 9]/P 3 0 R/V 7 0 R>>",
                _7=b"<</Type/Sig/Filter/Adobe.PPKLite/SubFilter/adbe.pkcs7.detached"
                b"/ByteRange[0 -1 9223372036854775807 9223372036854775807]/Contents<30FF>>>",
            )
        ),
    }


if __name__ == "__main__":
    os.makedirs(HERE, exist_ok=True)
    for name, content in files().items():
        with open(os.path.join(HERE, name + ".pdf"), "wb") as file:
            file.write(content)
