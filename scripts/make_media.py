#!/usr/bin/env python3
"""Writes the build sounds and the UV grid, so that nobody else's work is in them.

    python scripts/make_media.py

Needs `numpy`, `pillow` and `ffmpeg`. The UV grid's digits are JetBrains Mono
(SIL Open Font License 1.1).
"""

import subprocess
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parent.parent
RATE = 48000


def tone(frequency, seconds):
    t = np.arange(int(seconds * RATE)) / RATE
    wave = np.sin(2 * np.pi * frequency * t) + 0.25 * np.sin(4 * np.pi * frequency * t)
    envelope = np.minimum(1.0, t / 0.008) * np.exp(-t / (seconds / 3.5))
    return wave * envelope * np.minimum(1.0, (seconds - t) / 0.02)


def mp3(path, notes, loudness):
    samples = np.concatenate([tone(*note) for note in notes])
    pcm = (samples / np.abs(samples).max() * 30000).astype("<i2").tobytes()
    subprocess.run(
        ["ffmpeg", "-loglevel", "error", "-y", "-f", "s16le", "-ar", str(RATE), "-ac", "1",
         "-i", "-", "-af", f"loudnorm=I={loudness}:TP=-1", "-ar", str(RATE), "-ac", "2",
         "-b:a", "192k", "-map_metadata", "-1", str(path)],
        input=pcm,
        check=True,
    )


def uv_grid(path):
    size, cells = 1024, 10
    ramp = np.linspace(0.0, 1.0, size)
    u, v = np.meshgrid(ramp, ramp)
    rgb = np.stack([0.85 * (1 - u), 0.8 * u * (1 - v), 0.85 * v], axis=-1)
    rgb[..., 0] = np.maximum(rgb[..., 0], 0.8 * (1 - u) * v)
    image = Image.fromarray((40 + rgb * 215).clip(0, 255).astype(np.uint8), "RGB")
    draw = ImageDraw.Draw(image, "RGBA")
    font_file = str(ROOT / "assets/fonts/JetBrainsMono-Regular.ttf")
    small, large = ImageFont.truetype(font_file, 18), ImageFont.truetype(font_file, 34)
    step = size / cells
    for line in range(cells * 5 + 1):
        at = round(line * step / 5)
        alpha = 150 if line % 5 == 0 else 45
        width = 2 if line % 5 == 0 else 1
        draw.line([(at, 0), (at, size)], fill=(255, 255, 255, alpha), width=width)
        draw.line([(0, at), (size, at)], fill=(255, 255, 255, alpha), width=width)
    for column in range(cells):
        for row in range(cells):
            x, y = column * step, row * step
            draw.text((x + 6, y + 4), f"{column / cells:.1f}", font=small, fill=(255, 255, 255, 190))
            draw.text((x + step - 6, y + step - 4), f"{row / cells:.1f}", font=small,
                      fill=(255, 255, 255, 190), anchor="rd")
    corners = {"0,0": (8, 28, "la"), "1,0": (size - 8, 28, "ra"),
               "0,1": (8, size - 28, "ld"), "1,1": (size - 8, size - 28, "rd")}
    for text, (x, y, anchor) in corners.items():
        draw.text((x, y), text, font=large, fill=(255, 255, 255, 255), anchor=anchor)
    image.save(path, quality=92)


def main():
    sounds = ROOT / "assets" / "sound"
    # Both at one loudness: the editor plays them at the same volume.
    mp3(sounds / "success.mp3", [(659.25, 0.18), (880.0, 0.18), (1318.5, 0.6)], -18)
    mp3(sounds / "error.mp3", [(329.63, 0.3), (246.94, 0.7)], -18)
    uv_grid(ROOT / "assets" / "UV_Grid_Sm.jpg")


if __name__ == "__main__":
    main()
