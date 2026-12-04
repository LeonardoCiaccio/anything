#!/usr/bin/env python3
"""Makes the moving picture for the README from the master of the video.

    webp.py MASTER OUT.webp [--fps 15] [--width 880] [--quality 88]

ffmpeg can write such a file too, but only with a whole new picture every
few frames, each of them compressed with loss. Here the encoder of libwebp
is asked for what suits a recording of a screen: a picture holds only what
changed since the one before, a whole new picture comes seldom, and every
picture is kept without loss where that is the smaller way (which, for
text on plain colours, it often is).

Needs Pillow, and ffmpeg to read the master.
"""
import argparse
import subprocess
import sys

from PIL import Image

parser = argparse.ArgumentParser()
parser.add_argument("master")
parser.add_argument("out")
parser.add_argument("--fps", type=int, default=15)
parser.add_argument("--width", type=int, default=880)
parser.add_argument("--quality", type=int, default=88)
parser.add_argument("--start", type=float, default=0, help="for trying things: from this second")
parser.add_argument("--seconds", type=float, default=0, help="for trying things: only so many seconds")
options = parser.parse_args()

probe = subprocess.run(
    ["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height",
     "-of", "csv=p=0", options.master],
    capture_output=True, text=True, check=True)
wide, high = (int(n) for n in probe.stdout.strip().split(","))
width = options.width
height = round(high * width / wide / 2) * 2

part = ["-ss", str(options.start)] if options.start else []
part += ["-t", str(options.seconds)] if options.seconds else []
ffmpeg = subprocess.Popen(
    ["ffmpeg", "-loglevel", "error", *part, "-i", options.master,
     "-vf", f"fps={options.fps},scale={width}:{height}:flags=lanczos",
     "-f", "rawvideo", "-pix_fmt", "rgb24", "-"],
    stdout=subprocess.PIPE)


def pictures():
    size = width * height * 3
    while True:
        data = ffmpeg.stdout.read(size)
        if len(data) < size:
            return
        yield Image.frombytes("RGB", (width, height), data)


frames = pictures()
first = next(frames)
# How long each picture stays, in whole milliseconds that add up to the
# right length: 67, 67, 66, … for fifteen a second.
count = 0


def counted(rest):
    global count
    count = 1
    for picture in rest:
        count += 1
        yield picture


first.save(
    options.out, save_all=True, append_images=counted(frames), loop=0,
    duration=[round(1000 * (i + 1) / options.fps) - round(1000 * i / options.fps) for i in range(100000)],
    quality=options.quality, method=6, lossless=False, allow_mixed=True,
    minimize_size=True, kmin=45, kmax=90)
if ffmpeg.wait() != 0:
    sys.exit(1)
print(f"{options.out}: {count} pictures of {width} x {height}")
