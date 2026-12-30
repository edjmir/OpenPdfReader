#!/usr/bin/env python3
"""Generates the PDFs that test "Edit text…", with the programs people use:

- typeset_pdftex.pdf       pdfTeX: Type 1 fonts, spaces are kerning in a TJ
- typeset_luatex.pdf       LuaTeX: CID fonts (Identity-H), the same spaces
- typeset_xetex.pdf        XeTeX: CID fonts, each word placed on its own
- typeset_libreoffice.pdf  LibreOffice: TrueType fonts, with space glyphs

And aligned_*.pdf, by the same programs, with text aligned in every way; and
letters_*.pdf, a line in each style without the letter g anywhere, so that no font
has it. letters_classic.pdf is pdfTeX with the fonts of always (Computer Modern, OFL).

The first ones hold the same page: single lines, a justified paragraph, bold, italics and a
formula in a line, an underline, a link, two columns and a table. The fonts are
Latin Modern (GUST licence) and Liberation Serif (OFL), which may be embedded.

Kept out of generate.py because it needs those programs; the files are checked in.
"""

import base64
import os
import shutil
import struct
import subprocess
import tempfile
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))

JUSTIFIED = ("La primavera llega despacio a los valles del norte y trae consigo una luz distinta, "
             "que cambia cada tarde sobre los tejados. Quien camina por la orilla del río escucha "
             "el agua, las hojas y alguna voz lejana, y entiende que nada de eso tiene prisa por "
             "terminar.")
LETTERS = ("El pingüino Wenceslao hizo kilómetros bajo exhaustiva lluvia y frío; añoraba a su "
           "querido cachorro. ÁÉÍÓÚÑ áéíóúñ ¿Quién? ¡Adiós!")
LEFT = "La columna izquierda tiene un texto breve que ocupa varias líneas seguidas y termina aquí."
RIGHT = "La columna derecha cuenta otra cosa y no debe moverse cuando cambia la de al lado."

TEX = r"""
\documentclass[11pt]{article}
%(fonts)s
\usepackage[paperwidth=420pt,paperheight=560pt,margin=40pt]{geometry}
\usepackage[hidelinks]{hyperref}
\parindent=0pt \parskip=8pt \pagestyle{empty}
\begin{document}
Hola mundo, me gusta mucho el clima hoy

Esta línea no cambia nunca

%(justified)s

El valor \textbf{muy alto} y \textit{bastante raro} de $\frac{a+b}{c}+x^{2}$ sale aquí

El plazo final está \underline{subrayado aquí} y sigue

Lee la guía en \href{https://example.org/}{esta página} cuando puedas

%(letters)s

\begin{minipage}[t]{160pt}%(left)s\end{minipage}\hspace{14pt}%%
\begin{minipage}[t]{160pt}%(right)s\end{minipage}

\begin{tabular}{|l|l|r|}\hline
Nombre corto & Ciudad & Total \\ \hline
Ana Ruiz & Lugo & 25 \\ \hline
\end{tabular}
\end{document}
"""

ODT = """<?xml version="1.0" encoding="UTF-8"?>
<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
 xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"
 xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
 xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
 xmlns:xlink="http://www.w3.org/1999/xlink"
 xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0"
 xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0"
 office:version="1.3" office:mimetype="application/vnd.oasis.opendocument.text">
<office:font-face-decls><style:font-face style:name="F" svg:font-family="'Liberation Serif'"/></office:font-face-decls>
<office:styles><style:default-style style:family="paragraph">
<style:paragraph-properties fo:margin-bottom="8pt"/>
<style:text-properties style:font-name="F" fo:font-size="11pt" fo:language="es" fo:country="ES"/>
</style:default-style></office:styles>
<office:automatic-styles>
<style:page-layout style:name="L"><style:page-layout-properties fo:page-width="420pt"
 fo:page-height="560pt" fo:margin="40pt"/></style:page-layout>
<style:style style:name="J" style:family="paragraph"><style:paragraph-properties fo:text-align="justify"/></style:style>
<style:style style:name="B" style:family="text"><style:text-properties fo:font-weight="bold"/></style:style>
<style:style style:name="I" style:family="text"><style:text-properties fo:font-style="italic"/></style:style>
<style:style style:name="S" style:family="text"><style:text-properties style:text-position="super 58%%"/></style:style>
<style:style style:name="U" style:family="text"><style:text-properties style:text-underline-style="solid"
 style:text-underline-width="auto" style:text-underline-color="font-color"/></style:style>
<style:style style:name="C" style:family="table-cell"><style:table-cell-properties fo:padding="3pt"
 fo:border="0.5pt solid #000000"/></style:style>
<style:style style:name="N" style:family="table-cell"><style:table-cell-properties fo:padding="6pt" fo:border="none"/></style:style>
</office:automatic-styles>
<office:master-styles><style:master-page style:name="Standard" style:page-layout-name="L"/></office:master-styles>
<office:body><office:text>
<text:p>Hola mundo, me gusta mucho el clima hoy</text:p>
<text:p>Esta línea no cambia nunca</text:p>
<text:p text:style-name="J">%(justified)s</text:p>
<text:p>El valor <text:span text:style-name="B">muy alto</text:span> y <text:span text:style-name="I">bastante raro</text:span> de x<text:span text:style-name="S">2</text:span> sale aquí</text:p>
<text:p>El plazo final está <text:span text:style-name="U">subrayado aquí</text:span> y sigue</text:p>
<text:p>Lee la guía en <text:a xlink:type="simple" xlink:href="https://example.org/">esta página</text:a> cuando puedas</text:p>
<text:p>%(letters)s</text:p>
<table:table table:name="T1"><table:table-column table:number-columns-repeated="2"/><table:table-row>
<table:table-cell table:style-name="N"><text:p>%(left)s</text:p></table:table-cell>
<table:table-cell table:style-name="N"><text:p>%(right)s</text:p></table:table-cell></table:table-row></table:table>
<text:p/>
<table:table table:name="T2"><table:table-column table:number-columns-repeated="3"/>
<table:table-row><table:table-cell table:style-name="C"><text:p>Nombre corto</text:p></table:table-cell>
<table:table-cell table:style-name="C"><text:p>Ciudad</text:p></table:table-cell>
<table:table-cell table:style-name="C"><text:p>Total</text:p></table:table-cell></table:table-row>
<table:table-row><table:table-cell table:style-name="C"><text:p>Ana Ruiz</text:p></table:table-cell>
<table:table-cell table:style-name="C"><text:p>Lugo</text:p></table:table-cell>
<table:table-cell table:style-name="C"><text:p>25</text:p></table:table-cell></table:table-row></table:table>
</office:text></office:body></office:document>
"""


# In every way, and in every place: a title, a paragraph, a list, a box, under a
# picture and in tables with and without lines.
ALIGNED_TEX = r"""
\documentclass[11pt]{article}
%(fonts)s
\usepackage[spanish,es-noshorthands,es-tabla]{babel}
\usepackage[paperwidth=420pt,paperheight=760pt,margin=40pt]{geometry}
\usepackage{graphicx}
\usepackage[hidelinks]{hyperref}
\parindent=15pt \parskip=6pt \pagestyle{empty}
\begin{document}
\begin{center}{\Large Un título en el centro}\end{center}

%(justified)s

{\centering Un párrafo centrado empieza con \textbf{algo en negrita} y sigue\\
con \textit{unas palabras} y $\frac{a+b}{c}+x^{2}$ en medio\\
hasta \underline{este final} con \href{https://example.org/}{un enlace} corto\par}

{\raggedleft Lugo, a tres de mayo\\
de un año \textbf{muy lluvioso} con $x^{2}$ y poco sol\\
Firmado en la oficina\par}

\noindent Esta línea va a la izquierda\\
y esta otra también lo está

\begin{enumerate}
\item Primer paso de la lista
\end{enumerate}
\begin{itemize}
\item Punto suelto de la lista
\end{itemize}

\noindent\fbox{\parbox{200pt}{\centering Aviso dentro del recuadro}}

\begin{center}
\includegraphics[width=90pt,height=30pt]{gray.png}

Figura del valle nevado
\end{center}

\noindent\begin{tabular}{|p{90pt}|c|r|}\hline
Zona & Estado de la obra & Importe total \\ \hline
Norte & Lista & 25 \\ \hline
Sur y este & En marcha & 1430 \\ \hline
\end{tabular}

\noindent\begin{tabular}{lcr}
Vino tinto & bastante caro & 125 euros \\
Pan & barato & 3 euros \\
Queso curado & normal & 4210 euros \\
\end{tabular}

{\centering\fontsize{20}{18}\selectfont Cartel muy grande\\
\fontsize{14}{18}\selectfont con otra línea muy cerca\par}

\noindent\begin{tabular}{lcc}
Riesgo & Frecuente & Muy grave \\
Viento & sí & — \\
Helada & sí & — \\
Niebla & sí & — \\
\end{tabular}
\end{document}
"""

ALIGNED_STYLES = """
<style:style style:name="CC" style:family="paragraph"><style:paragraph-properties fo:text-align="center"/></style:style>
<style:style style:name="RR" style:family="paragraph"><style:paragraph-properties fo:text-align="end"/></style:style>
<style:style style:name="JJ" style:family="paragraph"><style:paragraph-properties fo:text-align="justify" fo:text-indent="15pt"/></style:style>
<style:style style:name="T" style:family="paragraph"><style:paragraph-properties fo:text-align="center"/><style:text-properties fo:font-size="15pt"/></style:style>
<style:style style:name="B1" style:family="paragraph"><style:paragraph-properties fo:text-align="center" fo:margin-bottom="0pt" fo:line-height="18pt"/><style:text-properties fo:font-size="20pt"/></style:style>
<style:style style:name="B2" style:family="paragraph"><style:paragraph-properties fo:text-align="center" fo:margin-bottom="0pt" fo:line-height="18pt"/><style:text-properties fo:font-size="14pt"/></style:style>
<style:style style:name="X" style:family="paragraph"><style:paragraph-properties fo:text-align="center" fo:margin-right="130pt" fo:padding="4pt" fo:border="0.5pt solid #000000"/></style:style>
<style:style style:name="LP" style:family="paragraph" style:list-style-name="LN"/>
<text:list-style style:name="LN"><text:list-level-style-number text:level="1" style:num-suffix="." style:num-format="1">
<style:list-level-properties text:list-level-position-and-space-mode="label-alignment"><style:list-level-label-alignment
 text:label-followed-by="listtab" fo:text-indent="-15pt" fo:margin-left="30pt"/></style:list-level-properties></text:list-level-style-number></text:list-style>
<text:list-style style:name="LB"><text:list-level-style-bullet text:level="1" text:bullet-char="•">
<style:list-level-properties text:list-level-position-and-space-mode="label-alignment"><style:list-level-label-alignment
 text:label-followed-by="listtab" fo:text-indent="-15pt" fo:margin-left="30pt"/></style:list-level-properties></text:list-level-style-bullet></text:list-style>
<style:style style:name="G" style:family="graphic"><style:graphic-properties text:anchor-type="as-char"/></style:style>
"""


def aligned_odt() -> str:
    """The same page for LibreOffice."""
    def paragraph(style: str, text: str) -> str:
        return f'<text:p text:style-name="{style}">{text}</text:p>'

    def table(name: str, cell: str, rows: list) -> str:
        styles = ["Standard", "CC", "RR"]
        cells = ["".join(f'<table:table-cell table:style-name="{cell}">{paragraph(style, text)}</table:table-cell>'
                         for style, text in zip(styles, row)) for row in rows]
        return (f'<table:table table:name="{name}"><table:table-column table:number-columns-repeated="3"/>'
                + "".join(f"<table:table-row>{row}</table:table-row>" for row in cells) + "</table:table><text:p/>")

    span = '<text:span text:style-name="{}">{}</text:span>'.format
    body = "".join([
        paragraph("T", "Un título en el centro"),
        paragraph("JJ", JUSTIFIED),
        paragraph("CC", f"Un párrafo centrado empieza con {span('B', 'algo en negrita')} y sigue<text:line-break/>"
                        f"con {span('I', 'unas palabras')} y x{span('S', '2')} en medio<text:line-break/>"
                        f"hasta {span('U', 'este final')} con <text:a xlink:type=\"simple\" "
                        "xlink:href=\"https://example.org/\">un enlace</text:a> corto"),
        paragraph("RR", "Lugo, a tres de mayo<text:line-break/>"
                        f"de un año {span('B', 'muy lluvioso')} con x{span('S', '2')} y poco sol<text:line-break/>"
                        "Firmado en la oficina"),
        paragraph("Standard", "Esta línea va a la izquierda<text:line-break/>y esta otra también lo está"),
        '<text:list text:style-name="LN"><text:list-item>' + paragraph("Standard", "Primer paso de la lista")
        + "</text:list-item></text:list>",
        '<text:list text:style-name="LB"><text:list-item>' + paragraph("Standard", "Punto suelto de la lista")
        + "</text:list-item></text:list>",
        paragraph("X", "Aviso dentro del recuadro"),
        paragraph("CC", '<draw:frame draw:style-name="G" draw:name="P" text:anchor-type="as-char" svg:width="90pt" '
                        'svg:height="30pt"><draw:image draw:mime-type="image/png"><office:binary-data>'
                        + base64.b64encode(gray()).decode() + "</office:binary-data></draw:image></draw:frame>"),
        paragraph("CC", "Figura del valle nevado"),
        table("T1", "C", [("Zona", "Estado de la obra", "Importe total"), ("Norte", "Lista", "25"),
                          ("Sur y este", "En marcha", "1430")]),
        table("T2", "N", [("Vino tinto", "bastante caro", "125 euros"), ("Pan", "barato", "3 euros"),
                          ("Queso curado", "normal", "4210 euros")]),
        paragraph("B1", "Cartel muy grande"),
        paragraph("B2", "con otra línea muy cerca"),
        table("T3", "N", [("Riesgo", "Frecuente", "Muy grave"), ("Viento", "sí", "—"), ("Helada", "sí", "—"),
                          ("Niebla", "sí", "—")]),
    ])
    start, end = ODT.index("<office:text>") + len("<office:text>"), ODT.index("</office:text>")
    page = ODT[:start] + body + ODT[end:]
    return (page.replace("%%", "%").replace("</office:automatic-styles>", ALIGNED_STYLES + "</office:automatic-styles>")
            .replace('fo:page-height="560pt"', 'fo:page-height="760pt"').replace('fo:padding="6pt"', 'fo:padding="2pt"')
            .replace('fo:margin-bottom="8pt"', 'fo:margin-bottom="5pt"')
            .replace(' office:version=', ' xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" office:version='))


def gray() -> bytes:
    """A small gray picture, as a PNG."""
    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    rows = b"".join(b"\0" + b"\xb0" * 6 for _ in range(2))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 6, 2, 8, 0, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def made(folder: str, source: str, *command: str) -> str:
    environment = dict(os.environ, SOURCE_DATE_EPOCH="1767225600", FORCE_SOURCE_DATE="1")
    done = subprocess.run([*command, source], cwd=folder, env=environment, capture_output=True, check=False)
    result = os.path.join(folder, os.path.splitext(source)[0] + ".pdf")
    if not os.path.exists(result):
        raise RuntimeError(done.stdout.decode(errors="replace")[-2000:])
    return result


LETTERS_TEX = r"""\documentclass{article}
%s
\pagestyle{empty}\setlength{\parindent}{0pt}\setlength{\parskip}{14pt}
\begin{document}
{\LARGE Una mina muy alta\par}
Esta luna sale por la tarde

\textbf{Otra rama seca del olmo}

\textit{Quien mira el mar espera}

\textsf{Esta sala tiene dos puertas}

\texttt{Una lima para el metal}
\end{document}
"""


def letters_odt() -> str:
    line = '<text:p text:style-name="L"><text:span text:style-name="%s">%s</text:span></text:p>'
    lines = [("T", "Una mina muy alta"), ("R", "Esta luna sale por la tarde"), ("B", "Otra rama seca del olmo"),
             ("I", "Quien mira el mar espera"), ("S", "Esta sala tiene dos puertas"), ("M", "Una lima para el metal")]
    look = ('<style:style style:name="%s" style:family="text"><style:text-properties fo:font-size="%spt" '
            'style:font-name="%s" fo:font-weight="%s" fo:font-style="%s"/></style:style>')
    looks = [("T", 17, "F", "normal", "normal"), ("R", 11, "F", "normal", "normal"), ("B", 11, "F", "bold", "normal"),
             ("I", 11, "F", "normal", "italic"), ("S", 11, "S", "normal", "normal"), ("M", 11, "M", "normal", "normal")]
    faces = "".join(f'<style:font-face style:name="{name}" svg:font-family="{family}"/>' for name, family in
                    [("F", "&apos;Liberation Serif&apos;"), ("S", "&apos;Liberation Sans&apos;"), ("M", "&apos;Liberation Mono&apos;")])
    return ('<?xml version="1.0" encoding="UTF-8"?><office:document '
            'xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" '
            'xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" '
            'xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" '
            'xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" '
            'office:version="1.3" office:mimetype="application/vnd.oasis.opendocument.text">'
            f'<office:font-face-decls>{faces}</office:font-face-decls><office:automatic-styles>'
            '<style:style style:name="L" style:family="paragraph"><style:paragraph-properties fo:margin-bottom="14pt"/></style:style>'
            + "".join(look % one for one in looks) + "</office:automatic-styles><office:body><office:text>"
            + "".join(line % one for one in lines) + "</office:text></office:body></office:document>")


def main() -> None:
    words = {"justified": JUSTIFIED, "letters": LETTERS, "left": LEFT, "right": RIGHT}
    type1 = r"\usepackage[T1]{fontenc}\usepackage{lmodern}\input{glyphtounicode}\pdfgentounicode=1"
    engines = {"pdftex": ("pdflatex", type1), "luatex": ("lualatex", r"\usepackage{fontspec}"),
               "xetex": ("xelatex", r"\usepackage{fontspec}")}
    with tempfile.TemporaryDirectory() as folder:
        with open(os.path.join(folder, "gray.png"), "wb") as file:
            file.write(gray())
        for kind, tex, odt in [("typeset", TEX, ODT % words), ("aligned", ALIGNED_TEX, aligned_odt())]:
            for name, (command, fonts) in engines.items():
                with open(os.path.join(folder, f"{kind}_{name}.tex"), "w", encoding="utf-8") as file:
                    file.write(tex % (words | {"fonts": fonts}))
                shutil.copy(made(folder, f"{kind}_{name}.tex", command, "-interaction=batchmode"), HERE)
            with open(os.path.join(folder, f"{kind}_libreoffice.fodt"), "w", encoding="utf-8") as file:
                file.write(odt)
            shutil.copy(made(folder, f"{kind}_libreoffice.fodt", "soffice",
                             f"-env:UserInstallation=file://{folder}/profile", "--headless", "--convert-to", "pdf"), HERE)
        for name, (command, fonts) in (engines | {"classic": ("pdflatex", "")}).items():
            with open(os.path.join(folder, f"letters_{name}.tex"), "w", encoding="utf-8") as file:
                file.write(LETTERS_TEX % fonts)
            shutil.copy(made(folder, f"letters_{name}.tex", command, "-interaction=batchmode"), HERE)
        with open(os.path.join(folder, "letters_libreoffice.fodt"), "w", encoding="utf-8") as file:
            file.write(letters_odt())
        shutil.copy(made(folder, "letters_libreoffice.fodt", "soffice",
                         f"-env:UserInstallation=file://{folder}/profile", "--headless", "--convert-to", "pdf"), HERE)


if __name__ == "__main__":
    main()
