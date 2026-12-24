#!/usr/bin/env python3
"""生成 Tauri 应用图标（src-tauri/icons/icon.ico：64x64 PNG-in-ICO）。"""
import math
import os
import struct
import zlib

W = H = 64
OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "src-tauri", "icons")
os.makedirs(OUT, exist_ok=True)


def pixel(x, y):
    r = 14.0
    dx = min(x, W - 1 - x)
    dy = min(y, H - 1 - y)
    alpha = 255
    if dx < r and dy < r:
        if math.hypot(r - dx, r - dy) > r:
            alpha = 0
    t = (x + y) / (W + H)
    R = int(79 + (124 - 79) * t)
    G = int(107 + (92 - 107) * t)
    B = 255
    ex0, ex1 = 0.22 * W, 0.78 * W
    ey0, ey1 = 0.33 * H, 0.67 * H
    col = (R, G, B, alpha)
    if ex0 <= x <= ex1 and ey0 <= y <= ey1:
        col = (255, 255, 255, alpha)
        cx = (ex0 + ex1) / 2
        mid_y = ey0 + (ey1 - ey0) * 0.45

        def near_line(px, py, ax, ay, bx, by, th):
            vx, vy = bx - ax, by - ay
            wx, wy = px - ax, py - ay
            l2 = vx * vx + vy * vy
            tt = max(0.0, min(1.0, (wx * vx + wy * vy) / l2))
            qx, qy = ax + tt * vx, ay + tt * vy
            return math.hypot(px - qx, py - qy) <= th

        if near_line(x, y, ex0, ey0, cx, mid_y, 1.6) or near_line(x, y, cx, mid_y, ex1, ey0, 1.6):
            col = (R, G, B, alpha)
    return col


def png_bytes():
    raw = bytearray()
    for y in range(H):
        raw.append(0)
        for x in range(W):
            raw += bytes(pixel(x, y))

    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)

    ihdr = struct.pack(">IIBBBBB", W, H, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(bytes(raw), 9)) + chunk(b"IEND", b"")


def ico_bytes(png):
    # ICONDIR + 1 ICONDIRENTRY + PNG
    return (
        struct.pack("<HHH", 0, 1, 1)
        + struct.pack("<BBBBHHII", W, H, 0, 0, 1, 32, len(png), 22)
        + png
    )


if __name__ == "__main__":
    png = png_bytes()
    with open(os.path.join(OUT, "icon.ico"), "wb") as f:
        f.write(ico_bytes(png))
    with open(os.path.join(OUT, "icon.png"), "wb") as f:
        f.write(png)
    print("icons written to", OUT)
