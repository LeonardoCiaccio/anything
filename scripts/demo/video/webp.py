#!/usr/bin/env python3
"""Makes the moving picture for the README from the master of the video.

    webp.py MASTER OUT.webp [--fps 15] [--width 880] [--quality 66]

ffmpeg can write such a file too, but it never writes a whole picture
again after the first: each one holds only what changed "enough" since
the one before, so that what a slow fade leaves behind stays on the
screen, in patches, for good. Here libwebp's encoder for animations is
asked for a whole picture every few frames, which costs little where
nothing moves and keeps every moment as true as a still picture of the
same quality would be.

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
parser.add_argument("--quality", type=int, default=66)
options = parser.parse_args()

probe = subprocess.run(
    ["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height",
     "-of", "csv=p=0", options.master],
    capture_output=True, text=True, check=True)
wide, high = (int(n) for n in probe.stdout.strip().split(",")[:2])
width = options.width
height = round(high * width / wide / 2) * 2

ffmpeg = subprocess.Popen(
    ["ffmpeg", "-loglevel", "error", "-i", options.master,
     "-vf", f"fps={options.fps},scale={width}:{height}:flags=lanczos",
     "-f", "rawvideo", "-pix_fmt", "rgb24", "-"],
    stdout=subprocess.PIPE)

count = 0


def pictures():
    global count
    size = width * height * 3
    while True:
        data = ffmpeg.stdout.read(size)
        if len(data) < size:
            return
        count += 1
        yield Image.frombytes("RGB", (width, height), data)


frames = pictures()
first = next(frames)
# How long each picture stays, in whole milliseconds that add up to the
# right length: 67, 67, 66, … for fifteen a second.
stays = [round(1000 * (i + 1) / options.fps) - round(1000 * i / options.fps) for i in range(1_000_000)]
first.save(
    options.out, save_all=True, append_images=frames, loop=0, duration=stays,
    quality=options.quality, method=4, lossless=False,
    # A whole picture after three to five that are not.
    kmin=3, kmax=5, minimize_size=False, allow_mixed=False)
if ffmpeg.wait() != 0:
    sys.exit(1)
print(f"{options.out}: {count} pictures of {width} x {height}")
