#!/usr/bin/env python3
"""极简本地 SMTP 服务器（仅本地端到端验证：接收并保存 DATA 为 .eml 文件）。

支持：EHLO/HELO、AUTH PLAIN（初始响应或两步）、AUTH LOGIN、AUTH XOAUTH2、
      MAIL FROM、RCPT TO、DATA、RSET、NOOP、QUIT。

用法：python tools/mock-smtp-server.py [port] [out_dir]
      （默认 2525；输出目录默认为系统临时目录下 mailthread-mock-smtp，可用环境变量 MOCK_SMTP_OUT 覆盖）
"""
import base64
import os
import socket
import sys
import tempfile
import threading
import time

OUT_DIR = os.path.join(tempfile.gettempdir(), "mailthread-mock-smtp")
_counter = 0
_lock = threading.Lock()


def save_mail(raw: bytes):
    global _counter
    with _lock:
        _counter += 1
        name = f"{int(time.time())}-{_counter:03d}.eml"
        path = os.path.join(OUT_DIR, name)
        with open(path, "wb") as fh:
            fh.write(raw)
        print(f"[smtp] saved {name} ({len(raw)} bytes)", flush=True)
        return path


def b64dec(s: str) -> str:
    try:
        return base64.b64decode(s.strip()).decode("utf-8", "replace")
    except Exception:  # noqa: BLE001
        return ""


def handle(conn: socket.socket):
    f = conn.makefile("rb")

    def send(s):
        conn.sendall(s.encode("utf-8") if isinstance(s, str) else s)

    send("220 mock-smtp.local ESMTP ready\r\n")
    while True:
        line = f.readline()
        if not line:
            break
        text = line.decode("utf-8", "replace").rstrip("\r\n")
        print(f"[smtp] {text[:140]}", flush=True)
        up = text.upper()
        if up.startswith("EHLO"):
            send(
                "250-mock-smtp.local\r\n250-SIZE 10485760\r\n"
                "250-AUTH PLAIN LOGIN XOAUTH2\r\n250 8BITMIME\r\n"
            )
        elif up.startswith("HELO"):
            send("250 mock-smtp.local\r\n")
        elif up.startswith("AUTH PLAIN"):
            parts = text.split(None, 2)
            b64 = parts[2] if len(parts) == 3 else ""
            if not b64:
                send("334 \r\n")
                b64 = f.readline().decode("utf-8", "replace")
            dec = b64dec(b64)
            print(f"[smtp] AUTH PLAIN: {dec!r}", flush=True)
            send("235 2.7.0 Authentication successful\r\n")
        elif up.startswith("AUTH LOGIN"):
            send("334 VXNlcm5hbWU6\r\n")
            user = b64dec(f.readline().decode("utf-8", "replace"))
            send("334 UGFzc3dvcmQ6\r\n")
            pw = b64dec(f.readline().decode("utf-8", "replace"))
            print(f"[smtp] AUTH LOGIN user={user!r} pass_len={len(pw)}", flush=True)
            send("235 2.7.0 Authentication successful\r\n")
        elif up.startswith("AUTH XOAUTH2"):
            parts = text.split(None, 2)
            b64 = parts[2] if len(parts) == 3 else ""
            if not b64:
                send("334 \r\n")
                b64 = f.readline().decode("utf-8", "replace")
            dec = b64dec(b64)
            print(f"[smtp] AUTH XOAUTH2: {dec[:100]!r}", flush=True)
            ok = dec.startswith("user=") and "auth=Bearer " in dec
            send("235 2.7.0 Authentication successful\r\n" if ok else "535 5.7.8 Authentication failed\r\n")
        elif up.startswith("MAIL FROM"):
            send("250 2.1.0 OK\r\n")
        elif up.startswith("RCPT TO"):
            send("250 2.1.5 OK\r\n")
        elif up == "DATA":
            send("354 End data with <CR><LF>.<CR><LF>\r\n")
            buf = b""
            while True:
                dl = f.readline()
                if not dl:
                    break
                if dl in (b".\r\n", b".\n"):
                    break
                if dl.startswith(b".."):
                    dl = dl[1:]
                buf += dl
            save_mail(buf)
            send("250 2.0.0 OK queued\r\n")
        elif up.startswith("RSET") or up.startswith("NOOP"):
            send("250 OK\r\n")
        elif up.startswith("QUIT"):
            send("221 2.0.0 Bye\r\n")
            break
        else:
            send("250 OK\r\n")
    try:
        f.close()
    except Exception:  # noqa: BLE001
        pass


def main():
    global OUT_DIR
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 2525
    if len(sys.argv) > 2:
        OUT_DIR = sys.argv[2]
    OUT_DIR = os.environ.get("MOCK_SMTP_OUT", OUT_DIR)
    os.makedirs(OUT_DIR, exist_ok=True)
    srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", port))
    srv.listen(8)
    print(f"[smtp] listening on 127.0.0.1:{port}, saving to {OUT_DIR}", flush=True)
    while True:
        conn, addr = srv.accept()
        print(f"[smtp] client {addr}", flush=True)
        threading.Thread(target=lambda c=conn: (handle(c), c.close()), daemon=True).start()


if __name__ == "__main__":
    main()
