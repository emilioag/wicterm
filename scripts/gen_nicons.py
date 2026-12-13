#!/usr/bin/env python3
"""Generate src/gui/nicons.rs (run: python3 scripts/gen_nicons.py src/gui/nicons.rs): the "nativo" icon set, from the design sheet's
path data. Arcs and relative commands are turned into absolute M/L/C/Z so the
Rust side only needs a tiny reader."""
import math, re, sys

def C(x, y, r): return f"M{x-r} {y}a{r} {r} 0 1 0 {2*r} 0a{r} {r} 0 1 0 {-2*r} 0"
def R(x, y, w, h, r): return (f"M{x+r} {y}h{w-2*r}a{r} {r} 0 0 1 {r} {r}v{h-2*r}a{r} {r} 0 0 1 {-r} {r}"
                              f"h{-(w-2*r)}a{r} {r} 0 0 1 {-r} {-r}v{-(h-2*r)}a{r} {r} 0 0 1 {r} {-r}z")
def L(*p): return "M" + " L".join(f"{p[i]} {p[i+1]}" for i in range(0, len(p), 2))
def D(x, y): return f"M{x} {y}h0.01"
def J(*a): return " ".join(a)

I = {
  'files': J(R(8, 3, 11, 14, 2), 'M5 7v11a2 2 0 0 0 2 2h9'),
  'outline': J(D(5, 7), L(9, 7, 19, 7), D(5, 12), L(9, 12, 19, 12), D(8, 17), L(12, 17, 19, 17)),
  'usages': J(C(12, 12, 7), C(12, 12, 2.5), L(12, 2.5, 12, 5), L(12, 19, 12, 21.5), L(2.5, 12, 5, 12), L(19, 12, 21.5, 12)),
  'debug': J(R(8, 8, 8, 12, 4), 'M9.5 8.5a2.5 2.5 0 0 1 5 0', L(4, 10, 8, 11.5), L(20, 10, 16, 11.5), L(4, 15, 8, 15), L(20, 15, 16, 15), L(4.5, 20, 8.5, 18), L(19.5, 20, 15.5, 18), L(12, 12, 12, 20)),
  'history': J('M4 4v4h4', 'M4.7 8A8 8 0 1 1 4 12', L(12, 8, 12, 12, 15, 14)),
  'branch': J(C(6, 5, 2), C(6, 19, 2), C(18, 7, 2), L(6, 7, 6, 17), 'M18 9c0 5-7 4-11 8.3'),
  'review': J(C(6, 5, 2), C(6, 19, 2), C(18, 19, 2), L(6, 7, 6, 17), 'M18 17V9a3 3 0 0 0-3-3h-4', L(13.5, 3.5, 11, 6, 13.5, 8.5)),
  'settings': J(L(4, 7, 11, 7), L(15, 7, 20, 7), C(13, 7, 2), L(4, 17, 7, 17), L(11, 17, 20, 17), C(9, 17, 2), L(4, 12, 15, 12), C(17, 12, 2)),
  'sidebar': J(R(3, 5, 18, 14, 3), L(9, 5, 9, 19), L(5.5, 9, 6.5, 9), L(5.5, 12, 6.5, 12)),
  'unfold': J(L(6, 7, 11, 12, 6, 17), L(13, 7, 18, 12, 13, 17)),
  'terminal': J(R(3, 4, 18, 16, 3), L(7, 9.5, 10, 12, 7, 14.5), L(12, 15, 17, 15)),
  'container': J('M12 3l8 4.5v9L12 21l-8-4.5v-9z', L(4, 7.5, 12, 12, 20, 7.5), L(12, 12, 12, 21)),
  'database': J('M5 6c0-1.7 3.1-3 7-3s7 1.3 7 3-3.1 3-7 3-7-1.3-7-3z', 'M5 6v12c0 1.7 3.1 3 7 3s7-1.3 7-3V6', 'M5 12c0 1.7 3.1 3 7 3s7-1.3 7-3'),
  'search': J(C(11, 11, 6.5), L(16, 16, 20, 20)),
  'command': J(R(3, 3, 18, 18, 4), L(8, 10, 11, 12, 8, 14), L(13, 14.5, 16, 14.5)),
  'plus': J(L(12, 5, 12, 19), L(5, 12, 19, 12)),
  'close': J(L(6.5, 6.5, 17.5, 17.5), L(17.5, 6.5, 6.5, 17.5)),
  'bell': J('M6 16v-5a6 6 0 0 1 12 0v5l1.5 2h-15z', 'M10 20.5a2 2 0 0 0 4 0'),
  'more': J(D(6, 12), D(12, 12), D(18, 12)),
  'shell': J(L(5, 8, 9, 12, 5, 16), L(11, 16, 19, 16)),
  'agent': J('M11 3.5c.6 4.3 2.2 6.1 6.5 6.8-4.3.6-5.9 2.4-6.5 6.7-.6-4.3-2.2-6.1-6.5-6.7 4.3-.7 5.9-2.5 6.5-6.8z', 'M18.5 15.5c.2 1.6.8 2.3 2.5 2.5-1.7.2-2.3.9-2.5 2.5-.2-1.6-.8-2.3-2.5-2.5 1.7-.2 2.3-.9 2.5-2.5z'),
  'repl': J(L(3.5, 8, 6.5, 11, 3.5, 14), L(9, 8, 12, 11, 9, 14), L(14.5, 8, 17.5, 11, 14.5, 14), L(4, 18, 20, 18)),
  'editor': J('M4 20h4L19 9a2.1 2.1 0 0 0-3-3L5 17z', L(14, 8, 17, 11)),
  'remote': J(C(12, 12, 8.5), L(3.5, 12, 20.5, 12), 'M12 3.5c3 3 3 14 0 17', 'M12 3.5c-3 3-3 14 0 17'),
  'play': 'M8 5.5l10.5 6.5L8 18.5z',
  'test': J(L(9, 3, 15, 3), 'M10 3v6l-5 9a2 2 0 0 0 1.7 3h10.6a2 2 0 0 0 1.7-3l-5-9V3', L(7, 15, 17, 15)),
  'logs': J(R(5, 3, 14, 18, 2.5), L(8.5, 8, 15.5, 8), L(8.5, 12, 15.5, 12), L(8.5, 16, 12.5, 16)),
  'back': L(14.5, 6, 8.5, 12, 14.5, 18),
  'next': L(9.5, 6, 15.5, 12, 9.5, 18),
  'new_query': J('M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z', L(14, 3, 14, 8, 19, 8), L(12, 11.5, 12, 17.5), L(9, 14.5, 15, 14.5)),
  'refresh': J('M20 12a8 8 0 1 1-2.3-5.7', L(20, 3.5, 20, 7.5, 16, 7.5)),
  'add_row': J(R(3, 5, 18, 14, 2.5), L(3, 10, 21, 10), L(9.5, 14.5, 14.5, 14.5), L(12, 12, 12, 17)),
  'trash': J(L(4, 7, 20, 7), 'M9 7V4.5h6V7', 'M6 7l1 13h10l1-13', L(10, 11, 10, 16), L(14, 11, 14, 16)),
  'check': L(5, 12.5, 10, 17.5, 19, 7),
  'undo': J('M9 14L4 9l5-5', 'M4 9h10a6 6 0 0 1 0 12h-3'),
  'filter': 'M4 5h16l-6 8v6l-4-2v-4z',
  'grid': J(R(3, 4, 18, 16, 2.5), L(3, 10, 21, 10), L(3, 15, 21, 15), L(9, 4, 9, 20)),
  'structure': J(R(3, 3, 7, 5, 1.5), R(14, 10, 7, 4, 1.5), R(14, 17, 7, 4, 1.5), L(6.5, 8, 6.5, 19, 14, 19), L(6.5, 12, 14, 12)),
  'key': J(C(8, 15, 4), L(11, 12, 20, 3), L(17, 6, 20, 9), L(14.5, 8.5, 16.5, 10.5)),
  'link': J('M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1', 'M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1'),
  'lock': J(R(5, 11, 14, 10, 2.5), 'M8 11V7.5a4 4 0 0 1 8 0V11', D(12, 16)),
  'download': J(L(12, 4, 12, 15), L(7, 10, 12, 15, 17, 10), L(5, 20, 19, 20)),
  'copy': J(R(8, 8, 12, 12, 2.5), 'M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2'),
  'layers': J('M12 3l9 5-9 5-9-5z', 'M3 12.5l9 5 9-5', 'M3 16.5l9 5 9-5'),
  'volume': J(R(3, 13, 18, 7, 2.5), 'M5 13l2.5-8h9l2.5 8', D(17, 16.5)),
  'network': J(C(12, 5, 2), C(5, 19, 2), C(19, 19, 2), L(12, 7, 12, 12), L(12, 12, 6.5, 17.5), L(12, 12, 17.5, 17.5)),
  'stop': R(6, 6, 12, 12, 2.5),
  'restart': J('M4.5 11a7.5 7.5 0 0 1 13.4-4.2L20 9', L(20, 4, 20, 9, 15, 9), 'M19.5 13a7.5 7.5 0 0 1-13.4 4.2L4 15', L(4, 20, 4, 15, 9, 15)),
  'stack': J(R(4, 3.5, 16, 5, 1.5), R(4, 10, 16, 5, 1.5), R(4, 16.5, 16, 4.5, 1.5)),
  'continue': J(L(6, 5, 6, 19), 'M10 5.5l9.5 6.5-9.5 6.5z'),
  'step_over': J('M4.5 13.5a7.5 7.5 0 0 1 14-3.7', L(19, 5, 18.5, 10, 13.5, 9.5), D(12, 19)),
  'step_into': J(L(12, 3.5, 12, 14), L(8, 10, 12, 14, 16, 10), D(12, 19.5)),
  'step_out': J(L(12, 14, 12, 3.5), L(8, 7.5, 12, 3.5, 16, 7.5), D(12, 19.5)),
  'breakpoint': J(C(12, 12, 6), C(12, 12, 2)),
  'commit': J(C(12, 12, 3.5), L(3, 12, 8.5, 12), L(15.5, 12, 21, 12)),
  'folder': 'M3 7.5a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z',
  'folder_open': J('M3 17V7.5a2 2 0 0 1 2-2h4l2 2h6a2 2 0 0 1 2 2v1.5', 'M3 17l2.6-5.2A2 2 0 0 1 7.4 10.5H20a1 1 0 0 1 .9 1.4L18.6 17a2 2 0 0 1-1.8 1.2H4.8A1.8 1.8 0 0 1 3 17z'),
  'eye': J('M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z', C(12, 12, 3)),
  'bolt': 'M13 3L5 14h6l-1 7 8-11h-6z',
  'image': J(R(3, 4, 18, 16, 3), C(9, 9.5, 1.8), 'M21 16l-5-5-9 9'),
  'doc': J('M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z', L(14, 3, 14, 8, 19, 8), L(8.5, 13, 15.5, 13), L(8.5, 17, 13, 17)),
  'fx': J('M15 4.5a3 3 0 0 0-4.5 1.5L8 19.5a3 3 0 0 1-4.5 1.5', L(7, 10, 14, 10), L(13.5, 13.5, 20, 20), L(20, 13.5, 13.5, 20)),
  'hash': J(L(9, 4, 7.5, 20), L(16.5, 4, 15, 20), L(4.5, 9, 20, 9), L(4, 15, 19.5, 15)),
  'sigma': 'M18 5H6l6 7-6 7h12',
  'type_t': J(L(5, 5, 19, 5), L(12, 5, 12, 19)),
  'index': J(L(5, 5, 5, 19), L(9, 7, 19, 7), L(9, 12, 16, 12), L(9, 17, 13, 17)),
  'gauge': J('M4 16a8 8 0 1 1 16 0', L(12, 16, 15.5, 10.5), D(12, 16)),
  'note': J('M9 18V5.5l10-2V16', C(6.5, 18, 2.5), C(16.5, 16, 2.5)),
  'info': J(C(12, 12, 8.5), L(12, 11, 12, 16), D(12, 8)),
  'pause': J(L(9, 6, 9, 18), L(15, 6, 15, 18)),
  'external': J(L(14, 4, 20, 4, 20, 10), L(20, 4, 11, 13), 'M18 14v4a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4'),
  'up': J(L(12, 19, 12, 5), L(6, 11, 12, 5, 18, 11)),
  'down': J(L(12, 5, 12, 19), L(6, 13, 12, 19, 18, 13)),
}

# Badges: (name, bg, glyph path | None, monogram | None, dark ink)
B = [
  ('db_table', '#3d7be0', 'grid', None), ('db_view', '#8a5cdc', 'eye', None), ('db_matview', '#1f9a8f', 'layers', None),
  ('db_partition', '#3d7be0', 'stack', None), ('db_foreign', '#2f8f9e', 'link', None), ('db_function', '#d9711f', 'fx', None),
  ('db_sequence', '#5c6a87', 'hash', None), ('db_index', '#8a6d12', 'index', None), ('db_type', '#c2457f', 'type_t', None),
  ('db_trigger', '#c4452e', 'bolt', None), ('db_schema', '#55555f', 'folder', None),
  ('f_rust', '#b8582a', None, 'RS'), ('f_python', '#3a6fb0', None, 'PY'), ('f_javascript', '#e0bf3a', None, 'JS'),
  ('f_typescript', '#2f6cb5', None, 'TS'), ('f_react', '#1f8fae', None, 'JX'), ('f_go', '#1f8fae', None, 'GO'),
  ('f_c', '#3d6fb6', None, 'C'), ('f_cpp', '#a8346a', None, 'C+'), ('f_swift', '#d9501f', None, 'SW'), ('f_java', '#b8452e', None, 'JV'),
  ('f_kotlin', '#7a4fc4', None, 'KT'), ('f_ruby', '#b8322a', None, 'RB'), ('f_lua', '#2f5fa8', None, 'LU'), ('f_zig', '#c97a14', None, 'ZG'),
  ('f_php', '#6a5fb0', None, 'PH'), ('f_html', '#cc5a2a', None, '<>'), ('f_css', '#5c4fd0', None, 'CSS'), ('f_vue', '#2f8f62', None, 'VU'),
  ('f_svelte', '#d9541f', None, 'SV'), ('f_json', '#6d6f78', None, '{}'), ('f_config', '#60666f', 'settings', None),
  ('f_xml', '#c25a2a', None, 'XML'), ('f_markdown', '#4f5663', None, 'MD'), ('f_text', '#6f7782', 'doc', None),
  ('f_shell', '#2f7d3c', None, '>_'), ('f_lock', '#6b6b74', 'lock', None), ('f_image', '#2f8f62', 'image', None),
  ('f_video', '#c45a2a', 'play', None), ('f_audio', '#2f8f9e', 'note', None), ('f_pdf', '#c4392b', None, 'PDF'),
  ('f_archive', '#9a6a00', 'container', None), ('f_database', '#5a5fd0', None, 'SQL'), ('f_shader', '#3a6f8f', None, 'GL'),
  ('f_model', '#6b7a99', 'container', None), ('f_table', '#2f7d4a', 'grid', None), ('f_word', '#2f5fa8', None, 'W'),
  ('f_font', '#6b6b74', None, 'Aa'), ('f_docker', '#2a7fd0', 'container', None), ('f_git', '#c4452e', 'branch', None),
  ('f_makefile', '#60666f', None, 'MK'), ('f_license', '#8a6d12', 'doc', None), ('f_readme', '#3a6fb0', 'info', None),
  ('f_npm', '#b8322a', None, 'NPM'), ('f_env', '#8a6d12', 'key', None), ('f_file', '#6f7782', 'doc', None),
  ('conn_postgres', '#3d6fb6', None, 'PG'), ('conn_redis', '#c4392b', None, 'RD'),
]
DARK_INK = {'f_javascript'}

# ---- path data → absolute M/L/C/Z ----
TOK = re.compile(r'[MmLlHhVvCcSsQqAaZz]|[-+]?(?:\d+\.\d*|\.\d+|\d+)(?:[eE][-+]?\d+)?')

def arc_to_cubics(x1, y1, rx, ry, phi, fa, fs, x2, y2):
    if rx == 0 or ry == 0:
        return [(x1, y1, x2, y2, x2, y2)]
    phi = math.radians(phi)
    cp, sp = math.cos(phi), math.sin(phi)
    dx, dy = (x1 - x2) / 2, (y1 - y2) / 2
    x1p, y1p = cp * dx + sp * dy, -sp * dx + cp * dy
    rx, ry = abs(rx), abs(ry)
    lam = x1p**2 / rx**2 + y1p**2 / ry**2
    if lam > 1:
        rx *= math.sqrt(lam); ry *= math.sqrt(lam)
    num = rx**2 * ry**2 - rx**2 * y1p**2 - ry**2 * x1p**2
    den = rx**2 * y1p**2 + ry**2 * x1p**2
    co = math.sqrt(max(0, num / den)) if den else 0
    if fa == fs:
        co = -co
    cxp, cyp = co * rx * y1p / ry, -co * ry * x1p / rx
    cx = cp * cxp - sp * cyp + (x1 + x2) / 2
    cy = sp * cxp + cp * cyp + (y1 + y2) / 2
    def ang(ux, uy, vx, vy):
        a = math.atan2(ux * vy - uy * vx, ux * vx + uy * vy)
        return a
    t1 = ang(1, 0, (x1p - cxp) / rx, (y1p - cyp) / ry)
    dt = ang((x1p - cxp) / rx, (y1p - cyp) / ry, (-x1p - cxp) / rx, (-y1p - cyp) / ry)
    if not fs and dt > 0: dt -= 2 * math.pi
    if fs and dt < 0: dt += 2 * math.pi
    n = max(1, math.ceil(abs(dt) / (math.pi / 2) - 1e-9))
    d = dt / n
    k = 4 / 3 * math.tan(d / 4)
    out = []
    t = t1
    def pt(t):
        x, y = rx * math.cos(t), ry * math.sin(t)
        return cp * x - sp * y + cx, sp * x + cp * y + cy
    def dv(t):
        x, y = -rx * math.sin(t), ry * math.cos(t)
        return cp * x - sp * y, sp * x + cp * y
    for _ in range(n):
        p0, p3 = pt(t), pt(t + d)
        d0, d3 = dv(t), dv(t + d)
        out.append((p0[0] + k * d0[0], p0[1] + k * d0[1], p3[0] - k * d3[0], p3[1] - k * d3[1], p3[0], p3[1]))
        t += d
    return out

def absolute(d):
    toks = TOK.findall(d)
    i, out = 0, []
    cx = cy = sx = sy = 0.0
    last_c2 = None
    cmd = None
    def num():
        nonlocal i
        v = float(toks[i]); i += 1; return v
    while i < len(toks):
        if toks[i].isalpha():
            cmd = toks[i]; i += 1
        elif cmd is None:
            raise ValueError(d)
        rel = cmd.islower(); c = cmd.upper()
        ox, oy = (cx, cy) if rel else (0, 0)
        if c == 'Z':
            out.append('Z'); cx, cy = sx, sy; last_c2 = None
            continue
        if c == 'M':
            cx, cy = ox + num(), oy + num(); sx, sy = cx, cy
            out.append(f'M{cx:.3f} {cy:.3f}')
            cmd = 'l' if rel else 'L'; last_c2 = None
        elif c == 'L':
            cx, cy = ox + num(), oy + num(); out.append(f'L{cx:.3f} {cy:.3f}'); last_c2 = None
        elif c == 'H':
            cx = (cx if rel else 0) + num(); out.append(f'L{cx:.3f} {cy:.3f}'); last_c2 = None
        elif c == 'V':
            cy = (cy if rel else 0) + num(); out.append(f'L{cx:.3f} {cy:.3f}'); last_c2 = None
        elif c == 'C':
            x1, y1, x2, y2, x, y = ox + num(), oy + num(), ox + num(), oy + num(), ox + num(), oy + num()
            out.append(f'C{x1:.3f} {y1:.3f} {x2:.3f} {y2:.3f} {x:.3f} {y:.3f}'); cx, cy = x, y; last_c2 = (x2, y2)
        elif c == 'S':
            x1, y1 = (2 * cx - last_c2[0], 2 * cy - last_c2[1]) if last_c2 else (cx, cy)
            x2, y2, x, y = ox + num(), oy + num(), ox + num(), oy + num()
            out.append(f'C{x1:.3f} {y1:.3f} {x2:.3f} {y2:.3f} {x:.3f} {y:.3f}'); cx, cy = x, y; last_c2 = (x2, y2)
        elif c == 'A':
            rx, ry, phi, fa, fs = num(), num(), num(), num(), num()
            x, y = ox + num(), oy + num()
            for (a, b, e, f, g, h) in arc_to_cubics(cx, cy, rx, ry, phi, int(fa), int(fs), x, y):
                out.append(f'C{a:.3f} {b:.3f} {e:.3f} {f:.3f} {g:.3f} {h:.3f}')
            cx, cy = x, y; last_c2 = None
        else:
            raise ValueError(c)
    return ' '.join(out)

def clean(s):
    # 3.000 -> 3, 3.500 -> 3.5
    return re.sub(r'(-?\d+)\.(\d*?)0*(?=[ A-Z]|$)', lambda m: m.group(1) + ('.' + m.group(2) if m.group(2) else ''), s)

def absolute_clean(d):
    toks = TOK.findall(d)
    return d

entries = []
for name, d in I.items():
    entries.append((name, d, None, None, False))
for name, bg, glyph, mono in B:
    entries.append((name, I[glyph] if glyph else '', bg, mono, name in DARK_INK))

BASE = 0x10F000
SKETCH = 0x10F800
lines = []
lines.append('//! The "nativo" icon set: wicterm\'s own line icons and colour badges,')
lines.append('//! drawn from the design sheet. Generated by a script from the sheet\'s')
lines.append('//! path data (24×24 grid, absolute M/L/C/Z); do not edit the table by hand.')
lines.append('//! Each icon is a private-use character (plane 16) that `Glyphs` draws.')
lines.append('')
lines.append(f'pub const BASE: u32 = 0x{BASE:X};')
lines.append('/// The same icons drawn as a hand-drawn sketch (the "boceto" set).')
lines.append(f'pub const SKETCH: u32 = 0x{SKETCH:X};')
lines.append('')
lines.append('/// One icon: line icon (stroked in the text colour) or a badge (a coloured')
lines.append('/// rounded square with a white symbol or monogram).')
lines.append('pub struct Spec {')
lines.append('    pub name: &\'static str,')
lines.append('    /// The character that draws it.')
lines.append('    pub ch: &\'static str,')
lines.append('    /// The character that draws it as a sketch.')
lines.append('    pub sk: &\'static str,')
lines.append('    /// Path on a 24×24 grid (absolute M, L, C, Z).')
lines.append('    pub d: &\'static str,')
lines.append('    /// Badge background (0xRRGGBB); None: a line icon.')
lines.append('    pub badge: Option<u32>,')
lines.append('    /// Monogram drawn on the badge instead of `d`.')
lines.append('    pub mono: &\'static str,')
lines.append('    /// Dark symbol on a light badge.')
lines.append('    pub dark_ink: bool,')
lines.append('}')
lines.append('')
lines.append('pub const ICONS: &[Spec] = &[')
for k, (name, d, bg, mono, dark) in enumerate(entries):
    ad = clean(absolute(d)) if d else ''
    badge = f'Some(0x{bg[1:].upper()})' if bg else 'None'
    lines.append(f'    Spec {{ name: "{name}", ch: "\\u{{{BASE + k:X}}}", sk: "\\u{{{SKETCH + k:X}}}", d: "{ad}", badge: {badge}, mono: "{mono or ""}", dark_ink: {str(dark).lower()} }},')
lines.append('];')
lines.append('')
lines.append('/// The character of icon `name` (None: no such icon).')
lines.append('pub fn glyph(name: &str) -> Option<&\'static str> {')
lines.append('    ICONS.iter().find(|s| s.name == name).map(|s| s.ch)')
lines.append('}')
lines.append('')
lines.append('/// The sketch character of icon `name`.')
lines.append('pub fn sketch_glyph(name: &str) -> Option<&\'static str> {')
lines.append('    ICONS.iter().find(|s| s.name == name).map(|s| s.sk)')
lines.append('}')
lines.append('')
lines.append('/// The icon a character draws, and whether as a sketch.')
lines.append('pub fn spec(c: char) -> Option<(&\'static Spec, bool)> {')
lines.append('    let c = c as u32;')
lines.append('    if let Some(i) = c.checked_sub(SKETCH) {')
lines.append('        return ICONS.get(i as usize).map(|s| (s, true));')
lines.append('    }')
lines.append('    c.checked_sub(BASE).and_then(|i| ICONS.get(i as usize)).map(|s| (s, false))')
lines.append('}')
open(sys.argv[1], 'w').write('\n'.join(lines) + '\n')
print(len(entries), 'icons')
