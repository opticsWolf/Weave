# Copyright (c) 2026 opticsWolf
# SPDX-License-Identifier: AGPL-3.0-only
# /// script
# requires-python = ">=3.11"
# dependencies = ["resvg-py>=0.1.8", "pillow>=10"]
# ///
"""Weave's brand artwork, made from a checkout of the weave-brand repository.

    uv run tools/brand_icons.py PATH/TO/weave-brand

Writes into `weave/resources`:

  plugin_icons/<plugin>.svg         one colour, 24 x 24, from the favicon (menus)
  menu_icons/weave-plugins.svg      the same, for the Plugins entry itself
  plugin_marks/<plugin>[-dark].svg  the logo without a background (Plugins dialog)
  app_icon/weave.svg, weave.ico     the app's icon; up to 32 px it is the favicon
"""
import io
import re
import struct
import sys
from pathlib import Path

import resvg_py
from PIL import Image

RESOURCES = Path(__file__).resolve().parent.parent / "weave/resources"
PLUGINS = {
    "bobine": "plugins/bobine",
    "brocart": "plugins/brocart",
    "craie": "plugins/craie",
    "embroider": "plugins/embroider",
    "silk": "silk",
}
BOX, FILL = 24, 20.5  # an icon's square, and how much of it the drawing takes
SLACK = 0.012  # how far a simplified outline may stray, in the icon's units
# Up to 32 px, the taskbar's size and what a display at 200 % shows in place of
# 16, the logo's thin threads blur.
FAVICON_SIZES = (16, 20, 24, 32)
LOGO_SIZES = (40, 48, 64, 128, 256)


def rings(svg):
    """The closed outlines of a brand SVG's paths, which are straight lines only."""
    out = []
    for d in re.findall(r'<path[^>]* d="([^"]+)"', svg):
        assert not re.search(r"[^MLZ\d\s.\-]", d), "an outline with curves"
        for ring in d.split("Z"):
            numbers = [float(n) for n in re.findall(r"-?\d+(?:\.\d+)?", ring)]
            if numbers:
                out.append(list(zip(numbers[::2], numbers[1::2], strict=True)))
    return out


def simplify(points, slack):
    """Ramer-Douglas-Peucker, without recursion."""
    keep, spans = {0, len(points) - 1}, [(0, len(points) - 1)]
    while spans:
        a, b = spans.pop()
        (ax, ay), (bx, by) = points[a], points[b]
        dx, dy = bx - ax, by - ay
        length = (dx * dx + dy * dy) ** 0.5
        far, at = slack, None
        for i in range(a + 1, b):
            x, y = points[i][0] - ax, points[i][1] - ay
            off = abs(x * dy - y * dx) / length if length else (x * x + y * y) ** 0.5
            if off > far:
                far, at = off, i
        if at is not None:
            keep.add(at)
            spans += [(a, at), (at, b)]
    return [points[i] for i in sorted(keep)]


def number(v):
    return f"{v:.2f}".rstrip("0").rstrip(".").replace("-0.", "-.").removeprefix("0") or "0"


def mono(favicon):
    """The favicon's shapes in `currentColor`, without its tile."""
    shapes = rings(favicon)
    xs, ys = ([p[i] for ring in shapes for p in ring] for i in (0, 1))
    q = FILL / max(max(xs) - min(xs), max(ys) - min(ys))
    ox, oy = (BOX / 2 - (max(v) + min(v)) / 2 * q for v in (xs, ys))
    d = ""
    for ring in shapes:
        points = simplify([(x * q + ox, y * q + oy) for x, y in [*ring, ring[0]]], SLACK)[:-1]
        d += "M" + "L".join(f"{number(x)} {number(y)}" for x, y in points) + "Z"
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{BOX}" height="{BOX}" viewBox="0 0 {BOX} {BOX}" '
            f'fill="currentColor" stroke="none"><path d="{d}"/></svg>\n')


def png(svg, size):
    data = resvg_py.svg_to_bytes(svg_string=svg, width=size, height=size)
    image = Image.open(io.BytesIO(bytes(data))).convert("RGBA")
    assert image.size == (size, size)
    out = io.BytesIO()
    image.save(out, "PNG", optimize=True)
    return out.getvalue()


def bitmap(data):
    """A PNG as an icon's uncompressed picture, which every Windows program reads."""
    image = Image.open(io.BytesIO(data))
    w, h = image.size
    pixels = image.transpose(Image.Transpose.FLIP_TOP_BOTTOM).tobytes("raw", "BGRA")
    mask = bytes((w + 31) // 32 * 4 * h)
    return struct.pack("<IiiHHIIiiII", 40, w, h * 2, 1, 32, 0, len(pixels), 0, 0, 0, 0) + pixels + mask


def ico(pictures):
    """An icon file of {size: PNG}; only the 256 px one stays a PNG."""
    bodies = {s: data if s >= 256 else bitmap(data) for s, data in sorted(pictures.items())}
    at = 6 + 16 * len(bodies)
    head, body = struct.pack("<HHH", 0, 1, len(bodies)), b""
    for size, data in bodies.items():
        head += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(data), at + len(body))
        body += data
    return head + body


def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data.encode() if isinstance(data, str) else data)
    print(path.relative_to(RESOURCES), len(data))


def main(brand):
    read = lambda path: (brand / "brands" / path).read_text(encoding="utf-8")
    for name, folder in PLUGINS.items():
        write(RESOURCES / f"plugin_icons/{name}.svg", mono(read(f"{folder}/favicon/favicon.svg")))
        for tone in ("", "-dark"):
            write(RESOURCES / f"plugin_marks/{name}{tone}.svg", read(f"{folder}/svg/{name}-mark{tone}.svg"))
    write(RESOURCES / "menu_icons/weave-plugins.svg", mono(read("plugins/weave-plugins/favicon/favicon.svg")))
    logo, favicon = read("weave/svg/weave-icon.svg"), read("weave/favicon/favicon.svg")
    write(RESOURCES / "app_icon/weave.svg", logo)
    write(RESOURCES / "app_icon/weave.ico", ico({**{s: png(favicon, s) for s in FAVICON_SIZES},
                                                 **{s: png(logo, s) for s in LOGO_SIZES}}))


if __name__ == "__main__":
    main(Path(sys.argv[1]))
