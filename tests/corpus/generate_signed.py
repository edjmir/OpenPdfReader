#!/usr/bin/env python3
"""Generates the signed PDFs of the corpus, for the tests of signatures.

    generate_signed.py                          the files of the corpus
    generate_signed.py IN OUT CERT [CERT...]    signs IN once for each CERT

A CERT is a name with, optionally, the days it starts and ends counted from
today: "Ana López" or "Ana López:-60:-30" for an expired one.

Kept out of generate.py because it needs the `openssl` and `qpdf` commands. The
files are checked in, so the tests need neither. The certificates are thrown
away: self-signed, and trusted by nobody.

- signed.pdf        text.pdf, signed: the signature covers all the file
- signed_twice.pdf  signed again: the first signature covers what was there
- signed_added.pdf  signed.pdf with a page turned afterwards, the way editors
                    add changes: the signature still matches what it covers
- signed_broken.pdf signed.pdf with a letter of its text changed
- signed_gap.pdf    as signed.pdf, but the signature leaves out more of the
                    file than itself
"""

import datetime
import os
import re
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOM = 8192  # hexadecimal digits kept for a signature


def run(*command: str, data: bytes | None = None) -> bytes:
    return subprocess.run(command, input=data, check=True, capture_output=True).stdout


def certificate(folder: str, name: str, start: int, end: int) -> tuple[str, str]:
    key, cert = os.path.join(folder, "key.pem"), os.path.join(folder, "cert.pem")
    now = datetime.datetime.now(datetime.timezone.utc)
    day = lambda days: (now + datetime.timedelta(days=days)).strftime("%Y%m%d%H%M%SZ")
    run("openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-utf8", "-keyout", key,
        "-out", cert, "-subj", f"/CN={name}", "-not_before", day(start), "-not_after", day(end),
        "-addext", "keyUsage=digitalSignature,nonRepudiation")
    return key, cert


def add(pdf: bytes, objects: dict[int, bytes]) -> bytes:
    """Appends new versions of objects, leaving what was there as it is."""
    size = max([int(n) for n in re.findall(rb"/Size (\d+)", pdf)] + [n + 1 for n in objects])
    before = int(re.findall(rb"startxref\s+(\d+)", pdf)[-1])
    root = re.findall(rb"/Root (\d+ \d+ R)", pdf)[-1]
    out = bytearray(pdf if pdf.endswith(b"\n") else pdf + b"\n")
    table = b"xref\n"
    for number, body in sorted(objects.items()):
        table += b"%d 1\n%010d 00000 n \n" % (number, len(out))
        out += b"%d 0 obj\n" % number + body + b"\nendobj\n"
    start = len(out)
    out += table + b"trailer\n<< /Size %d /Root %s /Prev %d >>\nstartxref\n%d\n%%%%EOF\n" % (
        size, root, before, start)
    return bytes(out)


def shown(pdf: bytes, what: str) -> bytes:
    with tempfile.NamedTemporaryFile(suffix=".pdf") as file:
        file.write(pdf)
        file.flush()
        return run("qpdf", f"--show-object={what}", file.name).strip()


def with_entry(dictionary: bytes, key: bytes, value: bytes) -> bytes:
    """`value` goes into the array at `key`, which may not exist yet."""
    if key + b" [" in dictionary:
        return dictionary.replace(key + b" [", key + b" [ " + value, 1)
    return dictionary[:-2] + key + b" [ " + value + b" ] >>"


def sign(pdf: bytes, name: str, start: int = -1, end: int = 3650, gap: bytes = b"",
         identity: tuple[str, str] | None = None) -> bytes:
    size = max(int(n) for n in re.findall(rb"/Size (\d+)", pdf))
    root = int(re.findall(rb"/Root (\d+)", pdf)[-1])
    catalog = shown(pdf, str(root))
    with tempfile.NamedTemporaryFile(suffix=".pdf") as file:
        file.write(pdf)
        file.flush()
        pages = run("qpdf", "--show-pages", file.name)
    page = int(re.search(rb"page 1: (\d+)", pages).group(1))
    number = pdf.count(b"/FT /Sig") + 1
    value, field = size, size + 1
    reference = b"%d 0 R" % field
    when = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%d%H%M%S").encode()
    if b"/AcroForm" in catalog:
        catalog = with_entry(catalog, b"/Fields", reference)
    else:
        catalog = catalog[:-2] + b"/AcroForm << /SigFlags 3 /Fields [ " + reference + b" ] >> >>"
    ranges = b"[" + b"0" * 10 + b" " + b"1" * 10 + b" " + b"2" * 10 + b" " + b"3" * 10 + b"]"
    out = add(pdf, {
        root: catalog,
        page: with_entry(shown(pdf, str(page)), b"/Annots", reference),
        value: b"<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /M (D:"
        + when + b"Z) /ByteRange " + ranges + b" /Contents <" + b"0" * ROOM + b">" + gap + b" >>",
        field: b"<< /Type /Annot /Subtype /Widget /FT /Sig /T (Signature%d) /V %d 0 R "
        b"/Rect [0 0 0 0] /F 132 /P %d 0 R >>" % (number, value, page),
    })
    opening = out.rindex(b"/Contents <") + len(b"/Contents ")
    closing = opening + ROOM + 2 + len(gap)
    out = out.replace(ranges, b"[%010d %010d %010d %010d]" % (0, opening, closing, len(out) - closing))
    with tempfile.TemporaryDirectory() as folder:
        key, cert = identity or certificate(folder, name, start, end)
        blob = run("openssl", "cms", "-sign", "-binary", "-outform", "DER", "-md", "sha256",
                   "-signer", cert, "-inkey", key, data=out[:opening] + out[closing:])
    digits = blob.hex().encode()
    assert len(digits) <= ROOM
    return out[:opening + 1] + digits.ljust(ROOM, b"0") + out[opening + 1 + ROOM:]


def main() -> None:
    if len(sys.argv) > 3:
        with open(sys.argv[1], "rb") as file:
            pdf = file.read()
        for wanted in sys.argv[3:]:
            name, *days = wanted.split(":")
            pdf = sign(pdf, name, *map(int, days))
        with open(sys.argv[2], "wb") as file:
            file.write(pdf)
        return
    with open(os.path.join(HERE, "text.pdf"), "rb") as file:
        text = file.read()
    signer = "OpenPdfReader Test Signer"
    signed = sign(text, signer)
    turned = shown(signed, "4")[:-2] + b"/Rotate 90 >>"
    for name, data in {
        "signed.pdf": signed,
        "signed_twice.pdf": sign(signed, "OpenPdfReader Second Signer"),
        "signed_added.pdf": add(signed, {4: turned}),
        "signed_broken.pdf": signed.replace(b"(Hello world)", b"(Jello world)"),
        "signed_gap.pdf": sign(text, signer, gap=b" /Reason (not signed)"),
    }.items():
        with open(os.path.join(HERE, name), "wb") as file:
            file.write(data)
        print(f"wrote {name}: {len(data)} bytes")


if __name__ == "__main__":
    main()
