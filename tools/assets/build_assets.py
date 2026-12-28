#!/usr/bin/env python3
"""Turn real fonts and SVG icons into the small binary files the kernel embeds.

A kernel has no font engine and no SVG renderer, so we do that work once, here,
and store the finished pixels in kernel/assets/. You only need to run this again
if you want to change a font or an icon:

    python3 tools/assets/build_assets.py <folder>

<folder> must contain Inter.ttf, JBM.ttf (JetBrains Mono) and package/icons/
(the unpacked `lucide-static` npm package). Needs Pillow, fonttools, Node and Playwright.
With --icons after the folder, only the icons are rebuilt.

fonts.bin   for each font: 16-byte header, glyph table, 8-bit coverage pixels.
            Every glyph is stored 4 times, shifted by 0, 1/4, 1/2 and 3/4 pixel,
            so letters can be spaced evenly ("subpixel positioning").
icons.bin   name, size and pixels of every icon (8-bit coverage or RGBA).
"""
import json
import os
import struct
import subprocess
import sys
import tempfile

from fontTools.ttLib import TTFont
from PIL import Image, ImageDraw, ImageFont

SRC = os.path.abspath(sys.argv[1])
HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "..", "kernel", "assets")

ASCII = [chr(c) for c in range(32, 127)]
EXTRA = list("°±·×÷−–—…•→←↑↓✓‘’“”é√πθ²³¹⁻ⁿ∞")
# For web pages: western and central European letters, Greek, common signs.
LATIN = [chr(c) for c in range(0xA1, 0x180) if c != 0xAD]
WEB = LATIN + [chr(c) for c in range(0x391, 0x3CA) if c != 0x3A2] + list(
    "‚„†‡‰′″‹›⁄€№™⁰⁴⁵⁶⁷⁸⁹₀₁₂₃₄∂∆∏∑∫≈≠≤≥■□▪▲△▶▷▼▽◀◁◆◇○●★☆✗↔↗↩⌘─│├└┌┐┘┤┬┴┼")
DIGITS = list("0123456789:. %-")
# (file, size in pixels, weight, characters). The order is the FontId order in gfx.rs.
FONTS = [
    ("Inter.ttf", 12, 450, ASCII + EXTRA + WEB),
    ("Inter.ttf", 14, 440, ASCII + EXTRA + WEB),
    ("Inter.ttf", 14, 620, ASCII + EXTRA + WEB),
    ("Inter.ttf", 20, 640, ASCII + EXTRA + WEB),
    ("Inter.ttf", 32, 660, ASCII + EXTRA + LATIN),
    ("Inter.ttf", 56, 300, DIGITS),
    ("JBM.ttf", 14, 430, ASCII + EXTRA + WEB),
    ("JBM.ttf", 14, 700, ASCII + EXTRA),
]

# app icon: name -> (top colour, bottom colour, lucide glyph)
APPS = {
    "terminal": ("#3b4256", "#171b26", "terminal"),
    "activity": ("#ff8a5c", "#e0426f", "radio"),
    "learn": ("#8f7bff", "#5a3fe0", "graduation-cap"),
    "files": ("#5cb8ff", "#2470e8", "folder"),
    "editor": ("#ffd15c", "#f09a1a", "pencil"),
    "paint": ("#ff7ac0", "#b03fd8", "palette"),
    "monitor": ("#4fdc9c", "#109a72", "activity"),
    "calc": ("#ffab5e", "#ee6a24", "calculator"),
    "snake": ("#a5dc4e", "#4c9f2a", "gamepad-2"),
    "settings": ("#a3adbf", "#5b6577", "settings"),
    "internet": ("#5ee0e6", "#1b74d8", "globe"),
    "memory": ("#b59bff", "#6b46d6", "memory-stick"),
}
GLYPHS = """folder file-text x minus square search power chevron-right chevron-left plus trash-2
save play cpu memory-stick hard-drive clock zap shield-alert layers arrow-up monitor check info
rotate-ccw layout-grid circle-stop eraser keyboard terminal mouse-pointer moon sun bell
copy clipboard-paste scissors image download globe wifi wifi-off refresh-cw house star arrow-up-right arrow-left arrow-right
undo-2 redo-2 paint-bucket pipette type spray-can circle triangle slash square-dashed zoom-in zoom-out
flip-horizontal rotate-cw list folder-plus file-plus archive-restore sliders-horizontal pause network brush
file ellipsis lock lock-open replace crop pencil folder-open database""".split()


def lucide(name):
    return open(os.path.join(SRC, "package", "icons", name + ".svg")).read()


def lucide_body(name):
    text = lucide(name)
    return text[text.index(">", text.index("<svg")) + 1:text.index("</svg>")]


def app_svg(top, bottom, glyph):
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
<defs><linearGradient id="g" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="{top}"/><stop offset="1" stop-color="{bottom}"/></linearGradient>
<linearGradient id="h" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fff" stop-opacity=".55"/><stop offset=".5" stop-color="#fff" stop-opacity=".06"/></linearGradient></defs>
<path d="M32 2C52 2 62 12 62 32S52 62 32 62 2 52 2 32 12 2 32 2Z" fill="url(#g)"/>
<path d="M32 2.75C51.5 2.75 61.25 12.5 61.25 32S51.5 61.25 32 61.25 2.75 51.5 2.75 32 12.5 2.75 32 2.75Z" fill="none" stroke="url(#h)" stroke-width="1.5"/>
<g transform="translate(15 16) scale(1.4167)" fill="none" stroke="#000" stroke-opacity=".22" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round">{lucide_body(glyph)}</g>
<g transform="translate(15 15) scale(1.4167)" fill="none" stroke="#fff" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round">{lucide_body(glyph)}</g></svg>"""


LOGO = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 96 96"><defs>
<linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#7cc4ff"/><stop offset=".55" stop-color="#7a7dff"/><stop offset="1" stop-color="#c86bff"/></linearGradient></defs>
<circle cx="48" cy="48" r="38" fill="none" stroke="url(#g)" stroke-width="7" stroke-linecap="round" stroke-dasharray="196 43" transform="rotate(-52 48 48)"/>
<circle cx="48" cy="48" r="17" fill="url(#g)"/><circle cx="76" cy="19" r="6" fill="#7cc4ff"/></svg>"""

ARROW = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><g transform="translate(1 1)">
<path d="M1 1V19.2L5.4 15.2L8.3 22L11.6 20.6L8.8 14H14.8Z" fill="#111" stroke="#fff" stroke-width="1.6" stroke-linejoin="round"/></g></svg>"""
HAND = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><path d="M8 3.2c1.1 0 2 .9 2 2V11l.4-.1c.9-.3 1.900 0 2.400.8.9-.6 2.100-.4 2.800.4 1.200-.5 2.900.2 2.900 1.900V18c0 3.500-2.300 6-5.700 6H11c-1.900 0-3.200-.8-4.300-2.400L3.400 16.800c-.6-.9-.3-1.900.4-2.400.7-.5 1.600-.3 2.200.4V5.200c0-1.100.9-2 2-2Z" fill="#111" stroke="#fff" stroke-width="1.400" stroke-linejoin="round"/></svg>"""
IBEAM = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><g fill="none" stroke-linecap="round"><path d="M4 3.500h2.500q1.500 0 1.500 1.500v14q0 1.500-1.500 1.500H4M12 3.500H9.500Q8 3.500 8 5M8 19q0 1.500 1.500 1.500H12" stroke="#fff" stroke-width="3.400"/><path d="M4 3.500h2.500q1.500 0 1.500 1.500v14q0 1.500-1.500 1.500H4M12 3.500H9.500Q8 3.500 8 5M8 19q0 1.500 1.500 1.500H12" stroke="#111" stroke-width="1.400"/></g></svg>"""
RESIZE = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><path d="M3 3h7L7.700 5.300l9 9L19 12v7h-7l2.300-2.300-9-9L3 10Z" fill="#111" stroke="#fff" stroke-width="1.400" stroke-linejoin="round"/></svg>"""


def build_fonts():
    out = bytearray(struct.pack("<I", len(FONTS)))
    blobs = []
    for file, size, weight, chars in FONTS:
        font = ImageFont.truetype(os.path.join(SRC, file), size, layout_engine=ImageFont.Layout.BASIC)
        axes = [a["name"] for a in font.get_variation_axes()]
        if len(axes) == 2:  # Inter: optical size, weight
            font.set_variation_by_axes([min(max(size, 14), 32), weight])
        else:
            font.set_variation_by_axes([weight])
        ascent, descent = font.getmetrics()
        table, pixels = bytearray(), bytearray()
        known = TTFont(os.path.join(SRC, file)).getBestCmap()
        chars = sorted((c for c in set(chars) if ord(c) in known), key=ord)
        for ch in chars:
            table += struct.pack("<IHH", ord(ch), round(font.getlength(ch) * 64), 0)
            for phase in range(4):
                canvas = Image.new("L", (size * 3, size * 3), 0)
                ImageDraw.Draw(canvas).text((size + phase / 4, size), ch, 255, font=font)
                box = canvas.getbbox()
                if box is None:
                    table += struct.pack("<bbBBI", 0, 0, 0, 0, 0)
                    continue
                table += struct.pack("<bbBBI", box[0] - size, box[1] - size, box[2] - box[0],
                                     box[3] - box[1], len(pixels))
                pixels += canvas.crop(box).tobytes()
        while len(pixels) % 4:
            pixels.append(0)
        blobs.append(struct.pack("<IIII", len(chars), ascent, ascent + descent, len(pixels)) + table + pixels)
    for blob in blobs:
        out += blob
    open(os.path.join(OUT, "fonts.bin"), "wb").write(out)
    print("fonts.bin", len(out))


def build_icons():
    jobs = []
    for name, spec in APPS.items():
        for size in (20, 48, 64):
            jobs.append(dict(name=f"app-{name}-{size}", size=size, svg=app_svg(*spec), rgba=True))
    for name in GLYPHS:
        svg = lucide(name).replace("currentColor", "#fff")
        for size in (16, 20):
            jobs.append(dict(name=f"{name}-{size}", size=size, svg=svg, rgba=False))
    jobs.append(dict(name="logo-96", size=96, svg=LOGO, rgba=True))
    jobs.append(dict(name="logo-20", size=20, svg=LOGO, rgba=True))
    for name, svg in (("arrow", ARROW), ("hand", HAND), ("ibeam", IBEAM), ("resize", RESIZE)):
        jobs.append(dict(name=f"cur-{name}", size=64, svg=svg, rgba=True))
    with tempfile.TemporaryDirectory() as tmp:
        json.dump(jobs, open(os.path.join(tmp, "jobs.json"), "w"))
        subprocess.run(["node", os.path.join(HERE, "render_icons.js"), tmp], check=True)
        table, pixels = bytearray(), bytearray()
        for job in jobs:
            image = Image.open(os.path.join(tmp, job["name"] + ".png")).convert("RGBA")
            data = image.tobytes() if job["rgba"] else image.getchannel("A").tobytes()
            table += struct.pack("<20sHHI", job["name"].encode(), job["size"], 4 if job["rgba"] else 1, len(pixels))
            pixels += data
    open(os.path.join(OUT, "icons.bin"), "wb").write(struct.pack("<I", len(jobs)) + table + pixels)
    print("icons.bin", 4 + len(table) + len(pixels))


if "--icons" not in sys.argv:
    build_fonts()
build_icons()
