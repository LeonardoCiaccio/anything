#!/usr/bin/env python3
"""Makes the home folder that the demo video searches.

Usage: make_corpus.py OUT_DIR [--small]

A few dozen documents written by hand (budgets, a project, a journey, scans
and a photographed receipt), and around them some forty thousand files of
the kind a home folder fills up with (notes, source code, music), so that
the times the program shows are those of a real search. `--small` leaves
those out.

Requires python-docx, python-pptx, openpyxl, reportlab and Pillow, and, for
the older and the OpenDocument formats, LibreOffice (soffice) on PATH; where
it is missing those few files are left out.
"""
import os
import random
import shutil
import subprocess
import sys
import tempfile
import time
import zipfile

out = os.path.abspath(sys.argv[1])
small = "--small" in sys.argv[2:]
os.makedirs(out, exist_ok=True)
random.seed(4471)
NOW = time.time()
DAY = 86400


def path(*parts):
    full = os.path.join(out, *parts)
    os.makedirs(os.path.dirname(full), exist_ok=True)
    return full


def aged(file, days):
    """Sets the time a file was last changed to so many days ago."""
    when = NOW - days * DAY
    os.utime(file, (when, when))


def write(parts, text, days=30):
    file = path(*parts)
    with open(file, "w", encoding="utf-8") as f:
        f.write(text)
    aged(file, days)
    return file


# ------------------------------------------------------------ spreadsheets
import openpyxl
from openpyxl.styles import Font

wb = openpyxl.Workbook()
ws = wb.active
ws.title = "Budget 2026"
ws.append(["Department", "Budget", "Spent", "Remaining"])
for row in [
    ("Marketing", 85000, 31200, 53800),
    ("Engineering", 160000, 88400, 71600),
    ("Operations", 42000, 19750, 22250),
    ("Travel", 18000, 6100, 11900),
    ("Training", 12000, 2300, 9700),
]:
    ws.append(row)
for cell in ws[1]:
    cell.font = Font(bold=True)
ws2 = wb.create_sheet("Notes")
ws2.append(["The budget for 2026 was approved by the board on 14 November."])
ws2.append(["Engineering includes the contractors for Project Apollo."])
wb.save(path("Documents", "Finance", "Budget 2026.xlsx"))
aged(path("Documents", "Finance", "Budget 2026.xlsx"), 2)

wb = openpyxl.Workbook()
ws = wb.active
ws.title = "Risks"
ws.append(["Risk", "Likelihood", "Impact", "Owner", "Mitigation"])
for row in [
    ("Billing migration slips", "Medium", "High", "Priya", "Freeze the legacy screens in March"),
    ("Contractor budget overrun", "Low", "Medium", "Jonas", "Monthly review against the approved budget"),
    ("Supplier Northwind delivers late", "Medium", "Medium", "Mei", "Second supplier on standby"),
]:
    ws.append(row)
wb.save(path("Documents", "Apollo", "Risk register.xlsx"))
aged(path("Documents", "Apollo", "Risk register.xlsx"), 9)

wb = openpyxl.Workbook()
ws = wb.active
ws.title = "March"
ws.append(["Date", "What", "Amount"])
for row in [
    ("2026-03-02", "Train to Hamburg", 84.50),
    ("2026-03-02", "Hotel, one night", 129.00),
    ("2026-03-09", "Team lunch", 212.40),
    ("2026-03-17", "Conference ticket", 480.00),
    ("2026-03-24", "Taxi to the airport", 38.00),
]:
    ws.append(row)
expenses = path("Documents", "Finance", "Expenses March.xlsx")
wb.save(expenses)
aged(expenses, 250)

wb = openpyxl.Workbook()
ws = wb.active
ws.title = "Sheet"
ws.append(["Region", "Sales", "Budget"])
for row in [("North", 412000, 400000), ("South", 388000, 395000), ("West", 301500, 310000)]:
    ws.append(row)
sales = path("Documents", "Archive", "Sales 2018.xlsx")
wb.save(sales)

# ------------------------------------------------------------------- words
import docx

d = docx.Document()
d.add_heading("Project Apollo: plan", 0)
d.add_paragraph(
    "Apollo replaces the legacy billing screens before the end of the year. "
    "The project budget of 240,000 was approved in September and covers two "
    "contractors until December."
)
d.add_heading("Milestones", 1)
for line in [
    "March: the legacy screens are frozen; only fixes go in.",
    "June: invoices are written by the new service for the first customers.",
    "September: every customer has moved; we receive payments through the new service only.",
    "November: the old system is switched off.",
]:
    d.add_paragraph(line, style="List Bullet")
d.add_heading("Who", 1)
d.add_paragraph("Priya leads the project. Jonas looks after the budget, Mei after the suppliers.")
plan = path("Documents", "Apollo", "Project plan.docx")
d.save(plan)
aged(plan, 5)

d = docx.Document()
d.add_heading("Proposal: a new website", 0)
d.add_paragraph(
    "We propose to rebuild the website in three phases: audit, design system, and rollout. "
    "The estimated budget for all three phases is 58,000, including photography."
)
d.add_paragraph("We would be glad to receive your comments by the end of the month.")
proposal = path("Projects", "website redesign", "Proposal.docx")
d.save(proposal)
aged(proposal, 40)

d = docx.Document()
d.add_heading("Lisbon, 14 to 18 May", 0)
for line in [
    "Day 1: Arrive 11:20, tram 28 to Alfama, dinner at the harbour.",
    "Day 2: Belem: the tower, the monastery, pastries.",
    "Day 3: Day trip to Sintra. Keep the daily budget under 120 euros.",
    "Day 4: Museums, the flea market, fado in the evening.",
    "Flights: outbound Friday 07:40, return Tuesday 19:05.",
]:
    d.add_paragraph(line)
lisbon = path("Documents", "Travel", "Lisbon itinerary.docx")
d.save(lisbon)

d = docx.Document()
d.add_heading("Annual report 2019", 0)
d.add_paragraph(
    "Revenue grew by eleven percent while operating costs stayed within budget for the "
    "third year in a row. The board thanks everyone who made this possible."
)
annual = path("Documents", "Archive", "Annual report 2019.docx")
d.save(annual)

# ------------------------------------------------------------------ slides
from pptx import Presentation

p = Presentation()
s = p.slides.add_slide(p.slide_layouts[0])
s.shapes.title.text = "Apollo kickoff"
s.placeholders[1].text = "Scope, team, budget and timeline"
s = p.slides.add_slide(p.slide_layouts[1])
s.shapes.title.text = "Budget and timeline"
s.placeholders[1].text = "Approved budget: 240,000\nFirst release in June\nEvery customer moved by September"
s = p.slides.add_slide(p.slide_layouts[1])
s.shapes.title.text = "Risks"
s.placeholders[1].text = "The billing migration\nSuppliers: Northwind delivers the card readers"
slides = path("Documents", "Apollo", "Kickoff slides.pptx")
p.save(slides)
aged(slides, 12)

# -------------------------------------------------------------------- PDFs
from reportlab.lib.pagesizes import A4
from reportlab.lib.styles import getSampleStyleSheet
from reportlab.lib.units import mm
from reportlab.platypus import Paragraph, SimpleDocTemplate, Spacer, Table, TableStyle
from reportlab.lib import colors

styles = getSampleStyleSheet()


def pdf(parts, title, blocks, days):
    file = path(*parts)
    doc = SimpleDocTemplate(file, pagesize=A4, leftMargin=25 * mm, rightMargin=25 * mm,
                            topMargin=25 * mm, bottomMargin=25 * mm, title=title)
    story = [Paragraph(title, styles["Title"]), Spacer(1, 6 * mm)]
    for block in blocks:
        if isinstance(block, str):
            story.append(Paragraph(block, styles["BodyText"]))
            story.append(Spacer(1, 4 * mm))
        else:
            table = Table(block, hAlign="LEFT")
            table.setStyle(TableStyle([
                ("GRID", (0, 0), (-1, -1), 0.5, colors.grey),
                ("BACKGROUND", (0, 0), (-1, 0), colors.whitesmoke),
                ("FONTNAME", (0, 0), (-1, 0), "Helvetica-Bold"),
            ]))
            story.append(table)
            story.append(Spacer(1, 6 * mm))
    doc.build(story)
    aged(file, days)


pdf(("Documents", "Finance", "Q3 budget review.pdf"), "Q3 budget review", [
    "<b>Summary.</b> Spending in the third quarter stayed four percent below the approved "
    "budget. Marketing and travel were under plan; engineering was slightly over because "
    "of contractor costs.",
    [["Department", "Budget", "Spent"], ["Marketing", "21,250", "17,900"],
     ["Engineering", "40,000", "42,300"], ["Travel", "4,500", "2,100"]],
    "<b>Marketing.</b> The campaign budget was only partly used: the autumn launch moved "
    "to October, so 21,000 carries over to the fourth quarter.",
    "<b>Engineering.</b> Two additional contractors joined Project Apollo in August. The "
    "overrun of 9,300 is covered by the contingency in the project budget.",
    "<b>Travel.</b> Most meetings remained remote. The travel budget for next year can be "
    "reduced by a fifth without affecting customer visits.",
    "<b>Outlook.</b> We expect to close the year within two percent of the annual budget. "
    "A detailed forecast follows with the November report.",
], 1)

pdf(("Documents", "Finance", "Invoice 4471 Northwind.pdf"), "Invoice 4471", [
    "Northwind Traders Ltd. &nbsp;&middot;&nbsp; 12 Harbour Road &nbsp;&middot;&nbsp; Bristol",
    "Invoice date: 3 November 2026. Payment is due within 30 days.",
    [["Item", "Quantity", "Price"], ["Card reader, model C2", "40", "3,960.00"],
     ["Mounting kit", "40", "380.00"], ["Delivery", "1", "65.00"], ["Total due", "", "4,405.00"]],
    "Thank you for your order. Please quote the invoice number with your payment.",
], 20)

pdf(("Documents", "Travel", "Boarding pass.pdf"), "Boarding pass", [
    "Passenger: A. Lindqvist. Flight TP 573 to Lisbon, Friday 14 May, gate B22, seat 17A.",
    "Boarding closes 07:10. One piece of cabin baggage.",
], 200)

pdf(("Documents", "Finance", "Tax return 2025.pdf"), "Tax return 2025", [
    "Income from employment, interest and the sale of the car. Receipts are kept in the "
    "folder Scans. Filed on 2 April 2026; the refund was received in June.",
], 240)

# --------------------------------------------------------- text and source
write(("Documents", "Apollo", "Meeting notes.md"), """# Apollo weekly

- Billing export: the nightly job failed twice; it needs a manual fix.
- Design review moved to Thursday.
- Budget: contractor extension approved until December.
- Northwind confirmed the delivery of the card readers for the 20th.
- Next week: demo of the invoice screen.
""", 3)

write(("Documents", "Apollo", "Architecture.md"), """# How Apollo is put together

The new billing service receives orders over a queue, writes invoices and
sends them out at night. Nothing in it talks to the legacy database directly.

## Parts

- `orders`: takes orders from the queue and checks them.
- `invoices`: numbers, renders and stores invoices.
- `mailer`: sends what `invoices` wrote.
""", 60)

write(("Documents", "Travel", "Packing list.txt"), """Passport, tickets, charger
Rain jacket (Lisbon in May: showers)
Walking shoes
Camera, spare battery
Guide book
""", 210)

write(("Documents", "Recipes", "Lemon cake.md"), """# Lemon cake

200 g butter, 200 g sugar, 4 eggs, 200 g flour, 2 lemons.

Beat butter and sugar, add the eggs one by one, fold in the flour and the
zest. Bake 45 minutes at 175 degrees. Pour the juice over it while warm.
""", 400)

write(("Projects", "tools", "budget_report.py"), '''"""Summarise spending against the budget, per department."""
import csv
import sys


def load(path):
    with open(path, newline="") as f:
        return list(csv.DictReader(f))


def report(rows):
    for row in rows:
        left = float(row["budget"]) - float(row["spent"])
        print(f"{row['department']:<14} {left:>10.2f}")


if __name__ == "__main__":
    report(load(sys.argv[1]))
''', 15)

write(("Projects", "website redesign", "style-guide.html"), """<!doctype html>
<html><head><title>Style guide</title></head><body>
<h1>Style guide</h1>
<p>Use the primary colour for calls to action only.</p>
<p>Photography budget: plan one shoot per quarter.</p>
<p>Headlines are set in the display face, body text in the text face.</p>
</body></html>
""", 45)

write(("Projects", "tools", "README.md"), """# tools

Small scripts for the monthly reports. `budget_report.py` prints what is
left of each department's budget.
""", 15)

# ------------------------------------------------------------------ a book
book = path("Documents", "Books", "The Time Machine.epub")
with zipfile.ZipFile(book, "w") as z:
    z.writestr("mimetype", "application/epub+zip", compress_type=zipfile.ZIP_STORED)
    z.writestr("META-INF/container.xml", """<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
<rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>""")
    z.writestr("book.opf", """<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
<metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="id">time-machine</dc:identifier>
<dc:title>The Time Machine</dc:title><dc:creator>H. G. Wells</dc:creator><dc:language>en</dc:language></metadata>
<manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/></manifest>
<spine><itemref idref="c1"/></spine></package>""")
    z.writestr("c1.xhtml", """<?xml version="1.0"?>
<html xmlns="http://www.w3.org/1999/xhtml"><head><title>I</title></head><body>
<h1>I</h1>
<p>The Time Traveller (for so it will be convenient to speak of him) was expounding a
recondite matter to us. His grey eyes shone and twinkled, and his usually pale face was
flushed and animated. The fire burned brightly, and the soft radiance of the incandescent
lights in the lilies of silver caught the bubbles that flashed and passed in our glasses.</p>
</body></html>""")
aged(book, 700)

# ------------------------------------------- scans: pictures of written text
from PIL import Image, ImageDraw, ImageFilter, ImageFont


def font(name, size):
    for folder in ("/usr/share/fonts/truetype/dejavu", "/Library/Fonts",
                   "/System/Library/Fonts/Supplemental", "/System/Library/Fonts"):
        file = os.path.join(folder, name)
        if os.path.exists(file):
            return ImageFont.truetype(file, size)
    for fallback in ("Times New Roman.ttf", "Arial.ttf", "Helvetica.ttc"):
        for folder in ("/System/Library/Fonts/Supplemental", "/System/Library/Fonts"):
            file = os.path.join(folder, fallback)
            if os.path.exists(file):
                return ImageFont.truetype(file, size)
    return ImageFont.load_default(size)


def speckle(picture, amount):
    """A scanner's dust: a few grey dots."""
    draw = ImageDraw.Draw(picture)
    for _ in range(amount):
        x, y = random.randrange(picture.width), random.randrange(picture.height)
        draw.point((x, y), fill=random.choice([(120, 120, 120), (170, 170, 170)]))


# A letter, as a scanner saves it: a PDF that is one picture.
page = Image.new("RGB", (1654, 2339), (250, 249, 245))
draw = ImageDraw.Draw(page)
serif, bold = font("DejaVuSerif.ttf", 40), font("DejaVuSerif-Bold.ttf", 46)
draw.text((180, 200), "Harbour Insurance", font=bold, fill=(25, 25, 30))
draw.text((180, 270), "4 Quay Street, Bristol", font=serif, fill=(25, 25, 30))
letter = [
    "17 October 2026",
    "",
    "Dear Ms Lindqvist,",
    "",
    "we are pleased to confirm that your claim number 88-2041",
    "has been accepted. The repair of the water damage in the",
    "kitchen is covered in full.",
    "",
    "You will receive the payment of 1,860.00 within ten",
    "working days. Please keep the invoice of the plumber",
    "with your records.",
    "",
    "Yours sincerely,",
    "",
    "R. Okafor",
    "Claims department",
]
for number, line in enumerate(letter):
    draw.text((180, 480 + number * 78), line, font=serif, fill=(30, 30, 35))
page = page.rotate(0.7, resample=Image.BICUBIC, fillcolor=(250, 249, 245))
speckle(page, 900)
page = page.filter(ImageFilter.GaussianBlur(0.6))
scan = path("Documents", "Scans", "scan_0031.pdf")
page.save(scan, "PDF", resolution=200.0)
aged(scan, 45)

# A receipt, photographed on a table.
table = Image.new("RGB", (1500, 2000), (96, 70, 48))
grain = ImageDraw.Draw(table)
for y in range(0, 2000, 7):
    shade = random.randrange(-10, 10)
    grain.line([(0, y), (1500, y + random.randrange(-3, 3))],
               fill=(96 + shade, 70 + shade, 48 + shade), width=3)
paper = Image.new("RGBA", (860, 1500), (247, 245, 238, 255))
draw = ImageDraw.Draw(paper)
mono, mono_bold = font("DejaVuSansMono.ttf", 40), font("DejaVuSansMono-Bold.ttf", 52)
draw.text((430, 110), "CAFE ALFAMA", font=mono_bold, fill=(30, 30, 30), anchor="mm")
draw.text((430, 180), "Rua da Madalena 8, Lisbon", font=mono, fill=(30, 30, 30), anchor="mm")
receipt = [
    ("2 Espresso", "3.00"),
    ("1 Galao", "2.20"),
    ("3 Pastel de nata", "4.50"),
    ("1 Sandwich", "6.80"),
    ("", ""),
    ("TOTAL", "16.50"),
    ("Card payment", "16.50"),
]
for number, (what, price) in enumerate(receipt):
    y = 320 + number * 86
    draw.text((70, y), what, font=mono, fill=(30, 30, 30))
    draw.text((790, y), price, font=mono, fill=(30, 30, 30), anchor="ra")
draw.text((430, 1020), "15 May 2026  13:42", font=mono, fill=(30, 30, 30), anchor="mm")
draw.text((430, 1130), "Obrigado!", font=mono_bold, fill=(30, 30, 30), anchor="mm")
paper = paper.rotate(-3, resample=Image.BICUBIC, expand=True)
shadow = Image.new("RGBA", paper.size, (0, 0, 0, 0))
shadow.paste((0, 0, 0, 110), mask=paper.split()[3])
shadow = shadow.filter(ImageFilter.GaussianBlur(14))
table.paste(shadow, (318, 268), shadow)
table.paste(paper, (300, 240), paper)
photo = path("Pictures", "2026", "Lisbon", "IMG_2291.jpg")
table.save(photo, quality=88)
aged(photo, 200)

# A screenshot: small print, as on a screen.
shot = Image.new("RGB", (1280, 720), (245, 246, 248))
draw = ImageDraw.Draw(shot)
sans, sans_bold = font("DejaVuSans.ttf", 22), font("DejaVuSans-Bold.ttf", 28)
draw.rectangle([0, 0, 1280, 64], fill=(36, 41, 54))
draw.text((28, 18), "Orders  ›  Northwind Traders", font=sans_bold, fill=(255, 255, 255))
lines = [
    "Order 20417 was shipped on 28 November.",
    "Tracking number: NW-558-204-17",
    "40 card readers, model C2, and 40 mounting kits",
    "Expected delivery: Thursday, 3 December",
    "Status: on its way",
]
for number, line in enumerate(lines):
    draw.text((48, 120 + number * 58), line, font=sans, fill=(40, 44, 52))
screenshot = path("Pictures", "Screenshots", "Screenshot 2026-11-28.png")
shot.save(screenshot)
aged(screenshot, 6)

# ------------------------------------- the older and the OpenDocument formats
soffice = shutil.which("soffice")
conversions = [
    (lisbon, "odt"),
    (annual, "doc"),
    (sales, "xls"),
    (expenses, "ods"),
]
if soffice:
    with tempfile.TemporaryDirectory() as profile:
        for source, kind in conversions:
            subprocess.run(
                [soffice, f"-env:UserInstallation=file://{profile}", "--headless",
                 "--convert-to", kind, "--outdir", os.path.dirname(source), source],
                check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            os.remove(source)
else:
    print("no LibreOffice: the files stay in the formats they were written in")
for source, kind in conversions:
    for file in (os.path.splitext(source)[0] + "." + kind, source):
        if os.path.exists(file):
            aged(file, {"odt": 205, "doc": 2400, "xls": 2900, "ods": 250}[kind])

# ----------------------------------------- what a home folder fills up with
# (None of the words that the video searches for is in here.)
NOUNS = """harbour garden window engine ledger meadow copper signal lantern orchard
thread anchor compass marble canvas pepper violin saddle timber feather granite
mirror puzzle ribbon summit tunnel velvet walnut zenith basket candle dragon
ember falcon glacier hammer island jungle kettle ladder magnet needle ocean
parcel quartz rocket shadow temple umbrella valley whistle yonder""".split()
VERBS = """measure gather polish repair deliver collect arrange compare borrow carry
follow paint plant print remove settle travel wander answer divide enter finish
handle listen notice order prefer remind select""".split()
ADJECTIVES = """quiet early bright narrow gentle hollow modern patient rapid silver
steady sudden tender useful violet wooden yellow distant curious""".split()
TOPICS = """standup retro ideas reading journal garden workshop errands review
planning sketch draft outline summary agenda""".split()
LANGUAGES = [("rs", "fn {v}_{n}() -> usize {{\n    // {a} {n}\n    {k}\n}}\n"),
             ("py", "def {v}_{n}():\n    # {a} {n}\n    return {k}\n"),
             ("js", "export function {v}{N}() {{\n  // {a} {n}\n  return {k};\n}}\n"),
             ("go", "func {v}{N}() int {{\n\t// {a} {n}\n\treturn {k}\n}}\n"),
             ("c", "int {v}_{n}(void) {{\n    /* {a} {n} */\n    return {k};\n}}\n")]
ARTISTS = ["The Lanterns", "Marble Summit", "Quiet Harbour", "Velvet Tunnel", "Ember & Falcon",
           "Copper Meadow", "Walnut Street", "Glacier Signal", "Orchard Thread", "Yonder Valley"]


def sentence():
    return (f"The {random.choice(ADJECTIVES)} {random.choice(NOUNS)} will "
            f"{random.choice(VERBS)} the {random.choice(NOUNS)}.")


def fill():
    made = 0
    # Notes: twelve years of them.
    for year in range(2015, 2027):
        for number in range(1000):
            month, day = random.randrange(1, 13), random.randrange(1, 29)
            topic = random.choice(TOPICS)
            file = path("Documents", "Notes", str(year),
                        f"{year}-{month:02}-{day:02} {topic} {number:03}.md")
            with open(file, "w") as f:
                f.write(f"# {topic.capitalize()}\n\n" + " ".join(sentence() for _ in range(6)) + "\n")
            aged(file, 20 + (2026 - year) * 365 + random.randrange(300))
            made += 1
    # Source code: forty projects.
    for project in range(40):
        name = f"{random.choice(NOUNS)}-{random.choice(NOUNS)}"
        kind, body = random.choice(LANGUAGES)
        for module in range(25):
            folder = random.choice(NOUNS)
            for number in range(20):
                v, n, a = random.choice(VERBS), random.choice(NOUNS), random.choice(ADJECTIVES)
                file = path("Projects", name, "src", f"{folder}_{module}", f"{v}_{n}_{number}.{kind}")
                with open(file, "w") as f:
                    f.write(body.format(v=v, n=n, N=n.capitalize(), a=a, k=random.randrange(1000)))
                aged(file, 30 + project * 40 + random.randrange(200))
                made += 1
    # Music: names only.
    for artist in ARTISTS:
        for album in range(8):
            title = f"{random.choice(ADJECTIVES).capitalize()} {random.choice(NOUNS).capitalize()}"
            for track in range(1, 101):
                file = path("Music", artist, title,
                            f"{track:02} {random.choice(VERBS).capitalize()} the {random.choice(NOUNS)}.mp3")
                open(file, "w").close()
                aged(file, 400 + album * 300 + random.randrange(100))
                made += 1
    return made


if not small:
    print(f"{fill()} more files")

# A folder is as old as the newest thing in it.
for folder, _, files in os.walk(out, topdown=False):
    inside = [os.path.getmtime(os.path.join(folder, name)) for name in os.listdir(folder)]
    if inside:
        os.utime(folder, (max(inside), max(inside)))
print(out)
