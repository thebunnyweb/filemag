#!/usr/bin/env python3
"""Turns `filemag --snapshot` frames (ANSI text) into one SVG for the README.

One frame: a still picture. Several: an animated SVG that shows each in turn
(GitHub plays it like a GIF, and it stays sharp at any size).

    python3 scripts/ansi2svg.py out.svg overview.ansi trace.ansi app.ansi
"""
import html
import re
import sys

CW, LH, FONT = 7.8, 17, 13  # cell width, line height, font size (px)
SECONDS = 3.5  # per frame
BG = "#0f1218"
FG = "#d0d0d0"


def xterm(n):
    n = int(n)
    base = [(0, 0, 0), (205, 49, 49), (13, 188, 121), (229, 229, 16), (36, 114, 200), (188, 63, 188), (17, 168, 205), (229, 229, 229),
            (102, 102, 102), (241, 76, 76), (35, 209, 139), (245, 245, 67), (59, 142, 234), (214, 112, 214), (41, 184, 219), (255, 255, 255)]
    if n < 16:
        r, g, b = base[n]
    elif n < 232:
        n -= 16
        v = [0, 95, 135, 175, 215, 255]
        r, g, b = v[n // 36], v[(n // 6) % 6], v[n % 6]
    else:
        r = g = b = 8 + (n - 232) * 10
    return f"#{r:02x}{g:02x}{b:02x}"


def runs(line):
    """(text, fg, bg, bold) runs of one ANSI line."""
    fg = bg = None
    bold = False
    pos = 0
    for m in re.finditer(r"\x1b\[([0-9;]*)m", line):
        if m.start() > pos:
            yield line[pos:m.start()], fg, bg, bold
        pos = m.end()
        codes = m.group(1).split(";")
        i = 0
        while i < len(codes):
            c = codes[i]
            if c in ("0", ""):
                fg = bg = None
                bold = False
            elif c == "1":
                bold = True
            elif c == "38":
                fg = xterm(codes[i + 2])
                i += 2
            elif c == "48":
                bg = xterm(codes[i + 2])
                i += 2
            i += 1
    if pos < len(line):
        yield line[pos:], fg, bg, bold


def frame(text):
    rects, texts = [], []
    lines = text.rstrip("\n").split("\n")
    cols = 0
    for y, line in enumerate(lines):
        x = 0
        for s, fg, bg, bold in runs(line):
            n = len(s)
            if bg and bg != BG:
                rects.append(f'<rect x="{x * CW:.1f}" y="{y * LH}" width="{n * CW:.1f}" height="{LH}" fill="{bg}"/>')
            if s.strip():
                # Pin each run to its cells, so any monospace font lines up.
                lead = len(s) - len(s.lstrip(" "))
                body = s.strip(" ")
                attrs = f'x="{(x + lead) * CW:.1f}" y="{y * LH + LH - 4}" textLength="{len(body) * CW:.1f}" lengthAdjust="spacingAndGlyphs"'
                style = f' fill="{fg}"' if fg and fg != FG else ""
                weight = ' font-weight="700"' if bold else ""
                texts.append(f"<text {attrs}{style}{weight}>{html.escape(body)}</text>")
            x += n
        cols = max(cols, x)
    return "".join(rects) + "".join(texts), cols, len(lines)


def main():
    out, paths = sys.argv[1], sys.argv[2:]
    frames = [frame(open(p, encoding="utf-8").read()) for p in paths]
    cols = max(c for _, c, _ in frames)
    rows = max(r for _, _, r in frames)
    w, h = cols * CW + 24, rows * LH + 24
    n = len(frames)
    css = [
        f"text{{font-family:'SF Mono',Menlo,Monaco,Consolas,'DejaVu Sans Mono',monospace;font-size:{FONT}px;fill:{FG};white-space:pre}}",
    ]
    if n > 1:
        total = n * SECONDS
        show = 100 / n
        css.append(f"g.f{{opacity:0;animation:cycle {total}s infinite step-end}}")
        css.append(f"@keyframes cycle{{0%{{opacity:1}}{show:.3f}%{{opacity:0}}100%{{opacity:0}}}}")
        for i in range(n):
            css.append(f"g.f{i}{{animation-delay:{i * SECONDS}s}}")
        # Before its first turn, only frame 0 shows.
        css.append("g.f0{opacity:1}")
    groups = "".join(f'<g class="f f{i}">{body}</g>' for i, (body, _, _) in enumerate(frames))
    svg = (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{w:.0f}" height="{h:.0f}" viewBox="0 0 {w:.0f} {h:.0f}">'
        f'<style>{"".join(css)}</style>'
        f'<rect width="100%" height="100%" rx="8" fill="{BG}"/>'
        f'<g transform="translate(12 12)">{groups}</g></svg>\n'
    )
    open(out, "w", encoding="utf-8").write(svg)
    print(f"{out}: {n} frame(s), {cols}x{rows} cells, {len(svg) // 1024} KB")


if __name__ == "__main__":
    main()
