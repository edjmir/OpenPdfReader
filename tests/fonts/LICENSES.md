# Fonts of the tests

Only for the tests: none of them comes with the program. They stand for the 14 fonts that a PDF may
use without embedding them, so that the pages look the same on every computer.

| Files | Instead of | Licence |
|-------|------------|---------|
| `NimbusSans-*.otf` | Helvetica | AGPL v3, with an exception for documents |
| `NimbusRoman-*.otf` | Times | the same |
| `NimbusMonoPS-*.otf` | Courier | the same |
| `StandardSymbolsPS.otf` | Symbol | the same |
| `D050000L.otf` | ZapfDingbats | the same |

They are the **URW base 35** fonts, release 20200910, as Fedora 45 ships them and not modified. Their
source is <https://github.com/ArtifexSoftware/urw-base35-fonts>. The notice is in `LICENSE` and the
AGPL in `COPYING`; section 13 of the GPL v3 allows using both licences together.

`fonts.conf` makes fontconfig see these fonts and no others.
