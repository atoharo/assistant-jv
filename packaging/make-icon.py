#!/usr/bin/env python3
"""Draws the app icon: a blue ring of ticks around a ball of light points on dark blue.

Original artwork, made only by this script. Needs Pillow. Run it from anywhere:

    python3 packaging/make-icon.py

It writes icon.png (1024 px), icon.icns (macOS) and icon.ico (Windows) next to itself; the
release workflow only uses those files.
"""
import math
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter

HERE = Path(__file__).resolve().parent
SIZE = 1024
SCALE = 3  # draw larger and shrink, for smooth edges
S = SIZE * SCALE
C = S / 2

TOP = (10, 26, 54)
BOTTOM = (4, 11, 26)
RING = (74, 158, 255)
POINT = (150, 208, 255)


def tile(margin: float, radius: float) -> Image.Image:
    """The rounded square, as a mask."""
    m = Image.new("L", (S, S), 0)
    a = S * margin
    ImageDraw.Draw(m).rounded_rectangle([a, a, S - a, S - a], radius=S * radius, fill=255)
    return m


def background() -> Image.Image:
    strip = Image.new("RGB", (1, S))
    for y in range(S):
        t = y / (S - 1)
        strip.putpixel((0, y), tuple(round(a + (b - a) * t) for a, b in zip(TOP, BOTTOM)))
    return strip.resize((S, S))


def light(small: bool) -> Image.Image:
    """Ring and ball on black. The small version has fewer, thicker shapes for 16 to 48 px."""
    img = Image.new("RGB", (S, S), (0, 0, 0))
    d = ImageDraw.Draw(img)

    ticks, width, inner, outer = (24, 0.022, 0.300, 0.375) if small else (72, 0.0075, 0.318, 0.362)
    for i in range(ticks):
        a = 2 * math.pi * i / ticks
        long = not small and i % 6 == 0
        r0, r1 = S * inner, S * (outer + (0.014 if long else 0.0))
        k = 1.0 if long or small else 0.72
        d.line(
            [C + r0 * math.cos(a), C + r0 * math.sin(a), C + r1 * math.cos(a), C + r1 * math.sin(a)],
            fill=tuple(round(v * k) for v in RING),
            width=round(S * width),
        )

    # Points spread evenly over a ball (golden angle), turned a little so no pole faces us.
    count, radius, dot = (60, 0.205, 0.019) if small else (420, 0.232, 0.0052)
    golden = math.pi * (3 - math.sqrt(5))
    tilt = 0.45
    points = []
    for i in range(count):
        y = 1 - 2 * (i + 0.5) / count
        r = math.sqrt(1 - y * y)
        x, z = r * math.cos(golden * i), r * math.sin(golden * i)
        points.append((x, y * math.cos(tilt) - z * math.sin(tilt), y * math.sin(tilt) + z * math.cos(tilt)))
    for x, y, z in sorted(points, key=lambda p: p[2]):
        near = (z + 1) / 2
        k = 0.22 + 0.78 * near
        r = S * dot * (0.55 + 0.75 * near)
        px, py = C + x * S * radius, C + y * S * radius
        d.ellipse([px - r, py - r, px + r, py + r], fill=tuple(round(v * k) for v in POINT))
    return img


def draw(small: bool, margin: float) -> Image.Image:
    art = light(small)
    glow = art.resize((SIZE, SIZE)).filter(ImageFilter.GaussianBlur(SIZE * 0.018)).resize((S, S))
    img = ImageChops.add(ImageChops.add(background(), glow), art).convert("RGBA")
    img.putalpha(tile(margin, 0.2))
    return img.resize((SIZE, SIZE), Image.LANCZOS)


def main() -> None:
    mac, mac_small = draw(False, 0.0975), draw(True, 0.0975)  # macOS leaves room around the tile
    mac.save(HERE / "icon.png", optimize=True)
    mac.save(
        HERE / "icon.icns",
        append_images=[mac_small.resize((s, s), Image.LANCZOS) for s in (32, 64)],
    )
    win, win_small = draw(False, 0.02), draw(True, 0.02)
    sizes = (16, 24, 32, 48, 64, 128, 256)
    pics = [(win_small if s <= 48 else win).resize((s, s), Image.LANCZOS) for s in sizes]
    pics[-1].save(HERE / "icon.ico", sizes=[(s, s) for s in sizes], append_images=pics[:-1])


if __name__ == "__main__":
    main()
