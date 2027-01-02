#!/usr/bin/env python3
"""Makes the pages of tests/corpus/golden/, drawn for the reference images.

The other pages compared with an image come from the rest of the corpus: see
tests/support/golden.rs. Only the standard library is needed.
"""

from pathlib import Path

HERE = Path(__file__).resolve().parent / "golden"

STYLES = [
    "Helvetica", "Helvetica-Bold", "Helvetica-Oblique", "Helvetica-BoldOblique",
    "Times-Roman", "Times-Bold", "Times-Italic", "Times-BoldItalic",
    "Courier", "Courier-Bold", "Courier-Oblique", "Courier-BoldOblique",
]


def stream(data: bytes, entries: bytes = b"") -> bytes:
    return b"<</Length %d%s>>\nstream\n%s\nendstream" % (len(data), entries, data)


def font(name: str) -> bytes:
    encoding = b"" if name in ("Symbol", "ZapfDingbats") else b"/Encoding/WinAnsiEncoding"
    return b"<</Type/Font/Subtype/Type1/BaseFont/%s%s>>" % (name.encode(), encoding)


def pdf(page: bytes, objects: list[bytes], catalog: bytes = b"") -> bytes:
    """A file of one page. Its `objects` are numbered from 4."""
    objects = [
        b"<</Type/Catalog/Pages 2 0 R%s>>" % catalog,
        b"<</Type/Pages/Kids[3 0 R]/Count 1>>",
        b"<</Type/Page/Parent 2 0 R%s>>" % page,
        *objects,
    ]
    out, places = b"%PDF-1.7\n", []
    for number, body in enumerate(objects, 1):
        places.append(len(out))
        out += b"%d 0 obj\n%s\nendobj\n" % (number, body)
    start = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objects) + 1)
    out += b"".join(b"%010d 00000 n \n" % place for place in places)
    return out + b"trailer\n<</Size %d/Root 1 0 R>>\nstartxref\n%d\n%%%%EOF\n" % (len(objects) + 1, start)


def fonts() -> bytes:
    """Every font that a PDF may use without embedding it."""
    lines = []
    for number, name in enumerate(STYLES):
        text = b"Hamburgefonts \xe1\xf1\xfc 0123 \\(%s\\)" % name.encode()
        if number == 0:
            # A test changes these zeros to move the "b" half a pixel.
            show = b"[(Ham) 000 (b) 000 (%s)] TJ" % text[4:]
        else:
            show = b"(%s) Tj" % text
        lines.append(b"/F%d 11 Tf 1 0 0 1 10 %d Tm %s" % (number, 262 - 18 * number, show))
    lines.append(b"/F12 11 Tf 1 0 0 1 10 46 Tm (abcdefg ABCDEFG 0123) Tj")
    lines.append(b"/F13 11 Tf 1 0 0 1 10 28 Tm (abcdefg ABCDEFG 0123) Tj")
    names = [*STYLES, "Symbol", "ZapfDingbats"]
    listed = b"".join(b"/F%d %d 0 R" % (number, 5 + number) for number in range(len(names)))
    return pdf(
        b"/MediaBox[0 0 340 280]/Contents 4 0 R/Resources<</Font<<%s>>>>" % listed,
        [stream(b"BT\n" + b"\n".join(lines) + b"\nET"), *map(font, names)],
    )


def drawing() -> bytes:
    """A shading, transparency, Multiply, lines, a curve and a clipped shape."""
    content = b"""q 10 80 100 30 re W n /S sh Q
0 .5 0 rg 20 20 50 40 re f
/Half gs 1 0 0 rg 45 35 50 40 re f
q /Multiply gs 1 1 0 rg 60 10 40 45 re f Q
/Whole gs .5 w 120 10 m 190 110 l S
q 2 w [6 3] 0 d 130 10 m 195 60 l S Q
q 1 J 4 w 120 90 m 130 60 160 120 185 100 c S Q
q 165 30 m 190 30 l 178 55 l h W n 0 0 1 rg 150 20 50 30 re f Q"""
    return pdf(
        b"/MediaBox[0 0 200 120]/Contents 4 0 R/Resources<<"
        b"/Shading<</S<</ShadingType 2/ColorSpace/DeviceRGB/Coords[10 0 110 0]"
        b"/Function<</FunctionType 2/Domain[0 1]/C0[1 0 0]/C1[0 0 1]/N 1>>>>>>"
        b"/ExtGState<</Half<</ca .5/CA .5>>/Whole<</ca 1/CA 1>>/Multiply<</ca 1/BM/Multiply>>>>>>",
        [stream(content)],
    )


def turned() -> bytes:
    """A page that says it is turned, and that only shows a part of itself."""
    content = (
        b"BT /F 14 Tf 40 90 Td (Turned page) Tj ET 1 0 0 rg 40 50 30 20 re f 0 0 1 rg 80 50 60 8 re f "
        b"0 .6 0 rg 15 15 20 20 re f"
    )
    return pdf(
        b"/MediaBox[0 0 220 140]/CropBox[20 20 200 120]/Rotate 90/Contents 4 0 R/Resources<</Font<</F 5 0 R>>>>",
        [stream(content), font("Helvetica")],
    )


def form() -> bytes:
    """Fields that bring a drawing of their own."""
    def look(content: bytes, width: int) -> bytes:
        return stream(content, b"/Type/XObject/Subtype/Form/BBox[0 0 %d 20]/Resources<</Font<</Helv 4 0 R>>>>" % width)

    box = b"1 1 .8 rg 0 0 1 RG .5 .5 19 19 re B "
    return pdf(
        b"/MediaBox[0 0 200 100]/Resources<<>>/Annots[5 0 R 6 0 R]",
        [
            font("Helvetica"),
            b"<</Type/Annot/Subtype/Widget/FT/Tx/T(name)/V(Own look)/DA(/Helv 12 Tf 0 g)/Rect[20 60 180 80]/F 4/P 3 0 R"
            b"/MK<</BC[0 .5 0]/BG[.9 1 .9]>>/AP<</N 7 0 R>>>>",
            b"<</Type/Annot/Subtype/Widget/FT/Btn/T(check)/V/Off/AS/Off/Rect[20 20 40 40]/F 4/P 3 0 R"
            b"/AP<</N<</Yes 8 0 R/Off 9 0 R>>>>>>",
            look(b".9 1 .9 rg 0 .5 0 RG .5 .5 159 19 re B BT 0 .3 0 rg /Helv 12 Tf 4 6 Td (Own look) Tj ET", 160),
            look(box + b"0 .5 0 RG 2 w 4 10 m 8 5 l 16 16 l S", 20),
            look(box, 20),
        ],
        b"/AcroForm<</Fields[5 0 R 6 0 R]/DA(/Helv 12 Tf 0 g)/DR<</Font<</Helv 4 0 R>>>>>>",
    )


def main() -> None:
    HERE.mkdir(exist_ok=True)
    for name, data in [("fonts", fonts()), ("drawing", drawing()), ("turned", turned()), ("form", form())]:
        (HERE / f"{name}.pdf").write_bytes(data)
        print(f"wrote golden/{name}.pdf: {len(data)} bytes")


if __name__ == "__main__":
    main()
