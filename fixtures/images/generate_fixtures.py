#!/usr/bin/env python3
"""Generate the committed rowser-image test fixtures (fixtures/images/).

These files are decoded by the rowser-image integration tests. They are encoded
with Pillow — an independent encoder from the `image` crate rowser-image uses —
so the tests verify real-world encoder output, not just self-round-trips.

Regenerate with: python3 fixtures/images/generate_fixtures.py
Outputs are committed; do not edit by hand.
"""

import pathlib

from PIL import Image

OUT = pathlib.Path(__file__).parent


def red_1x1_png() -> None:
    """Smallest meaningful PNG: one opaque red pixel."""
    Image.new("RGB", (1, 1), (255, 0, 0)).save(OUT / "red-1x1.png")


def gradient_8x8_webp() -> None:
    """Lossless WebP with an exact, checkable gradient: (x*32, y*32, 128)."""
    img = Image.new("RGB", (8, 8))
    for y in range(8):
        for x in range(8):
            img.putpixel((x, y), (x * 32, y * 32, 128))
    img.save(OUT / "gradient-8x8.webp", lossless=True)


def anim_2frame_gif() -> None:
    """Two-frame 4x4 GIF: frame 0 red, frame 1 green (first frame decodes)."""
    frames = [
        Image.new("RGB", (4, 4), (255, 0, 0)),
        Image.new("RGB", (4, 4), (0, 255, 0)),
    ]
    frames[0].save(
        OUT / "anim-2frame.gif",
        save_all=True,
        append_images=frames[1:],
        duration=100,
        loop=0,
    )


def gradient_32x24_jpg() -> None:
    """Lossy JPEG (32x24 gradient): integration test asserts decode + dims only."""
    img = Image.new("RGB", (32, 24))
    for y in range(24):
        for x in range(32):
            img.putpixel((x, y), (x * 8, y * 10, 128))
    img.save(OUT / "gradient-32x24.jpg", quality=90)


if __name__ == "__main__":
    red_1x1_png()
    gradient_8x8_webp()
    anim_2frame_gif()
    gradient_32x24_jpg()
    for name in ("red-1x1.png", "gradient-8x8.webp", "anim-2frame.gif", "gradient-32x24.jpg"):
        print(f"{name}: {(OUT / name).stat().st_size} bytes")