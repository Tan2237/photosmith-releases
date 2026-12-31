#!/usr/bin/env python3
"""生成 PhotoSmith 的图标资产。纯标准库，无第三方依赖。

图形与标题栏品牌标记同源：两张叠放的照片卡片 + 强调色角标。
16/24 像素省掉背卡与第二个山尖，只留实心卡片 + 山形 + 太阳点，
保证任务栏与列表视图那种小尺寸下仍然可读。

用法：python tools/make_icons.py
产物：
  engine/assets/icon.ico      EXE 资源（16/24/32/48/64/128/256）
  engine/assets/icon-256.png  桌面窗口图标（运行时解码）
  ui/favicon.ico              浏览器调试模式的标签页图标（16/32/48）
  ui/favicon.png              同一图标 32px PNG
"""
import math
import os
import struct
import zlib

ACCENT_TOP = (62, 116, 224)
ACCENT_BOTTOM = (38, 78, 178)
GLYPH = (255, 255, 255)
DETAIL = (34, 66, 150)
WHITE = (255, 255, 255, 255)


def rounded_rect_sdf(x, y, cx, cy, hw, hh, r):
    qx = abs(x - cx) - (hw - r)
    qy = abs(y - cy) - (hh - r)
    outside = math.hypot(max(qx, 0.0), max(qy, 0.0))
    return outside + min(max(qx, qy), 0.0) - r


def triangle_distance(x, y, p):
    """p 为逆时针三点；返回正数表示在三角形内部（单位是像素距离）。"""
    best = 1e9
    for i in range(3):
        ax, ay = p[i]
        bx, by = p[(i + 1) % 3]
        ex, ey = bx - ax, by - ay
        length = math.hypot(ex, ey) or 1.0
        # 逆时针三角形：内部在每条边的左侧，叉积为正。
        d = (ex * (y - ay) - ey * (x - ax)) / length
        if d < best:
            best = d
    return best


def cover(distance):
    """把有符号距离（像素，内部为负）换成 0..1 覆盖率。"""
    return min(1.0, max(0.0, 0.5 - distance))


def ring_cover(distance, half_stroke):
    return cover(abs(distance) - half_stroke)


def render(size):
    """返回 size*size 的 RGBA 元组列表。"""
    px = [[0.0, 0.0, 0.0, 0.0] for _ in range(size * size)]
    s = float(size)

    def blend(x, y, color, alpha):
        if alpha <= 0.0:
            return
        a = min(1.0, alpha)
        i = y * size + x
        dst = px[i]
        da = dst[3]
        out_a = a + da * (1.0 - a)
        if out_a <= 0.0:
            return
        for c in range(3):
            dst[c] = (color[c] * a + dst[c] * da * (1.0 - a)) / out_a
        dst[3] = out_a

    # 背景：圆角方块 + 竖向渐变
    radius = 0.225 * s
    for y in range(size):
        t = y / s
        color = tuple(
            int(round(ACCENT_TOP[c] + (ACCENT_BOTTOM[c] - ACCENT_TOP[c]) * t))
            for c in range(3)
        )
        for x in range(size):
            d = rounded_rect_sdf(x + 0.5, y + 0.5, s / 2, s / 2, s / 2, s / 2, radius)
            a = cover(d)
            if a > 0.0:
                blend(x, y, color, a)

    simple = size <= 24
    if simple:
        card = (0.5 * s, 0.5 * s, 0.325 * s, 0.225 * s, 0.07 * s)
        sun = (0.635 * s, 0.385 * s, 0.062 * s)
        peaks = [
            [(0.215 * s, 0.705 * s), (0.375 * s, 0.495 * s), (0.545 * s, 0.705 * s)],
        ]
        if size >= 24:
            peaks.append(
                [(0.455 * s, 0.705 * s), (0.610 * s, 0.535 * s), (0.775 * s, 0.705 * s)]
            )
        back = None
        front = card
    else:
        back = (0.405 * s, 0.400 * s, 0.235 * s, 0.185 * s, 0.065 * s)
        front = (0.560 * s, 0.570 * s, 0.275 * s, 0.215 * s, 0.065 * s)
        sun = (0.655 * s, 0.470 * s, 0.052 * s)
        peaks = [
            [(0.335 * s, 0.715 * s), (0.465 * s, 0.555 * s), (0.605 * s, 0.715 * s)],
            [(0.525 * s, 0.715 * s), (0.645 * s, 0.605 * s), (0.775 * s, 0.715 * s)],
        ]

    def draw_rect(shape, color, alpha=1.0, ring=False):
        cx, cy, hw, hh, r = shape
        for y in range(size):
            for x in range(size):
                d = rounded_rect_sdf(x + 0.5, y + 0.5, cx, cy, hw, hh, r)
                a = ring_cover(d, 0.026 * s) if ring else cover(d)
                if a > 0.0:
                    blend(x, y, color, a * alpha)

    def card_alpha(x, y):
        cx, cy, hw, hh, r = front
        return cover(rounded_rect_sdf(x + 0.5, y + 0.5, cx, cy, hw, hh, r))

    if back is not None:
        draw_rect(back, WHITE, alpha=0.62, ring=True)
    draw_rect(front, WHITE)

    # 卡片内部的细节用深蓝，并裁到卡片范围内，避免溢到背景上。
    for y in range(size):
        for x in range(size):
            clip = card_alpha(x, y)
            if clip <= 0.0:
                continue
            a = cover(math.hypot(x + 0.5 - sun[0], y + 0.5 - sun[1]) - sun[2]) * clip
            if a > 0.0:
                blend(x, y, DETAIL, a)
            for p in peaks:
                d = triangle_distance(x + 0.5, y + 0.5, p)
                a = cover(-d) * clip
                if a > 0.0:
                    blend(x, y, DETAIL, a)

    out = []
    for i in range(size * size):
        r, g, b, a = px[i]
        out.append(
            (
                int(round(r)),
                int(round(g)),
                int(round(b)),
                int(round(a * 255.0)),
            )
        )
    return out


def bmp_entry(pix, size):
    header = struct.pack('<IiiHHIIiiII', 40, size, size * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    rows = []
    for y in range(size - 1, -1, -1):
        row = []
        for x in range(size):
            r, g, b, a = pix[y * size + x]
            row.append(struct.pack('<BBBB', b, g, r, a))
        rows.append(b''.join(row))
    mask_row = ((size + 31) // 32) * 4
    mask = b'\x00' * (mask_row * size)
    return header + b''.join(rows) + mask


def png_bytes(pix, size):
    raw = []
    for y in range(size):
        raw.append(b'\x00')
        for x in range(size):
            r, g, b, a = pix[y * size + x]
            raw.append(struct.pack('<BBBB', r, g, b, a))
    body = b''.join(raw)

    def chunk(kind, data):
        payload = kind + data
        return (
            struct.pack('>I', len(data))
            + payload
            + struct.pack('>I', zlib.crc32(payload) & 0xFFFFFFFF)
        )

    ihdr = struct.pack('>IIBBBBB', size, size, 8, 6, 0, 0, 0)
    return (
        b'\x89PNG\r\n\x1a\n'
        + chunk(b'IHDR', ihdr)
        + chunk(b'IDAT', zlib.compress(body, 9))
        + chunk(b'IEND', b'')
    )


def ico_bytes(entries):
    """entries: [(size, payload, use_png)]"""
    out = [struct.pack('<HHH', 0, 1, len(entries))]
    offset = 6 + 16 * len(entries)
    for size, payload, _ in entries:
        dim = 0 if size >= 256 else size
        out.append(struct.pack('<BBBBHHII', dim, dim, 0, 0, 1, 32, len(payload), offset))
        offset += len(payload)
    out.extend(payload for _, payload, _ in entries)
    return b''.join(out)


def build(sizes):
    rendered = {}
    entries = []
    for size in sizes:
        pix = render(size)
        rendered[size] = pix
        payload = png_bytes(pix, size) if size >= 128 else bmp_entry(pix, size)
        entries.append((size, payload, size >= 128))
    return rendered, entries


def main():
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    full, entries = build([16, 24, 32, 48, 64, 128, 256])
    small, small_entries = build([16, 32, 48])
    assets = os.path.join(root, 'engine', 'assets')
    ui = os.path.join(root, 'ui')
    os.makedirs(assets, exist_ok=True)

    with open(os.path.join(assets, 'icon.ico'), 'wb') as f:
        f.write(ico_bytes(entries))
    with open(os.path.join(assets, 'icon-256.png'), 'wb') as f:
        f.write(png_bytes(full[256], 256))
    with open(os.path.join(ui, 'favicon.ico'), 'wb') as f:
        f.write(ico_bytes(small_entries))
    with open(os.path.join(ui, 'favicon.png'), 'wb') as f:
        f.write(png_bytes(small[32], 32))

    for name in ('icon.ico', 'icon-256.png'):
        path = os.path.join(assets, name)
        print(name, os.path.getsize(path), 'bytes')
    for name in ('favicon.ico', 'favicon.png'):
        path = os.path.join(ui, name)
        print(name, os.path.getsize(path), 'bytes')


if __name__ == '__main__':
    main()
