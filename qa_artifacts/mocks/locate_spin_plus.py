#!/usr/bin/env python3
"""Locate the AdwSpinRow "+" step button in a SlackMem prefs screenshot.

Scans the lower dialog area for the -/+ glyph pair (two dark clusters
~70-90 px apart on one row, right of the spin value text), prints the
"+" glyph's SCREEN coordinates as "X Y". Exit 1 if not found.

Usage: locate_spin_plus.py <screenshot.png> [window_origin_x] [window_origin_y]
"""
import sys

from PIL import Image


def clusters(points):
    out = []
    for x, y in points:
        for c in out:
            if abs(c[0] - x) < 16 and abs(c[1] - y) < 16:
                c[0] = (c[0] + x) // 2
                c[1] = (c[1] + y) // 2
                c[2] += 1
                break
        else:
            out.append([x, y, 1])
    return [c for c in out if c[2] > 5]


def main():
    path = sys.argv[1]
    ox = int(sys.argv[2]) if len(sys.argv) > 2 else 20
    oy = int(sys.argv[3]) if len(sys.argv) > 3 else 20
    im = Image.open(path).convert("RGB")
    px = im.load()
    w, h = im.size
    pts = [
        (x, y)
        for y in range(int(h * 0.68), h - 100)
        for x in range(int(w * 0.45), w - 40)
        if sum(px[x, y]) < 270
    ]
    cl = sorted(clusters(pts), key=lambda c: (c[1], c[0]))
    # pair: two clusters on (roughly) the same row, 60-100 px apart
    for i, a in enumerate(cl):
        for b in cl[i + 1 :]:
            if abs(a[1] - b[1]) < 8 and 60 < abs(b[0] - a[0]) < 100:
                plus = a if a[0] > b[0] else b
                print(f"{plus[0]} {plus[1]}")
                return
    print("PLUS-NOT-FOUND", file=sys.stderr)
    sys.exit(1)


if __name__ == "__main__":
    main()
