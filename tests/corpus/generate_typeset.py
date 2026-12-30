#!/usr/bin/env python3
"""Generates the PDFs that test "Edit text…", with the programs people use:

- typeset_pdftex.pdf       pdfTeX: Type 1 fonts, spaces are kerning in a TJ
- typeset_luatex.pdf       LuaTeX: CID fonts (Identity-H), the same spaces
- typeset_xetex.pdf        XeTeX: CID fonts, each word placed on its own
- typeset_libreoffice.pdf  LibreOffice: TrueType fonts, with space glyphs

All hold the same page: single lines, a justified paragraph, bold, italics and a
formula in a line, an underline, a link, two columns and a table. The fonts are
Latin Modern (GUST licence) and Liberation Serif (OFL), which may be embedded.

Kept out of generate.py because it needs those programs; the files are checked in.
"""

import os
import shutil
import subprocess
import tempfile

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


def made(folder: str, source: str, *command: str) -> str:
    environment = dict(os.environ, SOURCE_DATE_EPOCH="1767225600", FORCE_SOURCE_DATE="1")
    done = subprocess.run([*command, source], cwd=folder, env=environment, capture_output=True, check=False)
    result = os.path.join(folder, os.path.splitext(source)[0] + ".pdf")
    if not os.path.exists(result):
        raise RuntimeError(done.stdout.decode(errors="replace")[-2000:])
    return result


def main() -> None:
    words = {"justified": JUSTIFIED, "letters": LETTERS, "left": LEFT, "right": RIGHT}
    type1 = r"\usepackage[T1]{fontenc}\usepackage{lmodern}\input{glyphtounicode}\pdfgentounicode=1"
    engines = {"pdftex": ("pdflatex", type1), "luatex": ("lualatex", r"\usepackage{fontspec}"),
               "xetex": ("xelatex", r"\usepackage{fontspec}")}
    with tempfile.TemporaryDirectory() as folder:
        for name, (command, fonts) in engines.items():
            with open(os.path.join(folder, f"{name}.tex"), "w", encoding="utf-8") as file:
                file.write(TEX % (words | {"fonts": fonts}))
            shutil.copy(made(folder, f"{name}.tex", command, "-interaction=batchmode"),
                        os.path.join(HERE, f"typeset_{name}.pdf"))
        with open(os.path.join(folder, "office.fodt"), "w", encoding="utf-8") as file:
            file.write(ODT % words)
        shutil.copy(made(folder, "office.fodt", "soffice", f"-env:UserInstallation=file://{folder}/profile",
                         "--headless", "--convert-to", "pdf"),
                    os.path.join(HERE, "typeset_libreoffice.pdf"))


if __name__ == "__main__":
    main()
