#!/usr/bin/env python3
"""Verified non-black screenshot tool for the QA harness.

Pipeline (validated 2026-12-04 on Xvfb 1440x900x24 + GTK4/cairo):
  1. import-im7.q16 -window <root|wid>   (primary — proven non-black)
  2. python-xlib + PIL raw grab          (fallback — worked on 16/24-bit)

Every capture is luminance-checked (mean > 0.02 over grayscale); a black
capture is retried once after 1.5s before failing (exit 2).
Usage: snap.py <out.png> [display] [wid]
Requires GSK_RENDERER=cairo to be set by the session for GTK4 apps.
"""
import subprocess, sys, os, time


def luma_mean(path: str) -> float:
    try:
        out = subprocess.run(
            ["convert-im7.q16", path, "-colorspace", "gray",
             "-format", "%[fx:mean]", "info:"],
            capture_output=True, text=True, timeout=30)
        return float(out.stdout.strip())
    except Exception:
        return -1.0


def via_import(path: str, disp: str, wid: str) -> bool:
    tgt = wid if wid else "root"
    try:
        r = subprocess.run(["import-im7.q16", "-display", disp,
                            "-window", tgt, path],
                           capture_output=True, timeout=30)
        return r.returncode == 0 and os.path.getsize(path) > 1000
    except Exception:
        return False


def via_xlib(path: str, disp: str, wid: str) -> bool:
    try:
        from PIL import Image  # noqa
        from Xlib import display, X
        d = display.Display(disp)
        if wid:
            win = d.create_resource_object("window", int(wid))
        else:
            win = d.screen().root
        g = win.get_geometry()
        raw = win.get_image(0, 0, g.width, g.height, X.ZPixmap, 0xFFFFFFFF)
        Image.frombytes("RGB", (g.width, g.height),
                        raw.data, "raw", "BGRX").save(path)
        return os.path.getsize(path) > 1000
    except Exception:
        return False


def snap(out_path: str, disp: str, wid: str = "") -> bool:
    os.makedirs(os.path.dirname(out_path) or ".", exist_ok=True)
    for attempt in (1, 2):
        ok = via_import(out_path, disp, wid) or via_xlib(out_path, disp, wid)
        if ok:
            m = luma_mean(out_path)
            if m > 0.02:
                print(f"SNAP {out_path} luma={m:.3f} attempt={attempt}")
                return True
            print(f"SNAP-BLACK retry {out_path} luma={m:.3f}")
            time.sleep(1.5)
    print(f"SNAP-FAIL {out_path}")
    return False


if __name__ == "__main__":
    if len(sys.argv) < 2:
        print("usage: snap.py <out.png> [display] [wid]"); sys.exit(3)
    ok = snap(sys.argv[1], sys.argv[2] if len(sys.argv) > 2 else ":0",
              sys.argv[3] if len(sys.argv) > 3 else "")
    sys.exit(0 if ok else 2)
