#!/usr/bin/env python3
"""Deterministic screen-share UI fixtures as Y4M plus OCR ground truth.

Frames are rendered with Pillow at 1920x1080 coordinates and scaled to the
target size. RGB is converted to I420 with the same BT.601 studio-range
integer conversion as crates/client/src/voice/screen/encode.rs so the
benchmark exercises the production input format. Y4M is tagged C420jpeg
(BT.601 limited range).

CLI:
  python3 scripts/screen-quality/fixtures.py --out DIR [--fixtures ...]
      [--sizes 1920x1080,1280x720] [--fps 15,30] [--seconds 2]
"""
import argparse
import json
import math
import os
import re
import sys

import numpy as np
from PIL import Image, ImageDraw, ImageFont

FIXTURE_NAMES = [
    "text-dark",
    "text-light",
    "editor",
    "terminal",
    "pdf",
    "cursor",
    "video",
]

FIXTURE_DESCRIPTIONS = {
    "text-dark": "small dark text on light paper",
    "text-light": "small light text on dark surface",
    "editor": "code editor with gutter, file tree and colored syntax",
    "terminal": "terminal with colored output and updating progress",
    "pdf": "PDF-like page with heading, paragraph, bullets and figure",
    "cursor": "light UI with moving cursor and click ripples",
    "video": "windowed synthetic video with caption bar",
}

_FONT_CANDIDATES = {
    "mono": [
        "/System/Library/Fonts/Menlo.ttc",
        "/System/Library/Fonts/SFNSMono.ttf",
        "/System/Library/Fonts/Monaco.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
    ],
    "sans": [
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/System/Library/Fonts/Helvetica.ttc",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    ],
    "sans-bold": [
        "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
    ],
    "serif": [
        "/System/Library/Fonts/Supplemental/Times New Roman.ttf",
        "/System/Library/Fonts/Supplemental/Georgia.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSerif.ttf",
    ],
    "serif-bold": [
        "/System/Library/Fonts/Supplemental/Times New Roman Bold.ttf",
        "/System/Library/Fonts/Supplemental/Georgia Bold.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSerif-Bold.ttf",
    ],
}

_font_cache = {}


def font_path(kind):
    for path in _FONT_CANDIDATES[kind]:
        if os.path.exists(path):
            return path
    # Pillow's bundled font is the last resort; determinism of glyphs differs.
    return None


def load_font(kind, size):
    size = max(8, int(round(size)))
    key = (kind, size)
    if key not in _font_cache:
        path = font_path(kind)
        if path:
            try:
                _font_cache[key] = ImageFont.truetype(path, size, index=0)
            except OSError:
                _font_cache[key] = ImageFont.load_default()
        else:
            _font_cache[key] = ImageFont.load_default()
    return _font_cache[key]


def wrap_lines(draw, text, font, max_width):
    words = text.split()
    lines, current = [], ""
    for word in words:
        candidate = word if not current else current + " " + word
        if draw.textlength(candidate, font=font) <= max_width or not current:
            current = candidate
        else:
            lines.append(current)
            current = word
    if current:
        lines.append(current)
    return lines


def rgb_to_i420(rgb):
    """BT.601 studio range, matching the client's scalar BGRA->I420 path."""
    arr = rgb.astype(np.int32)
    r, g, b = arr[..., 0], arr[..., 1], arr[..., 2]
    y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16
    r2 = (r[0::2, 0::2] + r[0::2, 1::2] + r[1::2, 0::2] + r[1::2, 1::2]) // 4
    g2 = (g[0::2, 0::2] + g[0::2, 1::2] + g[1::2, 0::2] + g[1::2, 1::2]) // 4
    b2 = (b[0::2, 0::2] + b[0::2, 1::2] + b[1::2, 0::2] + b[1::2, 1::2]) // 4
    u = ((-38 * r2 - 74 * g2 + 112 * b2 + 128) >> 8) + 128
    v = ((112 * r2 - 94 * g2 - 18 * b2 + 128) >> 8) + 128
    return (
        np.clip(y, 0, 255).astype(np.uint8),
        np.clip(u, 0, 255).astype(np.uint8),
        np.clip(v, 0, 255).astype(np.uint8),
    )


class Renderer:
    """Base fixture renderer. All layout uses 1920x1080 coordinates."""

    name = ""
    static = True

    def __init__(self, width, height, fps, seconds):
        self.width = width
        self.height = height
        self.fps = fps
        self.seconds = seconds
        self.s = width / 1920.0
        self.ocr_regions = []

    def px(self, v):
        return int(round(v * self.s))

    def font(self, kind, size):
        return load_font(kind, max(8, size * self.s))

    def ocr(self, name, box, text, frame=None):
        self.ocr_regions.append(
            {
                "region": name,
                "frame": 0 if frame is None else frame,
                "box": [int(round(v)) for v in box],
                "text": " ".join(text.split()),
            }
        )

    def render(self, index, t):
        raise NotImplementedError


def _text_sheet(bg, ink, muted, accent, rule_color):
    class TextSheet(Renderer):
        static = True

        def __init__(self, width, height, fps, seconds):
            super().__init__(width, height, fps, seconds)
            self.base = self._draw_base()

        def _draw_base(self):
            img = Image.new("RGB", (self.width, self.height), bg)
            d = ImageDraw.Draw(img)
            x0, x1 = self.px(120), self.width - self.px(120)
            y = self.px(84)
            title = self.font("sans-bold", 40)
            d.text((x0, y), "Quarterly Engineering Review", font=title, fill=ink)
            y += self.px(58)
            d.text(
                (x0, y),
                "Voice screen share quality fixture  |  Section 4.2  |  2027-01-01",
                font=self.font("sans", 18),
                fill=muted,
            )
            y += self.px(38)
            d.line((x0, y, x1, y), fill=rule_color, width=max(1, self.px(2)))
            y += self.px(28)
            d.text((x0, y), "1. Summary", font=self.font("sans-bold", 26), fill=ink)
            y += self.px(44)

            body = self.font("sans", 18)
            lines = [
                "Screen text stays readable when glyph edges survive quantization.",
                "The quick brown fox jumps over the lazy dog 0123456789.",
                "A relay forwards encoded packets without decoding frame pixels,",
                "so the publisher alone decides how sharp small text will look.",
            ]
            for line in lines:
                assert d.textlength(line, font=body) <= (x1 - x0), line
                d.text((x0, y), line, font=body, fill=ink)
                y += self.px(28)
            self._summary_y = y
            self.ocr(
                "paragraph",
                [x0 - self.px(8), self._summary_y - self.px(124), x0 + self.px(1030), y - self.px(4)],
                "\n".join(lines).replace("  ", " "),
            )
            y += self.px(26)
            d.text((x0, y), "2. Details", font=self.font("sans-bold", 24), fill=ink)
            y += self.px(42)

            left = x0
            colw = self.px(760)
            bullets = [
                "Dark text on light paper stresses thin stems and serifs.",
                "Coloured syntax adds chroma edges that 4:2:0 subsampling blurs.",
                "Cursor motion and video need temporal bits in the same stream.",
                "See https://example.invalid/voice/screen-quality for the harness.",
            ]
            for i, line in enumerate(bullets):
                wrapped = wrap_lines(d, "- " + line, body, colw)
                for w in wrapped:
                    d.text((left, y), w, font=body, fill=ink if i < 3 else accent)
                    y += self.px(26)
                y += self.px(8)

            right = x0 + self.px(860)
            ry = self._summary_y + self.px(26)
            d.rectangle((right, ry, x1, ry + self.px(210)), outline=rule_color, width=max(1, self.px(2)))
            rows = [
                ("Preset", "Bitrate", "FPS"),
                ("720p", "900 kbit/s", "15"),
                ("1080p", "1600 kbit/s", "15"),
                ("1080p", "2400 kbit/s", "30"),
            ]
            for r, row in enumerate(rows):
                for c, cell in enumerate(row):
                    d.text(
                        (right + self.px(18) + c * self.px(150), ry + self.px(18) + r * self.px(40)),
                        cell,
                        font=self.font("mono", 16) if r else self.font("sans-bold", 16),
                        fill=ink if r else muted,
                    )
                if r == 0:
                    d.line(
                        (right + self.px(12), ry + self.px(48), x1 - self.px(12), ry + self.px(48)),
                        fill=rule_color,
                        width=max(1, self.px(1)),
                    )

            footer = self.font("sans", 15)
            d.text((x0, self.height - self.px(62)), "Voice screen quality fixture — deterministic text, 1080p/720p, 15/30 fps", font=footer, fill=muted)
            d.text((x1 - self.px(40), self.height - self.px(62)), "12", font=footer, fill=muted)
            return img

        def render(self, index, t):
            return self.base

    return TextSheet


class EditorRenderer(Renderer):
    static = False

    def __init__(self, width, height, fps, seconds):
        super().__init__(width, height, fps, seconds)
        self.base, self.caret_xy = self._draw_base()

    def _draw_base(self):
        bg = (26, 28, 40)
        img = Image.new("RGB", (self.width, self.height), bg)
        d = ImageDraw.Draw(img)
        s = self.s
        mono = self.font("mono", 18)
        line_h = max(10, self.px(28))
        sidebar_w = self.px(250)
        tab_h = self.px(40)
        gutter_w = self.px(64)
        d.rectangle((0, 0, sidebar_w, self.height), fill=(20, 22, 32))
        d.rectangle((sidebar_w, 0, self.width, tab_h), fill=(32, 35, 48))
        d.rectangle((0, tab_h, sidebar_w, tab_h + self.px(4)), fill=(40, 44, 60))
        d.text((self.px(18), self.px(10)), "EXPLORER", font=self.font("sans", 13), fill=(120, 126, 146))
        files = [
            ("v", "src", True),
            (" ", "voice", False),
            (" ", "  screen", False),
            (" ", "    publish.rs", False),
            (" ", "    encode.rs", False),
            (" ", "  protocol", False),
            (" ", "    impairment.rs", False),
            (" ", "Cargo.toml", False),
            (" ", "README.md", False),
        ]
        fy = self.px(58)
        for mark, label, bold in files:
            kind = "sans-bold" if bold else "sans"
            d.text((self.px(20), fy), mark, font=self.font("sans", 15), fill=(122, 162, 247))
            d.text((self.px(42), fy), label, font=self.font(kind, 16), fill=(186, 192, 210))
            fy += self.px(30)

        tabs = ["publish.rs", "encode.rs", "media.rs"]
        tx = sidebar_w + self.px(12)
        for i, tab in enumerate(tabs):
            color = (220, 224, 235) if i == 0 else (120, 126, 146)
            d.text((tx, self.px(11)), tab, font=self.font("mono", 15), fill=color)
            tx += self.px(140)
        d.rectangle((sidebar_w, tab_h - self.px(2), sidebar_w + self.px(120), tab_h), fill=(122, 162, 247))

        code_lines = [
            "use std::time::Duration;",
            "",
            "// Screen quality fixture: readable text stays crisp.",
            "// The quick brown fox jumps over the lazy dog 0123456789.",
            "// Relay budget: 1600 kbit/s at 1080p15, 2400 kbit/s at 1080p30.",
            "",
            "pub struct ShareBudget {",
            "    pub bitrate_kbps: u32,",
            "    pub fps: u32,",
            "}",
            "",
            "impl ShareBudget {",
            "    // Keep the relay payload-only: no decode on the server.",
            "    pub fn new(bitrate_kbps: u32, fps: u32) -> Self {",
            "        Self { bitrate_kbps, fps }",
            "    }",
            "",
            "    pub fn interval(&self) -> Duration {",
            "        Duration::from_micros(1_000_000 / self.fps.max(1) as u64)",
            "    }",
            "}",
        ]
        colors = {
            "kw": (199, 146, 234),
            "str": (195, 232, 141),
            "com": (103, 110, 149),
            "num": (247, 140, 108),
            "fn": (130, 170, 255),
            "ty": (137, 221, 255),
            "def": (210, 214, 225),
        }
        keyword = {
            "use", "pub", "struct", "impl", "fn", "self", "Self", "let", "mut",
            "if", "else", "return", "as", "const", "enum", "match", "for", "in",
        }
        token_re = re.compile(r"(//.*)|(\"(?:[^\"\\]|\\.)*\")|([A-Za-z_][A-Za-z0-9_]*)|(\d[\d_]*)")
        gutter = self.px(64)
        x_text = sidebar_w + gutter + self.px(16)
        y0 = tab_h + self.px(20)
        caret_xy = None
        for row, line in enumerate(code_lines):
            y = y0 + row * line_h
            if row == 13:
                d.rectangle((sidebar_w, y - self.px(4), self.width, y + line_h - self.px(4)), fill=(33, 36, 52))
            d.text((sidebar_w + self.px(12), y), f"{row + 1:>2}", font=self.font("mono", 15), fill=(90, 96, 120))
            if not line:
                continue
            pos = 0
            cx = x_text
            for m in token_re.finditer(line):
                if m.start() > pos:
                    seg = line[pos:m.start()]
                    d.text((cx, y), seg, font=mono, fill=colors["def"])
                    cx += d.textlength(seg, font=mono)
                tok = m.group(0)
                if m.group(1):
                    color = colors["com"]
                elif m.group(2):
                    color = colors["str"]
                elif tok in keyword:
                    color = colors["kw"]
                elif tok[0].isdigit():
                    color = colors["num"]
                elif line[m.end():m.end() + 1] == "(":
                    color = colors["fn"]
                elif tok[0].isupper() and tok not in {"Self"}:
                    color = colors["ty"]
                else:
                    color = colors["def"]
                d.text((cx, y), tok, font=mono, fill=color)
                cx += d.textlength(tok, font=mono)
                pos = m.end()
            if pos < len(line):
                seg = line[pos:]
                d.text((cx, y), seg, font=mono, fill=colors["def"])
            if row == 18:
                caret_xy = (x_text + d.textlength(line, font=mono) + self.px(2), y - self.px(2))

        comment_box = [
            sidebar_w + gutter + self.px(10),
            y0 + 2 * line_h - self.px(6),
            sidebar_w + gutter + self.px(16) + self.px(1250),
            y0 + 5 * line_h - self.px(4),
        ]
        # Clamp crop to the code column; lines 3-5 are the plain comment block.
        comment_box[2] = min(comment_box[2], self.width - self.px(20))
        self.ocr("comments", comment_box, "\n".join(code_lines[2:5]), frame=max(0, int(round(self.seconds * self.fps)) - 1))

        status = self.font("sans", 13)
        d.rectangle((0, self.height - self.px(28), self.width, self.height), fill=(35, 38, 53))
        d.text((self.px(16), self.height - self.px(23)), "Ln 19, Col 47   UTF-8   LF   Rust", font=status, fill=(180, 188, 208))
        return img, caret_xy

    def render(self, index, t):
        img = self.base.copy()
        if int(t * 2.0) % 2 == 0 and self.caret_xy:
            d = ImageDraw.Draw(img)
            x, y = self.caret_xy
            w = max(2, self.px(2))
            d.rectangle((x, y, x + w, y + self.px(22)), fill=(230, 232, 240))
        return img


class TerminalRenderer(Renderer):
    static = False

    def __init__(self, width, height, fps, seconds):
        super().__init__(width, height, fps, seconds)
        self.base, self.layout = self._draw_base()

    def _draw_base(self):
        img = Image.new("RGB", (self.width, self.height), (13, 17, 23))
        d = ImageDraw.Draw(img)
        bar_h = self.px(38)
        d.rectangle((0, 0, self.width, bar_h), fill=(24, 29, 38))
        for i, c in enumerate([(255, 95, 86), (255, 189, 46), (39, 201, 63)]):
            cx = self.px(20) + i * self.px(24)
            d.ellipse((cx, self.px(13), cx + self.px(12), self.px(25)), fill=c)
        d.text((self.px(110), self.px(10)), "voice — screen-quality — zsh", font=self.font("sans", 15), fill=(154, 162, 178))
        mono = self.font("mono", 18)
        line_h = max(10, self.px(29))
        x = self.px(34)
        y = bar_h + self.px(22)
        lines = [
            ("$ cargo run --release -p voice-client", (86, 182, 255)),
            ("Compiling voice protocol", (210, 216, 228)),
            ("Compiling voice client", (210, 216, 228)),
            ("Finished release profile optimized", (80, 200, 120)),
            ("$ ./scripts/screen-quality/bench.py --fixtures terminal", (86, 182, 255)),
            ("screen-quality encoding 1280x720 at 30 fps target 1400 kbit/s", (154, 162, 178)),
        ]
        for line, color in lines:
            d.text((x, y), line, font=mono, fill=color)
            y += line_h
        static_bottom = y
        self.ocr(
            "output",
            [x - self.px(8), bar_h + self.px(22) + line_h - self.px(4), x + self.px(900), bar_h + self.px(22) + 4 * line_h + self.px(2)],
            "\n".join(line for line, _ in lines[1:4]),
            frame=max(0, int(round(self.seconds * self.fps)) - 1),
        )
        # Progress line (animated) and final status line.
        progress_y = static_bottom + self.px(12)
        d.text((x, progress_y), "frame", font=mono, fill=(154, 162, 178))
        self.progress_x = x + d.textlength("frame   000/000  ", font=mono)
        self.progress_y = progress_y
        self.progress_w = self.px(420)
        self.progress_h = max(10, self.px(20))
        status_y = progress_y + line_h + self.px(6)
        d.text((x, status_y), "[OK] readable text verified  bitrate=1418 kbit/s  drop=0", font=mono, fill=(80, 200, 120))
        self.cursor_xy = (x, status_y + line_h + self.px(4))
        return img, (x, y, line_h, mono)

    def render(self, index, t):
        img = self.base.copy()
        d = ImageDraw.Draw(img)
        mono = self.layout[3]
        x, y, line_h, _ = self.layout
        frames_total = int(round(self.seconds * self.fps))
        shown = min(frames_total, int(round(frames_total * min(1.0, t / max(0.01, self.seconds)))))
        d.text((x, self.progress_y), f"frame {shown:>4}/{frames_total:<4}", font=mono, fill=(154, 162, 178))
        frac = shown / max(1, frames_total)
        bx, by, bw, bh = self.progress_x, self.progress_y + self.px(4), self.progress_w, self.progress_h
        d.rectangle((bx, by, bx + bw, by + bh), outline=(80, 90, 110), width=max(1, self.px(1)))
        if frac > 0:
            d.rectangle((bx + 1, by + 1, bx + max(2, int(bw * frac)), by + bh - 1), fill=(86, 182, 255))
        if int(t * 2.0) % 2 == 0:
            cx, cy = self.cursor_xy
            d.rectangle((cx, cy, cx + self.px(10), cy + self.px(20)), fill=(210, 216, 228))
        return img


class PdfRenderer(Renderer):
    static = True

    def __init__(self, width, height, fps, seconds):
        super().__init__(width, height, fps, seconds)
        self.base = self._draw_base()

    def _draw_base(self):
        img = Image.new("RGB", (self.width, self.height), (206, 208, 212))
        d = ImageDraw.Draw(img)
        # Page with slight offset shadow.
        for i in range(self.px(10), 0, -2):
            d.rectangle(
                (self.px(230) - i, self.px(40) - i, self.width - self.px(230) + i, self.height - self.px(40) + i),
                fill=(186, 188, 192),
            )
        d.rectangle((self.px(230), self.px(40), self.width - self.px(230), self.height - self.px(40)), fill=(252, 250, 246))
        x0 = self.px(300)
        x1 = self.width - self.px(300)
        y = self.px(90)
        d.text((x0, y), "Distributed Voice Systems", font=self.font("serif-bold", 34), fill=(24, 24, 26))
        y += self.px(48)
        d.text((x0, y), "A. Researcher, B. Engineer — Voice Protocol Working Group", font=self.font("serif", 17), fill=(80, 80, 84))
        y += self.px(34)
        d.line((x0, y, x1, y), fill=(140, 140, 144), width=max(1, self.px(1)))
        y += self.px(26)
        d.text((x0, y), "Abstract", font=self.font("serif-bold", 22), fill=(24, 24, 26))
        y += self.px(36)
        para = self.font("serif", 18)
        abstract = [
            "Small text on a shared screen is the hardest quality target: thin stems,",
            "colored syntax and subpixel contrast are damaged first by quantization.",
            "This page provides a fixed layout for measuring readability with OCR",
            "character error rate and pixel differences against the rendered source.",
            "We keep the relay payload-only and compare screen-content codecs at",
            "equal bitrate across 1080p and 720p at 15 and 30 frames per second.",
        ]
        abstract_top = y
        for line in abstract:
            assert d.textlength(line, font=para) <= (x1 - x0)
            d.text((x0, y), line, font=para, fill=(30, 30, 32))
            y += self.px(27)
        self.ocr("abstract", [x0 - self.px(6), abstract_top - self.px(4), x0 + self.px(1390), y - self.px(4)], "\n".join(abstract))
        y += self.px(22)

        d.text((x0, y), "1. Introduction", font=self.font("serif-bold", 20), fill=(24, 24, 26))
        y += self.px(32)
        body = self.font("serif", 17)
        left_lines = [
            "The screen share carries one VP8 stream per channel today. Each",
            "viewer receives the same bitrate, and the server forwards packets",
            "without decoding. The open question is which codec gives readable",
            "text within the capture and encode CPU budget.",
            "We gate any change on measured readability, encode CPU, decode CPU",
            "and egress. A fixture page like this one keeps comparisons honest:",
            "the same glyphs, the same colours and the same cursor motion run",
            "through every candidate codec and preset.",
        ]
        col_w = self.px(580)
        ly = y
        for line in left_lines:
            assert d.textlength(line, font=body) <= col_w
            d.text((x0, ly), line, font=body, fill=(30, 30, 32))
            ly += self.px(25)

        # Simple figure in the right column.
        fx0 = x0 + self.px(680)
        fx1 = x1
        fy0 = y - self.px(4)
        fy1 = y + self.px(270)
        d.rectangle((fx0, fy0, fx1, fy1), outline=(160, 160, 164), width=max(1, self.px(1)))
        values = [42, 68, 55, 88, 74, 96, 61]
        bar_w = (fx1 - fx0 - self.px(80)) // len(values)
        base_y = fy1 - self.px(48)
        for i, v in enumerate(values):
            bx = fx0 + self.px(42) + i * bar_w
            bh = int(self.px(24) + (base_y - fy0 - self.px(50)) * v / 100.0)
            d.rectangle((bx, base_y - bh, bx + bar_w - self.px(14), base_y), fill=(70 + i * 12, 110 + i * 8, 175))
        d.text((fx0 + self.px(42), base_y + self.px(12)), "Fig. 1 — VMAF per fixture at equal bitrate", font=self.font("serif", 14), fill=(70, 70, 74))
        y = max(ly, fy1) + self.px(22)

        d.text((x0, y), "2. Method", font=self.font("serif-bold", 20), fill=(24, 24, 26))
        y += self.px(32)
        for line in [
            "Fixtures are rendered deterministically at 1920x1080 and 1280x720,",
            "converted to I420 with BT.601 studio range, and encoded at the preset",
            "bitrates used by the client (720p15 900, 720p30 1400, 1080p15 1600,",
            "1080p30 2400 kbit/s). Metrics are VMAF v1, SSIM, PSNR, OCR CER and",
            "a text-region pixel difference against the reference frame.",
        ]:
            d.text((x0, y), line, font=body, fill=(30, 30, 32))
            y += self.px(24)
        y += self.px(10)
        for item in [
            "Measure at the production preset bitrate before changing the default codec.",
            "Compare readability using OCR, not only VMAF, because UI text is high contrast.",
            "Record encode CPU and decode CPU next to bitrate so a win is not a CPU regression.",
        ]:
            d.text((x0, y), "•  " + item, font=self.font("serif", 16), fill=(30, 30, 32))
            y += self.px(25)
        d.text((x1 - self.px(60), self.height - self.px(72)), "12", font=self.font("serif", 16), fill=(80, 80, 84))
        return img

    def render(self, index, t):
        return self.base


class CursorRenderer(Renderer):
    static = False

    def __init__(self, width, height, fps, seconds):
        super().__init__(width, height, fps, seconds)
        self.base = self._draw_base()

    def _draw_base(self):
        img = Image.new("RGB", (self.width, self.height), (242, 243, 246))
        d = ImageDraw.Draw(img)
        bar_h = self.px(46)
        d.rectangle((0, 0, self.width, bar_h), fill=(33, 37, 45))
        d.text((self.px(22), self.px(12)), "Voice", font=self.font("sans-bold", 20), fill=(240, 242, 246))
        d.text((self.px(130), self.px(14)), "Team  /  Design Review", font=self.font("sans", 17), fill=(178, 186, 200))
        side_w = self.px(310)
        d.rectangle((0, bar_h, side_w, self.height), fill=(255, 255, 255))
        d.line((side_w, bar_h, side_w, self.height), fill=(222, 225, 230), width=max(1, self.px(1)))
        items = ["Inbox", "Design Review", "Release Notes", "Budget", "Screen Share", "Archive"]
        item_font = self.font("sans", 18)
        self.rows = []
        for i, item in enumerate(items):
            y = bar_h + self.px(28) + i * self.px(52)
            if i == 2:
                d.rectangle((0, y - self.px(10), side_w, y + self.px(36)), fill=(232, 240, 255))
            d.text((self.px(30), y), item, font=item_font, fill=(32, 36, 44) if i != 2 else (38, 100, 210))
            self.rows.append(y)
        self.ocr(
            "sidebar",
            [self.px(24), bar_h + self.px(20), side_w - self.px(24), bar_h + self.px(28) + 4 * self.px(52) - self.px(4)],
            "\n".join(items[:4]),
            frame=max(0, int(round(self.seconds * self.fps)) - 1),
        )

        mx = side_w + self.px(70)
        my = bar_h + self.px(52)
        d.text((mx, my), "Design Review", font=self.font("sans-bold", 30), fill=(26, 30, 38))
        my += self.px(54)
        d.text((mx, my), "Owner: A. Researcher  ·  Updated 2027-01-01", font=self.font("sans", 17), fill=(108, 114, 126))
        my += self.px(44)
        for line in [
            "The cursor crosses the content area while the sidebar stays fixed.",
            "Motion tests frame rate, rate control and temporal prediction.",
            "Hover and click ripples are deterministic functions of time.",
        ]:
            d.text((mx, my), line, font=self.font("sans", 19), fill=(48, 52, 62))
            my += self.px(34)
        # A blue button and a secondary card in the content area.
        bx, by, bw, bh = mx, my + self.px(22), self.px(210), self.px(52)
        d.rounded_rectangle((bx, by, bx + bw, by + bh), radius=self.px(8), fill=(46, 110, 220))
        d.text((bx + self.px(28), by + self.px(13)), "Open settings", font=self.font("sans-bold", 19), fill=(255, 255, 255))
        cx0 = mx + self.px(360)
        cy0 = my - self.px(20)
        d.rounded_rectangle((cx0, cy0, cx0 + self.px(520), cy0 + self.px(260)), radius=self.px(12), fill=(255, 255, 255), outline=(224, 226, 232), width=max(1, self.px(2)))
        d.text((cx0 + self.px(26), cy0 + self.px(22)), "Share quality", font=self.font("sans-bold", 21), fill=(28, 32, 40))
        for i, line in enumerate(["1920 x 1080", "15 fps", "1600 kbit/s", "VP8 screen mode on"]):
            d.text((cx0 + self.px(26), cy0 + self.px(72) + i * self.px(38)), line, font=self.font("mono", 18), fill=(60, 66, 80))
        self.cursor_box = (mx - self.px(10), my, self.width - mx - self.px(20), self.px(260))
        return img

    def _cursor_pos(self, t):
        x0, y0, area_w, area_h = self.cursor_box
        theta = 2 * math.pi * 0.30 * t
        x = x0 + area_w * (0.5 + 0.36 * math.sin(theta + 0.4))
        y = y0 + area_h * (0.55 + 0.30 * math.sin(2 * theta + 1.1))
        return x, y

    def render(self, index, t):
        img = self.base.copy()
        d = ImageDraw.Draw(img)
        # Subtle hover tint follows the cursor over the sidebar rows.
        x, y = self._cursor_pos(t)
        s = self.s
        pts = [
            (x, y),
            (x, y + 26 * s),
            (x + 7 * s, y + 20 * s),
            (x + 13 * s, y + 32 * s),
            (x + 18 * s, y + 29 * s),
            (x + 12 * s, y + 18 * s),
            (x + 21 * s, y + 18 * s),
        ]
        d.polygon(pts, fill=(255, 255, 255), outline=(20, 20, 24))
        for click in (0.65, 1.35):
            age = t - click
            if 0.0 <= age <= 0.25:
                r = 10 + 70 * age / 0.25
                d.ellipse((x - r, y - r, x + r, y + r), outline=(46, 110, 220), width=max(2, int(3 * s)))
        return img


class VideoRenderer(Renderer):
    static = False

    def __init__(self, width, height, fps, seconds):
        super().__init__(width, height, fps, seconds)
        self.base = self._draw_base()

    def _draw_base(self):
        img = Image.new("RGB", (self.width, self.height), (16, 17, 21))
        d = ImageDraw.Draw(img)
        bar_h = self.px(42)
        d.rectangle((0, 0, self.width, bar_h), fill=(33, 35, 42))
        for i, c in enumerate([(255, 95, 86), (255, 189, 46), (39, 201, 63)]):
            cx = self.px(20) + i * self.px(24)
            d.ellipse((cx, self.px(15), cx + self.px(12), self.px(27)), fill=c)
        d.text((self.px(110), self.px(11)), "Demo — screen-share motion fixture", font=self.font("sans", 15), fill=(190, 196, 210))
        self.stage = (self.px(80), bar_h + self.px(24), self.width - self.px(80), self.height - self.px(110))
        d.rectangle(self.stage, fill=(10, 12, 18))
        # Caption bar: solid background so OCR text is motion-independent.
        cap_y0 = self.height - self.px(72)
        d.rectangle((self.px(80), cap_y0, self.width - self.px(80), self.height - self.px(22)), fill=(0, 0, 0))
        caption = "Voice screen share motion fixture 1080p 30 fps"
        self.ocr(
            "caption",
            [self.px(92), cap_y0 + self.px(8), self.width - self.px(92), self.height - self.px(26)],
            caption,
            frame=max(0, int(round(self.seconds * self.fps)) - 1),
        )
        d.text((self.px(106), cap_y0 + self.px(14)), caption, font=self.font("sans", 22), fill=(240, 242, 246))
        return img

    def render(self, index, t):
        img = self.base.copy()
        d = ImageDraw.Draw(img)
        x0, y0, x1, y1 = self.stage
        w, h = x1 - x0, y1 - y0
        s = self.s
        # Scrolling color bars along the top of the stage.
        for i in range(8):
            bx = x0 + ((i * w / 8.0 + t * 180 * s) % w)
            color = [(230, 80, 80), (230, 170, 70), (220, 220, 90), (90, 200, 120), (80, 170, 230), (150, 110, 230), (220, 100, 190), (200, 200, 210)][i]
            d.rectangle((bx, y0, min(x1, bx + w / 10.0), y0 + self.px(54)), fill=color)
        # Orbiting circles plus a bouncing panel.
        cx, cy = x0 + w * 0.5, y0 + h * 0.55
        for i in range(6):
            ang = t * (0.7 + 0.13 * i) + i * 1.05
            rx, ry = w * (0.18 + 0.06 * i), h * (0.16 + 0.05 * i)
            px = cx + rx * math.cos(ang)
            py = cy + ry * math.sin(ang * 1.3)
            r = self.px(26 + 9 * (i % 3))
            color = [(86, 170, 255), (255, 128, 96), (120, 220, 160), (240, 210, 90), (200, 130, 255), (255, 160, 200)][i]
            d.ellipse((px - r, py - r, px + r, py + r), fill=color)
        # Moving checker panel.
        panel_w, panel_h = w * 0.22, h * 0.22
        px = x0 + (w - panel_w) * (0.5 + 0.45 * math.sin(t * 1.4))
        py = y0 + self.px(80) + (h - panel_h - self.px(120)) * (0.5 + 0.4 * math.cos(t * 0.9))
        cell = self.px(18)
        for row in range(int(panel_h // cell) + 1):
            for col in range(int(panel_w // cell) + 1):
                if (row + col + index // 3) % 2 == 0:
                    d.rectangle(
                        (px + col * cell, py + row * cell, px + (col + 1) * cell, py + (row + 1) * cell),
                        fill=(230, 232, 238),
                    )
        return img


_RendererClass = {
    "text-dark": _text_sheet((244, 242, 236), (28, 28, 30), (96, 98, 102), (36, 96, 200), (198, 196, 188)),
    "text-light": _text_sheet((20, 22, 26), (222, 226, 232), (148, 154, 166), (126, 180, 255), (58, 62, 72)),
    "editor": EditorRenderer,
    "terminal": TerminalRenderer,
    "pdf": PdfRenderer,
    "cursor": CursorRenderer,
    "video": VideoRenderer,
}


def y4m_header(width, height, fps):
    return f"YUV4MPEG2 W{width} H{height} F{fps}:1 Ip A1:1 C420jpeg\n".encode("ascii")


def render_fixture(name, width, height, fps, seconds, out_dir):
    """Write <stem>.y4m and <stem>.meta.json; returns metadata."""
    renderer = _RendererClass[name](width, height, fps, seconds)
    frames = int(round(fps * seconds))
    stem = f"{name}_{width}x{height}_{fps}fps"
    y4m_path = os.path.join(out_dir, stem + ".y4m")
    meta_path = os.path.join(out_dir, stem + ".meta.json")
    ref_png = os.path.join(out_dir, stem + ".ref.png")
    ref_frame = 0
    for region in renderer.ocr_regions:
        ref_frame = max(ref_frame, region.get("frame") or 0)
    ref_frame = min(ref_frame, frames - 1)

    cached = None
    if os.path.exists(meta_path) and os.path.exists(y4m_path) and os.path.exists(ref_png):
        with open(meta_path) as f:
            cached = json.load(f)
        if (
            cached.get("frames") == frames
            and cached.get("width") == width
            and cached.get("height") == height
            and cached.get("fps") == fps
            and cached.get("seconds") == seconds
            and cached.get("renderer_version") == 1
        ):
            return cached

    last_rgb = None
    last_yuv = None
    with open(y4m_path, "wb") as out:
        out.write(y4m_header(width, height, fps))
        for i in range(frames):
            t = i / float(fps)
            if renderer.static and last_yuv is not None:
                rgb = last_rgb
                yuv = last_yuv
            else:
                img = renderer.render(i, t)
                rgb = np.asarray(img, dtype=np.uint8)
                if renderer.static:
                    last_rgb = rgb
                yuv = rgb_to_i420(rgb)
                if renderer.static:
                    last_yuv = yuv
            if i == ref_frame:
                Image.fromarray(rgb).save(ref_png)
            out.write(b"FRAME\n")
            out.write(yuv[0].tobytes())
            out.write(yuv[1].tobytes())
            out.write(yuv[2].tobytes())

    meta = {
        "renderer_version": 1,
        "fixture": name,
        "description": FIXTURE_DESCRIPTIONS[name],
        "width": width,
        "height": height,
        "fps": fps,
        "seconds": seconds,
        "frames": frames,
        "pixel_format": "I420 BT.601 studio range (Y4M C420jpeg), matching encode.rs",
        "mono_font": font_path("mono"),
        "sans_font": font_path("sans"),
        "ref_frame": ref_frame,
        "y4m": y4m_path,
        "ref_png": ref_png,
        "ocr_regions": renderer.ocr_regions,
    }
    with open(meta_path, "w") as f:
        json.dump(meta, f, indent=2, sort_keys=True)
    return meta


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", default="scripts/screen-quality/_work")
    parser.add_argument("--fixtures", default=",".join(FIXTURE_NAMES))
    parser.add_argument("--sizes", default="1920x1080,1280x720")
    parser.add_argument("--fps", default="15,30")
    parser.add_argument("--seconds", type=float, default=2.0)
    args = parser.parse_args()
    os.makedirs(args.out, exist_ok=True)
    names = [n for n in args.fixtures.split(",") if n]
    for raw_size in args.sizes.split(","):
        width, height = (int(v) for v in raw_size.lower().split("x"))
        for fps in (int(v) for v in args.fps.split(",")):
            for name in names:
                meta = render_fixture(name, width, height, fps, args.seconds, args.out)
                print(f"{name} {width}x{height} @ {fps}: {meta['y4m']}")


if __name__ == "__main__":
    main()
