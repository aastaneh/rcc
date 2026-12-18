#!/usr/bin/env python3
"""Regenerates docs/screenshots/*.png from `rcc --demo` (made-up data, no AWS).

Runs rcc in tmux, captures each screen with its colors, turns it into HTML and has
headless Chrome photograph it. Needs tmux, Google Chrome or Chromium, and ImageMagick.

    scripts/screenshots.py            # all shots
    scripts/screenshots.py diff       # just one
"""

import html
import os
import shutil
import subprocess
import sys
import tempfile
import time
import unicodedata

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "docs", "screenshots")
RCC = os.path.join(ROOT, "target", "release", "rcc")

# (name, columns, rows, rcc arguments, keys to send after it starts)
SHOTS = [
    ("prs", 120, 12, ["billing-service"], []),
    ("overview", 120, 38, ["billing-service", "42"], []),
    ("diff", 120, 32, ["billing-service", "42"], ["Enter"]),
        ("split", 170, 32, ["--split", "billing-service", "42"], ["Enter"]),
]

# base16-ocean, to match rcc's default syntax theme.
BG, FG = "#2b303b", "#c0c5ce"
ANSI = [
    "#2b303b", "#bf616a", "#a3be8c", "#ebcb8b", "#8fa1b3", "#b48ead", "#96b5b4", "#c0c5ce",
    "#65737e", "#bf616a", "#a3be8c", "#ebcb8b", "#8fa1b3", "#b48ead", "#96b5b4", "#eff1f5",
]


def color256(n):
    if n < 16:
        return ANSI[n]
    if n < 232:
        n -= 16
        steps = [0, 95, 135, 175, 215, 255]
        return "#%02x%02x%02x" % (steps[n // 36], steps[n // 6 % 6], steps[n % 6])
    v = 8 + (n - 232) * 10
    return "#%02x%02x%02x" % (v, v, v)


class Pen:
    def __init__(self):
        self.reset()

    def reset(self):
        self.fg = self.bg = None
        self.bold = self.dim = self.italic = self.underline = self.reverse = False

    def apply(self, params):
        p = [int(x) if x else 0 for x in params.split(";")] if params else [0]
        i = 0
        while i < len(p):
            c = p[i]
            if c == 0:
                self.reset()
            elif c == 1:
                self.bold = True
            elif c == 2:
                self.dim = True
            elif c == 3:
                self.italic = True
            elif c == 4:
                self.underline = True
            elif c == 7:
                self.reverse = True
            elif c == 22:
                self.bold = self.dim = False
            elif c == 23:
                self.italic = False
            elif c == 24:
                self.underline = False
            elif c == 27:
                self.reverse = False
            elif c in (38, 48) and i + 1 < len(p):
                if p[i + 1] == 2 and i + 4 < len(p):
                    col = "#%02x%02x%02x" % tuple(p[i + 2 : i + 5])
                    i += 4
                elif p[i + 1] == 5 and i + 2 < len(p):
                    col = color256(p[i + 2])
                    i += 2
                else:
                    col = None
                if c == 38:
                    self.fg = col
                else:
                    self.bg = col
            elif c == 39:
                self.fg = None
            elif c == 49:
                self.bg = None
            elif 30 <= c <= 37:
                self.fg = ANSI[c - 30]
            elif 90 <= c <= 97:
                self.fg = ANSI[c - 90 + 8]
            elif 40 <= c <= 47:
                self.bg = ANSI[c - 40]
            elif 100 <= c <= 107:
                self.bg = ANSI[c - 100 + 8]
            i += 1

    def css(self):
        fg, bg = self.fg, self.bg
        if self.reverse:
            fg, bg = bg or BG, fg or FG
        out = []
        if fg:
            out.append("color:" + fg)
        if bg:
            out.append("background:" + bg)
        if self.bold:
            out.append("font-weight:bold")
        if self.dim:
            out.append("opacity:.6")
        if self.italic:
            out.append("font-style:italic")
        if self.underline:
            out.append("text-decoration:underline")
        return ";".join(out)


def cell(ch):
    """A character as HTML; wide ones (emoji) get exactly two columns."""
    text = html.escape(ch)
    if unicodedata.east_asian_width(ch) in ("W", "F"):
        return '<span class="w">%s</span>' % text
    return text


def to_html(ansi, cols):
    pen = Pen()
    lines = []
    for raw in ansi.rstrip("\n").split("\n"):
        out, run, style = [], [], ""
        i = 0

        def flush():
            if run:
                body = "".join(run)
                out.append('<span style="%s">%s</span>' % (style, body) if style else body)
                run.clear()

        while i < len(raw):
            if raw[i] == "\x1b" and raw[i + 1 : i + 2] == "[":
                j = i + 2
                while j < len(raw) and not raw[j].isalpha():
                    j += 1
                if raw[j : j + 1] == "m":
                    flush()
                    pen.apply(raw[i + 2 : j])
                    style = pen.css()
                i = j + 1
                continue
            run.append(cell(raw[i]))
            i += 1
        flush()
        lines.append("".join(out))
    body = "\n".join(lines)
    return f"""<!DOCTYPE html><html><head><meta charset="utf-8"><style>
html, body {{ margin: 0; background: transparent; }}
.win {{ display: inline-block; margin: 24px; border-radius: 10px; overflow: hidden;
        background: {BG}; box-shadow: 0 8px 28px rgba(0,0,0,.35); }}
.bar {{ height: 30px; background: #232730; display: flex; align-items: center; padding-left: 14px; gap: 8px; }}
.bar i {{ width: 12px; height: 12px; border-radius: 50%; display: block; }}
pre {{ margin: 0; padding: 12px 14px 14px; color: {FG};
       font: 14px/1.3 "Fira Code", "DejaVu Sans Mono", "Noto Color Emoji", monospace;
       font-variant-ligatures: none; width: {cols}ch; }}
.w {{ display: inline-block; width: 2ch; text-align: center; }}
</style></head><body><div class="win"><div class="bar">
<i style="background:#ff5f57"></i><i style="background:#febc2e"></i><i style="background:#28c840"></i>
</div><pre>{body}</pre></div></body></html>"""


def chrome():
    for name in ("google-chrome", "chromium-browser", "chromium"):
        if shutil.which(name):
            return name
    sys.exit("needs Google Chrome or Chromium")


def capture(name, cols, rows, args, keys, tmp):
    session = "rcc-shot-" + name
    subprocess.run(["tmux", "kill-session", "-t", session], stderr=subprocess.DEVNULL)
    cmd = " ".join([RCC, "--demo", *args]) + " 2>/dev/null; sleep 30"
    subprocess.run(["tmux", "new-session", "-d", "-s", session, "-x", str(cols), "-y", str(rows),
                    "env TERM=xterm-256color COLORTERM=truecolor " + cmd], check=True)
    time.sleep(1.5)
    for k in keys:
        subprocess.run(["tmux", "send-keys", "-t", session, k], check=True)
        time.sleep(0.4)
    time.sleep(1)
    ansi = subprocess.run(["tmux", "capture-pane", "-e", "-p", "-t", session],
                          check=True, capture_output=True, text=True).stdout
    subprocess.run(["tmux", "kill-session", "-t", session])

    page = os.path.join(tmp, name + ".html")
    with open(page, "w") as f:
        f.write(to_html(ansi, cols))
    raw = os.path.join(tmp, name + ".png")
    width, height = cols * 9 + 120, rows * 19 + 140
    subprocess.run([chrome(), "--headless=new", "--disable-gpu", "--hide-scrollbars",
                    "--force-device-scale-factor=2", "--default-background-color=00000000",
                    f"--window-size={width},{height}", f"--screenshot={raw}", "file://" + page],
                   check=True, capture_output=True)
    out = os.path.join(OUT, name + ".png")
    # Crop to the window and its shadow.
    subprocess.run(["convert", raw, "-trim", "+repage", "-strip", out], check=True)
    print("wrote", os.path.relpath(out, ROOT))


def main():
    wanted = set(sys.argv[1:])
    subprocess.run(["cargo", "build", "--release", "--quiet"], cwd=ROOT, check=True)
    os.makedirs(OUT, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        for shot in SHOTS:
            if not wanted or shot[0] in wanted:
                capture(*shot, tmp)


if __name__ == "__main__":
    main()
