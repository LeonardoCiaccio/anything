#!/usr/bin/env python3
"""Generate the fixtures for the text recognition tests: scans and pictures
with known words in them.

Usage: make_ocr_fixtures.py OUT_DIR
Requires: Pillow, reportlab and the Liberation fonts.
"""
import io, os, random, sys

from PIL import Image, ImageDraw, ImageFilter, ImageFont
from reportlab.lib.utils import ImageReader
from reportlab.pdfgen import canvas

out = os.path.abspath(sys.argv[1])
os.makedirs(out, exist_ok=True)

FONTS = "/usr/share/fonts/truetype/liberation"
SERIF = os.path.join(FONTS, "LiberationSerif-Regular.ttf")
SANS = os.path.join(FONTS, "LiberationSans-Regular.ttf")


def page(lines, size=(1240, 874), font=SERIF, points=34, margin=90, ink=0, paper=255):
    """A sheet of paper with the given lines printed on it, in grey."""
    image = Image.new("L", size, paper)
    draw = ImageDraw.Draw(image)
    face = ImageFont.truetype(font, points)
    y = margin
    for line in lines:
        draw.text((margin, y), line, font=face, fill=ink)
        y += int(points * 1.7)
    return image


def scanned(image, seed):
    """What a scanner makes of a sheet: a little askew, a little soft, specks."""
    rng = random.Random(seed)
    image = image.rotate(0.5, resample=Image.BICUBIC, fillcolor=255)
    image = image.filter(ImageFilter.GaussianBlur(0.5))
    pixels = image.load()
    for _ in range(300):
        pixels[rng.randrange(image.width), rng.randrange(image.height)] = rng.randrange(40, 200)
    return image


def bilevel(image):
    return image.point(lambda v: 255 if v > 150 else 0).convert("1")


# ------------------------------------------------- scan.pdf: two faxed pages
first = scanned(page([
    "Harbour ledger of the schooner Pelican",
    "The cargo of nutmeg was weighed at Zanzibar",
    "and entered under number 4471 by the purser.",
    "Nothing was declared for the customs house.",
]), 1)
second = scanned(page([
    "Second sheet of the ledger",
    "The lighthouse keeper signed for forty barrels",
    "of lamp oil delivered before the equinox.",
]), 2)
bilevel(first).save(os.path.join(out, "scan.pdf"), save_all=True,
                    append_images=[bilevel(second)], resolution=150)

# ------------------------------------- mixed.pdf: a typed page and a scanned one
sheet = scanned(page([
    "Handed in on paper",
    "Tide tables for Reykjavik were attached",
    "by the cartographer in the spring.",
]), 3)
width, height = 595, 419
pdf = canvas.Canvas(os.path.join(out, "mixed.pdf"), pagesize=(width, height))
pdf.setFont("Helvetica", 14)
pdf.drawString(50, 350, "Typed cover note about the albatross survey.")
pdf.setFont("Times-Roman", 11)
pdf.drawString(50, 325, "The following page was scanned from a paper original.")
pdf.showPage()
buffer = io.BytesIO()
sheet.save(buffer, format="JPEG", quality=60)
buffer.seek(0)
pdf.drawImage(ImageReader(buffer), 0, 0, width=width, height=height)
pdf.showPage()
pdf.save()

# ------------------------------------------------------- note.png: a picture
note = page([
    "Reminder for the museum staff",
    "The walrus exhibition opens on Thursday.",
    "Bring the amber tickets to gate seven.",
], size=(1000, 420), font=SANS, points=36, margin=60)
bilevel(note).save(os.path.join(out, "note.png"), optimize=True)

# ------------------------------- upside-down.png: the same kind of note, turned
turned = page([
    "This sheet went through the scanner",
    "the wrong way up, and yet the words",
    "about the porcupine quartet in Valparaiso",
    "should be found all the same.",
], size=(1000, 480), font=SERIF, points=36, margin=60)
bilevel(turned.rotate(180)).save(os.path.join(out, "upside-down.png"), optimize=True)

# ------------- upside-down-page.png: a full page, turned. So much is written on
# it that a good many words come out convincing even when read the wrong way up.
minutes = page([
    "Minutes of the allotment society, autumn meeting",
    "The treasurer reported that the water rates had risen again and that",
    "nine plots were behind with their rent. It was agreed to write to the",
    "tenants before the frost and to ask the council for a second standpipe.",
    "Mrs Abernathy showed the marrow that had taken the prize at Dunmore,",
    "and the secretary read a letter about the hedgehog sanctuary beside",
    "the railway embankment. The shed roof is to be mended with tarred felt",
    "as soon as the ladders come back from the bowling club.",
    "A vote of thanks was given to the caretaker for clearing the brambles",
    "from the footpath, and the meeting closed at a quarter past nine.",
], size=(1240, 660), points=30, margin=70)
bilevel(minutes.rotate(180)).save(os.path.join(out, "upside-down-page.png"), optimize=True)

# ----------------------------------- screenshot.png: small text, as on a screen
shot = Image.new("RGB", (640, 200), (245, 246, 248))
draw = ImageDraw.Draw(shot)
draw.rectangle((0, 0, 640, 34), fill=(52, 58, 70))
draw.text((14, 9), "Preferences", font=ImageFont.truetype(SANS, 14), fill=(240, 240, 240))
small = ImageFont.truetype(SANS, 13)
for i, line in enumerate([
    "Synchronise the kumquat calendar every morning",
    "Licence key: accepted for the Montevideo office",
    "Version 3.14.159 is up to date",
]):
    draw.text((20, 56 + i * 30), line, font=small, fill=(30, 30, 30))
shot.save(os.path.join(out, "screenshot.png"), optimize=True)

# ------------------------------------------------- fax.tif: a two-page fax
fax1 = bilevel(scanned(page([
    "Fax page one",
    "The order of cinnamon is confirmed",
    "for delivery in the first week of March.",
], size=(1000, 500)), 4))
fax2 = bilevel(scanned(page([
    "Fax page two",
    "Deliver the crates to the pelican wharf",
    "and ask for the harbour master.",
], size=(1000, 500)), 5))
fax1.save(os.path.join(out, "fax.tif"), save_all=True, append_images=[fax2],
          compression="group4", dpi=(150, 150))

# ------------------------------------------- photo.jpg: nothing to read in it
rng = random.Random(6)
photo = Image.new("RGB", (640, 480))
pixels = photo.load()
for y in range(480):
    for x in range(640):
        pixels[x, y] = (40 + x * 150 // 640, 90 + y * 120 // 480, 160 - x * 60 // 640)
draw = ImageDraw.Draw(photo)
for _ in range(60):
    x, y, r = rng.randrange(640), rng.randrange(480), rng.randrange(8, 70)
    draw.ellipse((x - r, y - r, x + r, y + r),
                 fill=tuple(rng.randrange(256) for _ in range(3)))
photo = photo.filter(ImageFilter.GaussianBlur(3))
photo.save(os.path.join(out, "photo.jpg"), quality=70)

# ---------------------------------------------- icon.png: too small to read
Image.new("RGB", (24, 24), (200, 30, 30)).save(os.path.join(out, "icon.png"))

for name in sorted(os.listdir(out)):
    print(f"{os.path.getsize(os.path.join(out, name)):8d}  {name}")
