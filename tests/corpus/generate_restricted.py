#!/usr/bin/env python3
"""Generates the PDFs that do not allow everything, each protected by another program.

They are checked in, so tests need none of those programs. The password that lifts
the limits is "permissions" in all of them. Run it after `generate.py`; it needs
Ghostscript, MuPDF (`mutool`), LibreOffice and pypdf. What is written changes every
time (random keys), but not what is allowed.

- restricted_ghostscript.pdf  text.pdf, first kind of protection (revision 2, four
                              permissions): printing and copying only
- restricted_libreoffice.pdf  one line of text; low-resolution printing and forms only
- restricted_mupdf.pdf        form.pdf with AES-256 and a password to open ("open"):
                              printing only
- restricted_pypdf.pdf        form.pdf; low-resolution printing and forms only
- restricted_all.pdf          images.pdf, by MuPDF: nothing at all, not even
                              accessibility
"""

import subprocess
import tempfile
from pathlib import Path

import pypdf
from pypdf.constants import UserAccessPermissions as Permission

HERE = Path(__file__).resolve().parent
OWNER = "permissions"
OFFICE_FILTER = (
    'pdf:writer_pdf_Export:{"RestrictPermissions":{"type":"boolean","value":"true"},'
    f'"PermissionPassword":{{"type":"string","value":"{OWNER}"}},'
    '"Printing":{"type":"long","value":"1"},"Changes":{"type":"long","value":"2"},'
    '"EnableCopyingOfContent":{"type":"boolean","value":"false"},'
    '"EnableTextAccessForAccessibilityTools":{"type":"boolean","value":"false"}}'
)


def run(*command: object) -> None:
    subprocess.run([str(part) for part in command], check=True, stdout=subprocess.DEVNULL)


def main() -> None:
    run("gs", "-q", "-dNOPAUSE", "-dBATCH", "-sDEVICE=pdfwrite", f"-sOwnerPassword={OWNER}", "-sUserPassword=",
        "-dEncryptionR=2", "-dKeyLength=40", "-dPermissions=-44",
        f"-sOutputFile={HERE / 'restricted_ghostscript.pdf'}", HERE / "text.pdf")
    run("mutool", "clean", "-E", "aes-256", "-O", OWNER, "-U", "open", "-P", "-1852",
        HERE / "form.pdf", HERE / "restricted_mupdf.pdf")
    run("mutool", "clean", "-E", "aes-128", "-O", OWNER, "-P", "-3904",
        HERE / "images.pdf", HERE / "restricted_all.pdf")

    writer = pypdf.PdfWriter(clone_from=pypdf.PdfReader(HERE / "form.pdf"))
    allowed = Permission.PRINT | Permission.FILL_FORM_FIELDS | Permission.EXTRACT_TEXT_AND_GRAPHICS
    writer.encrypt("", OWNER, permissions_flag=allowed, algorithm="RC4-128")
    writer.write(HERE / "restricted_pypdf.pdf")

    with tempfile.TemporaryDirectory() as folder:
        source = Path(folder) / "restricted_libreoffice.txt"
        source.write_text("The quick brown fox jumps over the lazy dog\n")
        run("soffice", f"-env:UserInstallation=file://{folder}/profile", "--headless",
            "--convert-to", OFFICE_FILTER, "--outdir", HERE, source)


if __name__ == "__main__":
    main()
