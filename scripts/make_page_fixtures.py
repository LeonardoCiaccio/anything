#!/usr/bin/env python3
"""Generate the fixture for the page preview tests: a typed PDF whose pages
are turned and cropped in every way a viewer has to get right.

Usage: make_page_fixtures.py OUT_DIR
Requires: reportlab.
"""
import os, sys

from reportlab.pdfgen import canvas

out = os.path.abspath(sys.argv[1])
os.makedirs(out, exist_ok=True)

WIDTH, HEIGHT = 420, 595
pdf = canvas.Canvas(os.path.join(out, "turned.pdf"), pagesize=(WIDTH, HEIGHT),
                    pageCompression=1)
pdf.setTitle("Turned and cropped pages")


def sheet(lines, rotation=0, crop=None):
    """A page with its lines at the top left of the sheet as it was typed
    and a mark at the bottom right, shown turned by `rotation`."""
    pdf.setPageRotation(rotation)
    pdf.setCropBox(crop)
    # For a quarter turn reportlab lays the sheet on its side, so that the
    # page comes out upright again: the typing has to follow.
    width, height = (HEIGHT, WIDTH) if rotation in (90, 270) else (WIDTH, HEIGHT)
    pdf.setFont("Helvetica", 15)
    y = height - 60
    for line in lines:
        pdf.drawString(40, y, line)
        y -= 26
    pdf.setFont("Helvetica", 11)
    pdf.drawString(width - 130, 40, "cornerstone mark")
    pdf.showPage()


sheet([
    "Upright page about the kingfisher census",
    "The tally was kept going counter-",
    "clockwise around the reservoir.",
])
sheet(["Quarter turn page with the heron ledger"], rotation=90)
sheet(["Half turn page with the osprey ledger"], rotation=180)
sheet(["Three quarter turn page for the bittern ledger"], rotation=270)
# Only the upper left part of this sheet is shown; the mark is cut away.
sheet(["Cropped page with the puffin register"], crop=(20, 295, 320, 575))
pdf.save()

for name in sorted(os.listdir(out)):
    print(f"{os.path.getsize(os.path.join(out, name)):8d}  {name}")
