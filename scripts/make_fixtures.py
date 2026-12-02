#!/usr/bin/env python3
"""Generate small test fixtures for every supported document format.

Usage: make_fixtures.py OUT_DIR
Requires: python-docx, python-pptx, openpyxl, and LibreOffice (soffice) on PATH
for the legacy/ODF/PDF conversions.
"""
import os, subprocess, sys, zipfile, shutil, tempfile

out = os.path.abspath(sys.argv[1])
os.makedirs(out, exist_ok=True)

# ---------------------------------------------------------------- DOCX
import docx
from docx.shared import Pt

d = docx.Document()
d.add_heading("Quarterly Zebrafish Report", 0)
d.add_paragraph("The marmalade sandwich was consumed by Paddington at noon.")
p = d.add_paragraph("Split ")
r = p.add_run("run")
r.bold = True
p.add_run("ning words must stay joined: extra")
p.add_run("ordinary.")
d.add_paragraph("Unicode check: naïve café résumé Zürich Ελληνικά 日本語のテキスト.")
t = d.add_table(rows=2, cols=2)
t.cell(0, 0).text = "tablecellalpha"
t.cell(0, 1).text = "tablecellbeta"
t.cell(1, 0).text = "tablecellgamma"
t.cell(1, 1).text = "42"
sec = d.sections[0]
sec.header.paragraphs[0].text = "headerquokka confidential"
sec.footer.paragraphs[0].text = "footerwombat page"
d.core_properties.title = "Zebrafish Title Property"
d.core_properties.author = "Ada Lovelace"
d.save(os.path.join(out, "sample.docx"))

# ---------------------------------------------------------------- PPTX
from pptx import Presentation
from pptx.util import Inches

prs = Presentation()
s = prs.slides.add_slide(prs.slide_layouts[0])
s.shapes.title.text = "Platypus Strategy Deck"
s.placeholders[1].text = "subtitle about monotremes"
s2 = prs.slides.add_slide(prs.slide_layouts[1])
s2.shapes.title.text = "Second Slide Heading"
tf = s2.placeholders[1].text_frame
tf.text = "bulletpointaardvark first"
tf.add_paragraph().text = "bulletpointbadger second"
s2.notes_slide.notes_text_frame.text = "speakernotesnarwhal remember this"
s3 = prs.slides.add_slide(prs.slide_layouts[5])
s3.shapes.title.text = "Table slide"
tbl = s3.shapes.add_table(2, 2, Inches(1), Inches(2), Inches(6), Inches(1.5)).table
tbl.cell(0, 0).text = "pptcellocelot"
tbl.cell(1, 1).text = "pptcellpangolin"
prs.save(os.path.join(out, "sample.pptx"))

# ---------------------------------------------------------------- XLSX
import openpyxl

wb = openpyxl.Workbook()
ws = wb.active
ws.title = "Inventory"
ws.append(["item", "quantity", "note"])
ws.append(["sprocketwidget", 1250, "restock in March"])
ws.append(["flangegasket", 37.5, "discontinued"])
ws["E1"] = "=SUM(B2:B3)"
ws2 = wb.create_sheet("Budgetsheet")
ws2.append(["department", "amount"])
ws2.append(["xylophonedept", 98765])
wb.save(os.path.join(out, "sample.xlsx"))

# ---------------------------------------------------------------- text encodings
open(os.path.join(out, "utf8.txt"), "w", encoding="utf-8").write(
    "Plain UTF-8 text with a needlehaystack token.\nSecond line: naïve café.\n")
open(os.path.join(out, "utf8bom.txt"), "wb").write(
    b"\xef\xbb\xbf" + "bomtoken at start of file\n".encode("utf-8"))
open(os.path.join(out, "utf16le.txt"), "wb").write(
    b"\xff\xfe" + "UTF-16 little endian sixteenle token\r\n".encode("utf-16-le"))
open(os.path.join(out, "utf16be.txt"), "wb").write(
    b"\xfe\xff" + "UTF-16 big endian sixteenbe token\r\n".encode("utf-16-be"))
open(os.path.join(out, "latin1.txt"), "wb").write(
    "Texte en français: déjà vu, garçon, élève latinonetoken. Les élèves étaient très contents de leur séjour à l'étranger.\n".encode("latin-1"))
open(os.path.join(out, "sjis.txt"), "wb").write(
    "これは日本語のテキストです。検索エンジンのテストに使います。東京都は日本の首都です。\n".encode("shift_jis"))
open(os.path.join(out, "binary.txt"), "wb").write(bytes(range(256)) * 64)
open(os.path.join(out, "notes.md"), "w").write(
    "# Markdown heading\n\nSome *markdowntoken* content with `code`.\n")
open(os.path.join(out, "main.rs"), "w").write(
    "fn main() {\n    let rustsourcetoken = 42;\n    println!(\"{}\", rustsourcetoken);\n}\n")
open(os.path.join(out, "data.csv"), "w").write(
    "name,city\ncsvtokenalice,Paris\ncsvtokenbob,Berlin\n")
open(os.path.join(out, "data.json"), "w").write(
    '{"key": "jsontokenvalue", "n": [1, 2, 3]}\n')
open(os.path.join(out, "page.html"), "w").write(
    "<html><head><title>htmltitletoken</title><style>.x{color:red}</style>"
    "<script>var scripttokenhidden = 1;</script></head><body><h1>Heading</h1>"
    "<p>Paragraph with htmlbodytoken &amp; entity&nbsp;caf&eacute;.</p></body></html>\n")
# BS avoids spelling a backslash-u escape literally in this script.
BS = chr(92)
open(os.path.join(out, "sample.rtf"), "w").write(
    r"{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0 Arial;}}{\*\generator hiddengenerator;}"
    r"\f0\fs24 Rich text rtftokenfoo with \b bold\b0  and caf\'e9 and " + BS + r"u8364? euro.\par Second rtfparagraph.\par}")

# ---------------------------------------------------------------- EPUB
with zipfile.ZipFile(os.path.join(out, "sample.epub"), "w") as z:
    z.writestr("mimetype", "application/epub+zip", compress_type=zipfile.ZIP_STORED)
    z.writestr("META-INF/container.xml",
        '<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">'
        '<rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>')
    z.writestr("OEBPS/content.opf",
        '<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">'
        '<metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Epub Title</dc:title><dc:identifier id="id">x</dc:identifier></metadata>'
        '<manifest><item id="c2" href="ch2.xhtml" media-type="application/xhtml+xml"/>'
        '<item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest>'
        '<spine><itemref idref="c1"/><itemref idref="c2"/></spine></package>')
    z.writestr("OEBPS/ch1.xhtml",
        '<html xmlns="http://www.w3.org/1999/xhtml"><body><h1>Chapter One</h1><p>epubtokenfirst chapter text.</p></body></html>',
        compress_type=zipfile.ZIP_DEFLATED)
    z.writestr("OEBPS/ch2.xhtml",
        '<html xmlns="http://www.w3.org/1999/xhtml"><body><h1>Chapter Two</h1><p>epubtokensecond chapter text.</p></body></html>',
        compress_type=zipfile.ZIP_DEFLATED)

# ---------------------------------------------------------------- LibreOffice conversions
soffice = shutil.which("soffice") or shutil.which("libreoffice")
if soffice:
    profile = tempfile.mkdtemp(prefix="lo-profile-")
    def conv(src, fmt, filt=None):
        target = fmt if not filt else f"{fmt}:{filt}"
        subprocess.run([soffice, f"-env:UserInstallation=file://{profile}", "--headless",
                        "--convert-to", target, "--outdir", out, os.path.join(out, src)],
                       check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=180)
    conv("sample.docx", "doc", "MS Word 97")
    conv("sample.docx", "odt")
    conv("sample.docx", "pdf")
    conv("sample.pptx", "ppt", "MS PowerPoint 97")
    conv("sample.pptx", "odp")
    conv("sample.xlsx", "xls", "MS Excel 97")
    conv("sample.xlsx", "ods")
    shutil.rmtree(profile, ignore_errors=True)
else:
    print("warning: LibreOffice not found; legacy/ODF/PDF fixtures skipped", file=sys.stderr)

for f in sorted(os.listdir(out)):
    print(f"{os.path.getsize(os.path.join(out, f)):8d}  {f}")
