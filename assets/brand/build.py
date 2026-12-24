
import argparse
import base64
import math
import os
import shutil
import struct
import subprocess
import tempfile
import time
import urllib.request
from pathlib import Path

import uharfbuzz as hb
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

ROOT = Path(__file__).resolve().parent
PHI = (1 + 5**0.5) / 2

GEOM = dict(
    left_x=31, right_x=225,
    t1=(31, 65.5),
    hull_top=26.57,
    v0_x=125,
    band_up=19.2,
    p=(139, 143),
    crease_up=43.6,
    fold_low=19.8,
    l1_y=139.7,
    low_top=23.3,
    channel_low=56,
    n2=(120.5, 114.5),
    nose_end=14,
    band_low=20.4, band_low_pt=(189, 197),
    v4_y=198, hull_bl=23.9, hull_br=28.9, v3_x=122.7,
)
R_UP = dict(t1=(1.5, 0, 0), v0=(25, 0, 0), v1=(15, 0.2, 0.2), r1=(9, 0.35, 0.1), p=(2, 0, 0), q=(0, 0, 0))
R_LOW = dict(l1=(10, 0.15, 0.15), n1=(8, 0.3, 0), n2=(5, 0, 0), z=(0, 0, 0), t2=(2, 0, 0), v3=(28, 0, 0),
             v4=(14, 0.15, 0.15))
UPPER_SOFT, LOWER_SOFT = 0.8, 3.5

SMALL_GEOM = dict(p=(146, 143), n2=(113.5, 116.5))
SMALL_R_UP = dict(t1=(3.5, 0, 0), p=(4, 0, 0), v1=(18, 0.2, 0.2), r1=(12, 0.3, 0.1))
SMALL_R_LOW = dict(t2=(4, 0, 0), n1=(9, 0.3, 0), n2=(6, 0, 0))
SMALL_MAX_PX = 32


def add(a, b): return (a[0] + b[0], a[1] + b[1])
def sub(a, b): return (a[0] - b[0], a[1] - b[1])
def mul(a, k): return (a[0] * k, a[1] * k)
def lerp(a, b, t): return (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t)
def cross(a, b): return a[0] * b[1] - a[1] * b[0]


def unit(a):
    n = math.hypot(*a)
    return (a[0] / n, a[1] / n)


def meet(p, d, q, e):
    return add(p, mul(d, cross(sub(q, p), e) / cross(d, e)))


def ang_dir(deg):
    return (math.cos(math.radians(deg)), math.sin(math.radians(deg)))


def fmt(v):
    s = f"{v:.2f}".rstrip("0").rstrip(".")
    return "0" if s in ("-0", "") else s


def pt(p): return f"{fmt(p[0])} {fmt(p[1])}"


def polygons(small=False):
    G = {**GEOM, **SMALL_GEOM} if small else GEOM
    r_up = {**R_UP, **SMALL_R_UP} if small else R_UP
    r_low = {**R_LOW, **SMALL_R_LOW} if small else R_LOW
    L, Rx = G["left_x"], G["right_x"]
    t1 = G["t1"]
    v1 = (Rx, t1[1] + 1.4)
    v0 = meet(t1, ang_dir(-G["hull_top"]), (G["v0_x"], 0), (0, 1))
    p = G["p"]
    crease = ang_dir(-G["crease_up"])
    q = meet(t1, ang_dir(G["band_up"]), p, crease)
    r1 = meet(p, ang_dir(G["fold_low"]), (Rx, 0), (0, 1))
    up = [t1, v0, v1, r1, p, q]
    up_r = [r_up[k] for k in ("t1", "v0", "v1", "r1", "p", "q")]

    l1 = (L, G["l1_y"])
    n2 = G["n2"]
    n1 = meet(l1, ang_dir(-G["low_top"]), n2, ang_dir(180 + G["nose_end"]))
    z = meet(n2, ang_dir(180 - G["channel_low"]), G["band_low_pt"], ang_dir(G["band_low"]))
    v4 = (L, G["v4_y"])
    v3 = meet(v4, ang_dir(G["hull_bl"]), (G["v3_x"], 0), (0, 1))
    t2 = meet(z, ang_dir(G["band_low"]), v3, ang_dir(-G["hull_br"]))
    low = [l1, n1, n2, z, t2, v3, v4]
    low_r = [r_low[k] for k in ("l1", "n1", "n2", "z", "t2", "v3", "v4")]
    return (up, up_r, (q, crease), 2, 5), (low, low_r, (z, unit(sub(v4, z))), 6, 3)


def corner(prev, cur, nxt, spec):
    r, s_in, s_out = spec
    if r <= 0:
        return None
    u, v = unit(sub(prev, cur)), unit(sub(nxt, cur))
    ang = math.acos(max(-1.0, min(1.0, u[0] * v[0] + u[1] * v[1])))
    d = r / math.tan(ang / 2)
    k = 4 / 3 * math.tan((math.pi - ang) / 4) * math.tan(ang / 2)
    a = min(d * (1 + s_in), 0.48 * math.dist(prev, cur))
    b = min(d * (1 + s_out), 0.48 * math.dist(nxt, cur))
    p0, p3 = add(cur, mul(u, a)), add(cur, mul(v, b))
    ha = min(0.95, k + (1 - k) * 0.55 * s_in)
    hb_ = min(0.95, k + (1 - k) * 0.55 * s_out)
    return (p0, lerp(p0, cur, ha), lerp(p3, cur, hb_), p3)


def bez(c, t):
    a, b, d = lerp(c[0], c[1], t), lerp(c[1], c[2], t), lerp(c[2], c[3], t)
    e, f = lerp(a, b, t), lerp(b, d, t)
    return lerp(e, f, t), (a, e), (f, d)


def C3(c): return f"C{pt(c[1])} {pt(c[2])} {pt(c[3])}"


def _corners(pts, specs):
    n = len(pts)
    return [corner(pts[i - 1], pts[i], pts[(i + 1) % n], specs[i]) for i in range(n)]


def outline(pts, specs):
    cs = _corners(pts, specs)
    d = f"M{pt(cs[0][3] if cs[0] else pts[0])}"
    for i in list(range(1, len(pts))) + [0]:
        d += f"L{pt(cs[i][0])}{C3(cs[i])}" if cs[i] else f"L{pt(pts[i])}"
    return d + "Z"


def outline_points(pts, specs, steps=24):
    out = []
    for i, c in enumerate(_corners(pts, specs)):
        out += [bez(c, t / steps)[0] for t in range(steps + 1)] if c else [pts[i]]
    return out


def split(pts, specs, crease, fold_from, fold_to):
    n, cs = len(pts), _corners(pts, specs)
    c = cs[fold_from]
    side = lambda t: cross(crease[1], sub(bez(c, t)[0], crease[0]))
    lo, hi = 0.0, 1.0
    for _ in range(60):
        m = (lo + hi) / 2
        lo, hi = (lo, m) if side(lo) * side(m) <= 0 else (m, hi)
    mpt, (a, e), (f, d) = bez(c, (lo + hi) / 2)
    c1, c2 = (c[0], a, e, mpt), (mpt, f, d, c[3])

    def run(start, end):
        i, out = (start + 1) % n, ""
        while i != end:
            out += f"L{pt(cs[i][0])}{C3(cs[i])}" if cs[i] else f"L{pt(pts[i])}"
            i = (i + 1) % n
        return out

    band = f"M{pt(pts[fold_to])}" + run(fold_to, fold_from) + f"L{pt(c1[0])}{C3(c1)}Z"
    fold = f"M{pt(c1[3])}{C3(c2)}" + run(fold_from, fold_to) + f"L{pt(pts[fold_to])}Z"
    return band, fold


UP, LOW = polygons()
SM_UP, SM_LOW = polygons(small=True)
UP_D, LOW_D = outline(*UP[:2]), outline(*LOW[:2])
SM_UP_D, SM_LOW_D = outline(*SM_UP[:2]), outline(*SM_LOW[:2])
_pts = outline_points(*UP[:2]) + outline_points(*LOW[:2])
BBOX = (min(p[0] for p in _pts), min(p[1] for p in _pts), max(p[0] for p in _pts), max(p[1] for p in _pts))
SYM_W, SYM_H = BBOX[2] - BBOX[0], BBOX[3] - BBOX[1]
_sm_pts = outline_points(*SM_UP[:2]) + outline_points(*SM_LOW[:2])
SM_BBOX = (min(p[0] for p in _sm_pts), min(p[1] for p in _sm_pts),
           max(p[0] for p in _sm_pts), max(p[1] for p in _sm_pts))
SM_SYM_W, SM_SYM_H = SM_BBOX[2] - SM_BBOX[0], SM_BBOX[3] - SM_BBOX[1]

def _lin(c): return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4
def _gam(c): return 12.92 * c if c <= 0.0031308 else 1.055 * c ** (1 / 2.4) - 0.055


def _oklch_rgb(L, C, H):
    A, B = C * math.cos(math.radians(H)), C * math.sin(math.radians(H))
    l = (L + 0.3963377774 * A + 0.2158037573 * B) ** 3
    m = (L - 0.1055613458 * A - 0.0638541728 * B) ** 3
    s = (L - 0.0894841775 * A - 1.2914855480 * B) ** 3
    return (4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
            -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
            -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s)


def oklch(L, C, H):
    ok = lambda c: all(-1e-4 <= x <= 1 + 1e-4 for x in _oklch_rgb(L, c, H))
    if not ok(C):
        lo, hi = 0.0, C
        for _ in range(30):
            mid = (lo + hi) / 2
            lo, hi = (mid, hi) if ok(mid) else (lo, mid)
        C = lo
    return "#" + "".join(f"{round(max(0, min(1, _gam(max(0, x)))) * 255):02X}" for x in _oklch_rgb(L, C, H))


LIGHT_L = (0.68, 0.61, 0.55, 0.43, 0.34)
DARK_L = (0.74, 0.66, 0.60, 0.47, 0.38)
CHROMA_K = (0.80, 0.95, 1.0, 1.0, 0.90)
HUE_DRIFT = (0, 0, 0, 1, 2)


def ramp(h, c, Ls, ck=CHROMA_K):
    return [oklch(L, c * k, h + dh) for L, k, dh in zip(Ls, ck, HUE_DRIFT)]


def tint_ramp(h, c):
    return [oklch(L, k, h) for L, k in ((1.0, 0), (0.975, 0.012 * c / 0.2), (0.95, 0.02 * c / 0.2),
                                        (0.86, 0.045 * c / 0.2), (0.78, 0.06 * c / 0.2))]


NEUTRAL = (1, 1, 1, 1, 1)
GRAPHITE_LIGHT = ramp(265, 0.02, (0.62, 0.52, 0.45, 0.33, 0.23), NEUTRAL)
GRAPHITE_DARK = ramp(265, 0.015, (0.98, 0.90, 0.83, 0.64, 0.52), NEUTRAL)
GRAPHITE_BG = (oklch(0.33, 0.012, 265), oklch(0.17, 0.008, 265))
COBALT_LIGHT, COBALT_DARK = ramp(263, 0.215, LIGHT_L), ramp(263, 0.215, DARK_L)
PALETTES = {
    "graphite": ("石墨（默认，light 图标）", GRAPHITE_LIGHT, GRAPHITE_DARK, GRAPHITE_BG, GRAPHITE_DARK),
    "cobalt": ("钴蓝", COBALT_LIGHT, COBALT_DARK,
               (oklch(0.58, 0.20, 262), oklch(0.36, 0.19, 266)), tint_ramp(262, 0.2)),
    "indigo": ("靛青", ramp(277, 0.20, LIGHT_L), ramp(277, 0.20, DARK_L),
               (oklch(0.56, 0.19, 278), oklch(0.34, 0.17, 282)), tint_ramp(278, 0.19)),
    "ocean": ("深海蓝绿", ramp(232, 0.15, LIGHT_L), ramp(232, 0.15, (0.76, 0.68, 0.62, 0.49, 0.40)),
              (oklch(0.58, 0.13, 228), oklch(0.36, 0.10, 236)), tint_ramp(230, 0.13)),
    "midnight": ("午夜蓝", ramp(262, 0.16, (0.55, 0.47, 0.41, 0.31, 0.23)),
                 ramp(262, 0.17, (0.72, 0.64, 0.58, 0.45, 0.36)),
                 (oklch(0.42, 0.15, 262), oklch(0.22, 0.10, 266)), tint_ramp(262, 0.15)),
    "signature": ("石墨 + 一抹钴蓝（扩展）", GRAPHITE_LIGHT, GRAPHITE_DARK, GRAPHITE_BG, GRAPHITE_DARK),
}
STANDARD_PALETTES = ("graphite", "cobalt", "indigo", "ocean", "midnight")
EXTRA_PALETTES = ("signature",)
ACCENTS = {"signature": (COBALT_LIGHT, COBALT_DARK, COBALT_DARK)}
DEFAULT = "graphite"
DEFAULT_MODE = "light"
INK, PAPER = "#14161A", "#F3F5F8"


def lower_fold_near(r5):
    a, b = _to_oklch(r5[2]), _to_oklch(r5[3])
    return oklch((a[0] + b[0]) / 2 - 0.02, (a[1] + b[1]) / 2, (a[2] + b[2]) / 2)


def _to_oklch(h):
    r, g, b = (_lin(int(h[i:i + 2], 16) / 255) for i in (1, 3, 5))
    l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b) ** (1 / 3)
    m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b) ** (1 / 3)
    s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b) ** (1 / 3)
    L = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s
    A = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s
    B = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s
    return L, math.hypot(A, B), math.degrees(math.atan2(B, A)) % 360


def _grad(gid, p0, p1, stops):
    s = "".join(f'<stop offset="{fmt(o)}" stop-color="{c}"' + ("" if a == 1 else f' stop-opacity="{a}"') + "/>"
                for o, c, a in stops)
    return (f'<linearGradient id="{gid}" x1="{fmt(p0[0])}" y1="{fmt(p0[1])}" x2="{fmt(p1[0])}" y2="{fmt(p1[1])}" '
            f'gradientUnits="userSpaceOnUse">{s}</linearGradient>')


def _crease_grad(gid, crease, toward, soft, near, far, depth):
    c, d = crease
    n = (-d[1], d[0])
    if (toward[0] - c[0]) * n[0] + (toward[1] - c[1]) * n[1] < 0:
        n = (-n[0], -n[1])
    p0, p1 = sub(c, mul(n, soft / 2)), add(c, mul(n, depth))
    k = soft / (soft / 2 + depth)
    return _grad(gid, p0, p1, [(0, near, 0), (k, near, 1), (1, far, 1)])


def symbol(r5, pid, accent=None):
    b1, b2, b3, f1, f2 = r5
    uf1, uf2 = (accent[3], accent[4]) if accent else (f1, f2)
    up, low = UP[0], LOW[0]
    defs = (_grad(f"{pid}-ub", up[0], up[5], [(0, b3, 1), (0.55, b2, 1), (1, b1, 1)])
            + _crease_grad(f"{pid}-uf", UP[2], up[3], UPPER_SOFT, uf2, uf1, 75)
            + _grad(f"{pid}-lb", low[3], low[4], [(0, b3, 1), (0.6, b2, 1), (1, b1, 1)])
            + _crease_grad(f"{pid}-lf", LOW[2], low[1], LOWER_SOFT, lower_fold_near(r5), f2, 70))
    body = (f'<path fill="url(#{pid}-ub)" d="{UP_D}"/><path fill="url(#{pid}-uf)" d="{UP_D}"/>'
            f'<path fill="url(#{pid}-lb)" d="{LOW_D}"/><path fill="url(#{pid}-lf)" d="{LOW_D}"/>')
    return defs, body


def symbol_flat(band, fold, small=False, accent=None):
    up, low = (SM_UP, SM_LOW) if small else (UP, LOW)
    ub, uf = split(*up)
    lb, lf = split(*low)
    return "".join(f'<path fill="{c}" d="{d}"/>' for c, d in ((band, ub), (accent or fold, uf), (band, lb), (fold, lf)))


def flat(r5, accent=None, small=False):
    return symbol_flat(r5[1], r5[3], small, accent[3] if accent else None)


def symbol_mono(color, small=False):
    up_d, low_d = (SM_UP_D, SM_LOW_D) if small else (UP_D, LOW_D)
    return f'<path fill="{color}" d="{up_d}"/><path fill="{color}" d="{low_d}"/>'


TRAY_TEMPLATE_SIZE = 64
TRAY_TEMPLATE_FILL = 0.86


def tray_template_icon(size=TRAY_TEMPLATE_SIZE, fill_ratio=TRAY_TEMPLATE_FILL):
    sym_h = size * fill_ratio
    k = sym_h / SM_SYM_H
    sym_w = SM_SYM_W * k
    tx = (size - sym_w) / 2 - SM_BBOX[0] * k
    ty = (size - sym_h) / 2 - SM_BBOX[1] * k
    body = f'<g transform="translate({fmt(tx)} {fmt(ty)}) scale({k:.5f})">{symbol_mono("#000000", small=True)}</g>'
    return doc((size, size), body)


def place(body, x, y, h):
    k = h / SYM_H
    return f'<g transform="translate({fmt(x - BBOX[0] * k)} {fmt(y - BBOX[1] * k)}) scale({k:.5f})">{body}</g>'


GEIST_URL = "https://raw.githubusercontent.com/google/fonts/main/ofl/geist/Geist%5Bwght%5D.ttf"
GEIST_LOC = {"wght": 600}
TRACKING = -0.025


def wordmark(text="ZenPie"):
    font_path = Path(os.environ.get("XDG_CACHE_HOME", Path.home() / ".cache")) / "zenpie-brand" / "Geist.ttf"
    if not font_path.exists():
        font_path.parent.mkdir(parents=True, exist_ok=True)
        urllib.request.urlretrieve(GEIST_URL, font_path)
    f = hb.Font(hb.Face(hb.Blob.from_file_path(str(font_path))))
    f.set_variations(GEIST_LOC)
    buf = hb.Buffer()
    buf.add_str(text)
    buf.guess_segment_properties()
    hb.shape(f, buf, {"kern": True})
    tt = instantiateVariableFont(TTFont(str(font_path)), GEIST_LOC)
    glyphs, order = tt.getGlyphSet(), tt.getGlyphOrder()
    upem, cap = tt["head"].unitsPerEm, tt["OS/2"].sCapHeight
    pen = SVGPathPen(glyphs, ntos=fmt)
    x = 0.0
    for i, (info, pos) in enumerate(zip(buf.glyph_infos, buf.glyph_positions)):
        glyphs[order[info.codepoint]].draw(TransformPen(pen, (1, 0, 0, -1, x + pos.x_offset, -pos.y_offset)))
        x += pos.x_advance + (TRACKING * upem if i < len(buf.glyph_infos) - 1 else 0)
    return pen.getCommands(), x, cap


WORD = wordmark()

CAP_RATIO, GAP_RATIO, PAD = 1 / 3, 0.7, 16


def horizontal(sym_body, ink, h=200):
    d, w, cap = WORD
    cap_h = h * CAP_RATIO
    k = cap_h / cap
    sym_w = SYM_W * h / SYM_H
    tx = PAD + sym_w + cap_h * GAP_RATIO
    width = math.ceil(tx + w * k + PAD)
    body = place(sym_body, PAD, PAD, h)
    body += f'<path fill="{ink}" transform="translate({fmt(tx)} {fmt(PAD + h / 2 + cap_h / 2)}) scale({k:.5f})" d="{d}"/>'
    return (width, h + 2 * PAD), body


def stacked(sym_body, ink, h=200):
    d, w, cap = WORD
    cap_h = h * CAP_RATIO * 0.8
    k = cap_h / cap
    sym_w = SYM_W * h / SYM_H
    width = math.ceil(max(sym_w, w * k) + 2 * PAD)
    base = PAD + h + cap_h * 1.1 + cap_h
    body = place(sym_body, (width - sym_w) / 2, PAD, h)
    body += f'<path fill="{ink}" transform="translate({fmt((width - w * k) / 2)} {fmt(base)}) scale({k:.5f})" d="{d}"/>'
    return (width, math.ceil(base + PAD)), body


ICON = 1024
BODY_INSET = 100
BODY = ICON - 2 * BODY_INSET
BODY_RADIUS = BODY * 0.225
SYMBOL_H = BODY / PHI
OPTICAL_LIFT = 0.01


LIGHT_BG = ("#FFFFFF", "#E7E9EE")
LIGHT_STROKE = "#DADDE3"
AVATAR_SYMBOL = 0.56


def app_icon(name, mode="dark", shape="tile", small=False):
    _, light, _, (bg0, bg1), sym_r5 = PALETTES[name]
    acc_light, _, acc_icon = ACCENTS.get(name, (None, None, None))
    r5, acc = (sym_r5, acc_icon) if mode == "dark" else (light, acc_light)
    if mode == "light":
        bg0, bg1 = LIGHT_BG
    if shape == "tile":
        x0, size, rad = BODY_INSET, BODY, BODY_RADIUS
    elif shape == "app":
        x0, size, rad = 0, ICON, BODY_RADIUS
    else:
        x0, size, rad = 0, ICON, 0
    sym_h = size * (AVATAR_SYMBOL if shape == "circle" else 1 / PHI)
    sym_w = SYM_W * sym_h / SYM_H
    pid = f"icon-{name}-{mode}"
    if small:
        defs, sym = "", flat(r5, acc, small=True)
    else:
        defs, sym = symbol(r5, pid, acc)
    defs += _grad(f"{pid}-bg", (x0, x0), (x0 + size, x0 + size), [(0, bg0, 1), (1, bg1, 1)])
    if shape == "circle":
        base = f'<circle cx="{ICON / 2}" cy="{ICON / 2}" r="{ICON / 2}" fill="url(#{pid}-bg)"/>'
        edge = f'<circle cx="{ICON / 2}" cy="{ICON / 2}" r="{ICON / 2 - 2}" fill="none" stroke="{LIGHT_STROKE}" stroke-width="4"/>'
    else:
        base = f'<rect x="{x0}" y="{x0}" width="{size}" height="{size}" rx="{fmt(rad)}" fill="url(#{pid}-bg)"/>'
        edge = (f'<rect x="{x0 + 2}" y="{x0 + 2}" width="{size - 4}" height="{size - 4}" rx="{fmt(max(rad - 2, 0))}" '
                f'fill="none" stroke="{LIGHT_STROKE}" stroke-width="4"/>')
    sx = x0 + (size - sym_w) / 2
    sy = x0 + (size - sym_h) / 2 - size * OPTICAL_LIFT
    body = base + place(sym, sx, sy, sym_h) + (edge if mode == "light" and shape in ("tile", "circle", "app") else "")
    return doc((ICON, ICON), body, defs)


README_BANNER_SIZE = (1440, 360)
README_BANNER_THEMES = {
    "light": {
        "base": ("#E9EDF4", "#FBFCFE", "#E9EFF8"),
        "folds": ("#E3EBF8", "#D5DFF1", "#C7D5EA", "#D4E0F3", "#B5C6DF"),
        "line": "#8193AD",
        "logo": GRAPHITE_LIGHT,
        "ink": INK,
    },
    "dark": {
        "base": ("#1A2230", "#14171D", "#1A2334"),
        "folds": ("#32405A", "#28364E", "#202D44", "#1E2A40", "#172034"),
        "line": "#647999",
        "logo": GRAPHITE_DARK,
        "ink": PAPER,
    },
}


def readme_banner(theme):
    width, height = README_BANNER_SIZE
    left, center, right = theme["base"]
    base = _grad("base", (0, 0), (width, height), [(0, left, 1), (0.52, center, 1), (1, right, 1)])
    fold_defs, folds = symbol(theme["folds"], "banner-fold")
    line = theme["line"]
    contour = (f'<path d="{UP_D} {LOW_D}" fill="none" stroke="{line}" stroke-opacity=".4" '
               'stroke-width="1.4" vector-effect="non-scaling-stroke"/>')
    frame = f'width="{width}" height="{height}" rx="24"'
    clip = f'<clipPath id="frame"><rect {frame}/></clipPath>'

    body = (f'<g clip-path="url(#frame)"><rect {frame} fill="url(#base)"/>'
            + place(contour, -116, -221, 592) + place(folds, -155, -182, 592)
            + place(contour, 1056, -25, 568) + place(folds, 1136, -68, 568)
            + '</g>')
    (logo_width, logo_height), logo = horizontal(flat(theme["logo"]), theme["ink"], h=192)
    x = fmt((width - logo_width) / 2)
    y = fmt((height - logo_height) / 2)
    body += f'<g transform="translate({x} {y})">{logo}</g>'
    body += (f'<rect x="1" y="1" width="{width - 2}" height="{height - 2}" rx="23" fill="none" '
             f'stroke="{line}" stroke-opacity=".32" stroke-width="2"/>')
    return doc(README_BANNER_SIZE, body, base + fold_defs + clip)


def render_readme_banners():
    for mode, theme in README_BANNER_THEMES.items():
        out = ROOT / f"png/banner/zenpie-readme-banner-{mode}.png"
        render(readme_banner(theme), out, *README_BANNER_SIZE)


def doc(size, body, defs="", title="ZenPie"):
    w, h = size
    d = f"<defs>{defs}</defs>" if defs else ""
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {fmt(w)} {fmt(h)}" width="{fmt(w)}" height="{fmt(h)}" '
            f'role="img" aria-label="{title}"><title>{title}</title>{d}{body}</svg>\n')


def symbol_doc(body, defs=""):
    return doc((SYM_W + 2 * PAD, SYM_H + 2 * PAD), place(body, PAD, PAD, SYM_H), defs)


def find_chrome():
    for c in (os.environ.get("CHROME"), "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
              "/Applications/Chromium.app/Contents/MacOS/Chromium", shutil.which("google-chrome"),
              shutil.which("chromium"), shutil.which("chromium-browser")):
        if c and Path(c).exists():
            return c
    raise SystemExit("需要 Chrome / Chromium 来生成 PNG，可用 CHROME=/path/to/chrome 指定")


def render(svg_text, out, w, h):
    data = base64.b64encode(svg_text.encode()).decode()
    page = (f"<!doctype html><style>html,body{{margin:0;background:transparent;width:{w}px;height:{h}px;overflow:hidden}}"
            f"img{{display:block;width:{w}px;height:{h}px}}</style><img src='data:image/svg+xml;base64,{data}'>")
    with tempfile.TemporaryDirectory() as tmp:
        html, shot = Path(tmp, "p.html"), Path(tmp, "shot.png")
        html.write_text(page)
        proc = subprocess.Popen(
            [find_chrome(), "--headless=new", "--disable-gpu", "--hide-scrollbars", "--no-first-run",
             "--force-device-scale-factor=1", "--default-background-color=00000000", f"--window-size={w},{h}",
             f"--screenshot={shot}", f"--user-data-dir={tmp}/profile", html.as_uri()],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        deadline, last = time.time() + 45, -1
        while time.time() < deadline:
            if shot.exists() and shot.stat().st_size == last > 0:
                break
            last = shot.stat().st_size if shot.exists() else -1
            time.sleep(0.2)
        proc.terminate()
        proc.wait(timeout=5)
        if not shot.exists():
            raise SystemExit(f"Chrome 未能生成 {out}")
        Path(out).parent.mkdir(parents=True, exist_ok=True)
        shutil.move(shot, out)


def ico(pngs, out):
    blobs = [(s, Path(p).read_bytes()) for s, p in pngs]
    head, offset, entries, data = struct.pack("<HHH", 0, 1, len(blobs)), 6 + 16 * len(blobs), b"", b""
    for size, blob in blobs:
        entries += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(blob), offset)
        offset += len(blob)
        data += blob
    Path(out).write_bytes(head + entries + data)


def write(rel, text):
    p = ROOT / rel
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(text)
    return text


def main():
    ap = argparse.ArgumentParser(description="生成 ZenPie 品牌资产")
    ap.add_argument("--all-rasters", action="store_true", help="为所有选中配色生成 PNG / ICO（默认只生成默认配色）")
    ap.add_argument("--extra", action="append", choices=EXTRA_PALETTES, default=[], help="追加扩展配色（可重复指定）")
    ap.add_argument("--all", action="store_true", help="生成全部扩展配色与全量栅格")
    ap.add_argument("--readme-banner", action="store_true", help="只生成深浅两版 README 横幅")
    args = ap.parse_args()

    if args.readme_banner:
        render_readme_banners()
        return

    extras = list(EXTRA_PALETTES) if args.all else list(dict.fromkeys(args.extra))
    selected = list(STANDARD_PALETTES) + extras
    raster_palettes = selected if (args.all or args.all_rasters) else [DEFAULT]

    for d in ("svg", "png", "icons", "web"):
        shutil.rmtree(ROOT / d, ignore_errors=True)
        (ROOT / d).mkdir()
    for d in ("svg/symbol", "svg/logo", "svg/icon", "svg/avatar", "png/logo", "png/avatar"):
        (ROOT / d).mkdir(parents=True)

    for name in selected:
        _, light, dark, _, _ = PALETTES[name]
        acc_light, acc_dark, _ = ACCENTS.get(name, (None, None, None))
        for bg, r5, ink, acc in (("onlight", light, INK, acc_light), ("ondark", dark, PAPER, acc_dark)):
            gdefs, gsym = symbol(r5, f"{name}-{bg}", acc)
            for suffix, defs, sym in (("", "", flat(r5, acc)), ("-gradient", gdefs, gsym)):
                write(f"svg/symbol/zenpie-symbol-{name}-{bg}{suffix}.svg", symbol_doc(sym, defs))
                size, body = horizontal(sym, ink)
                write(f"svg/logo/zenpie-logo-horizontal-{name}-{bg}{suffix}.svg", doc(size, body, defs))
                size, body = stacked(sym, ink)
                write(f"svg/logo/zenpie-logo-stacked-{name}-{bg}{suffix}.svg", doc(size, body, defs))
            write(f"svg/symbol/zenpie-symbol-{name}-{bg}-small.svg", symbol_doc(flat(r5, acc, small=True)))
    for color_name, color in (("ink", INK), ("white", "#FFFFFF")):
        write(f"svg/symbol/zenpie-symbol-mono-{color_name}.svg", symbol_doc(symbol_mono(color)))
        size, body = horizontal(symbol_mono(color), color)
        write(f"svg/logo/zenpie-logo-horizontal-mono-{color_name}.svg", doc(size, body))
    d, w, cap = WORD
    write("svg/logo/zenpie-wordmark.svg", doc((w, cap), f'<path fill="{INK}" transform="translate(0 {fmt(cap)})" d="{d}"/>'))

    icons = {}
    for name in selected:
        for mode in ("dark", "light"):
            icons[(name, mode)] = write(f"svg/icon/zenpie-icon-{name}-{mode}.svg", app_icon(name, mode))
            icons[(name, mode, "small")] = app_icon(name, mode, small=True)
            write(f"svg/icon/zenpie-icon-{name}-{mode}-full-bleed.svg", app_icon(name, mode, "full"))
            for shape in ("circle", "square"):
                write(f"svg/avatar/zenpie-avatar-{name}-{mode}-{shape}.svg", app_icon(name, mode, shape))

    def icon_png(name, mode, s):
        return ROOT / f"png/icon/{name}/zenpie-icon-{name}-{mode}-{s}.png"

    for name in raster_palettes:
        for mode in ("dark", "light"):
            for s in (16, 32, 48, 64, 128, 256, 512, 1024):
                svg = icons[(name, mode, "small")] if s <= SMALL_MAX_PX else icons[(name, mode)]
                render(svg, icon_png(name, mode, s), s, s)
            with tempfile.TemporaryDirectory() as tmp:
                frames = []
                for s in (16, 32, 48, 64, 256):
                    p = Path(tmp, f"{s}.png")
                    render(app_icon(name, mode, "app", small=s <= SMALL_MAX_PX), p, s, s)
                    frames.append((s, p))
                ico(frames, ROOT / f"icons/zenpie-{name}-{mode}.ico")
            for shape in ("circle", "square"):
                render(app_icon(name, mode, shape), ROOT / f"png/avatar/zenpie-avatar-{name}-{mode}-{shape}-512.png", 512, 512)
        if name == DEFAULT and shutil.which("iconutil"):
            for mode in ("dark", "light"):
                with tempfile.TemporaryDirectory() as tmp:
                    iset = Path(tmp, "zenpie.iconset")
                    iset.mkdir()
                    for s in (16, 32, 128, 256, 512):
                        shutil.copy(icon_png(name, mode, s), iset / f"icon_{s}x{s}.png")
                        shutil.copy(icon_png(name, mode, s * 2), iset / f"icon_{s}x{s}@2x.png")
                    subprocess.run(["iconutil", "-c", "icns", str(iset), "-o",
                                    str(ROOT / f"icons/zenpie-{name}-{mode}.icns")], check=True)
    for name in raster_palettes:
        for bg in ("onlight", "ondark"):
            for suffix in ("", "-gradient"):
                svg = (ROOT / f"svg/logo/zenpie-logo-horizontal-{name}-{bg}{suffix}.svg").read_text()
                vw, vh = (float(v) for v in svg.split('viewBox="')[1].split('"')[0].split()[2:])
                render(svg, ROOT / f"png/logo/zenpie-logo-horizontal-{name}-{bg}{suffix}-1200w.png", 1200,
                       round(1200 * vh / vw))

    write("svg/icon/zenpie-tray-template.svg", tray_template_icon())
    render(tray_template_icon(), ROOT / f"png/icon/zenpie-tray-template-{TRAY_TEMPLATE_SIZE}.png",
           TRAY_TEMPLATE_SIZE, TRAY_TEMPLATE_SIZE)

    write("web/favicon.svg", icons[(DEFAULT, DEFAULT_MODE, "small")])
    with tempfile.TemporaryDirectory() as tmp:
        sizes = [(s, Path(tmp, f"{s}.png")) for s in (16, 32, 48)]
        for s, p in sizes:
            render(icons[(DEFAULT, DEFAULT_MODE, "small")] if s <= SMALL_MAX_PX else icons[(DEFAULT, DEFAULT_MODE)], p, s, s)
        ico(sizes, ROOT / "web/favicon.ico")
    render(app_icon(DEFAULT, DEFAULT_MODE, "full"), ROOT / "web/apple-touch-icon.png", 180, 180)
    render_readme_banners()
    print(f"done → {ROOT.relative_to(ROOT.parent.parent)}  "
          f"(svg: {', '.join(selected)}; rasters: {', '.join(raster_palettes)}; icon symbol h = body/φ = {SYMBOL_H:.0f}px)")


if __name__ == "__main__":
    main()
