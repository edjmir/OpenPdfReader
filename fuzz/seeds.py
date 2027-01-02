#!/usr/bin/env python3
"""Makes the first files of each fuzz target from tests/corpus.

    seeds.py FOLDER

Needs qpdf, which writes them without compression: the fuzzer can't change what
is compressed. Documents of each developer (local-*) are never used.
"""

import re
import subprocess
import sys
from pathlib import Path

CORPUS = Path(__file__).resolve().parent.parent / "tests" / "corpus"
# Larger ones make the fuzzer slow and find nothing else.
LIMIT = 40_000


def main() -> None:
    folder = Path(sys.argv[1])
    targets = ("lists", "page_content", "replace_text", "save_and_merge")
    for target in targets:
        (folder / "corpus" / target).mkdir(parents=True, exist_ok=True)

    def seed(target: str, name: str, data: bytes) -> None:
        if len(data) <= LIMIT:
            (folder / "corpus" / target / f"seed-{name}").write_bytes(data)

    for file in sorted([*CORPUS.glob("*.pdf"), *CORPUS.glob("broken/*.pdf")]):
        if file.name.startswith("local-"):
            continue
        for target in ("lists", "save_and_merge"):
            seed(target, f"{file.stem}-whole", file.read_bytes())
        done = subprocess.run(
            ["qpdf", "--qdf", "--object-streams=disable", "--decrypt", "--password=secret", str(file), "-"],
            capture_output=True,
        )
        plain = done.stdout
        if done.returncode not in (0, 3) or b"\nxref\n" not in plain:
            continue
        for target in ("lists", "save_and_merge"):
            seed(target, file.stem, plain[: plain.rindex(b"\nxref\n") + 1])
        streams = re.findall(rb"\nstream\n(.*?)\nendstream", plain, re.DOTALL)
        contents = [data for data in streams if b"BT" in data or b" Do" in data]
        maps = [data for data in streams if b"begincmap" in data] or [b""]
        for number, content in enumerate(contents[:3]):
            seed("page_content", f"{file.stem}-{number}", content)
            seed("replace_text", f"{file.stem}-{number}", maps[0] + b"%%\n" + content)
    for name, content in {
        "plain": b"BT /F 12 Tf 20 50 Td (Hello world) Tj ET",
        "parts": b"q 1 0 0 1 9 9 cm BT /F 9 Tf 1 2 3 rg [(Hel) -20 (lo) 300 (world)] TJ T* (AB) ' ET Q /X Do",
        "picture": b"q 50 0 0 20 9 9 cm /I Do Q BI /W 1 /H 1 /BPC 8 /CS /G ID x EI BT /F 9 Tf (Hello) Tj ET",
        "codes": b"BT /C 10 Tf 2 Tw 1 Tc 90 Tz 20 20 Td <4142> Tj 0 -12 TD (AB) Tj ET",
    }.items():
        cmap = b"begincmap 1 begincodespacerange <00> <ff> endcodespacerange 1 beginbfrange <41> <44> <0041> endbfrange endcmap\n"
        seed("page_content", name, content)
        seed("replace_text", name, cmap + b"%%\n" + content)


main()
