#!/usr/bin/env python3
"""极简本地 IMAP 服务器（仅用于本地端到端验证）。

支持命令：CAPABILITY / LOGIN / AUTHENTICATE XOAUTH2 / SELECT / EXAMINE /
FETCH / UID FETCH / UID SEARCH / NOOP / LOGOUT。
把 fixtures/emails/*.eml（或环境变量 MOCK_IMAP_DIR 指定的目录）当作邮件提供给客户端。

目录约定（每次 SELECT 时重新扫描，便于在服务器运行期间模拟新到/删除邮件）：
- 文件名以数字开头（如 `0007_foo.eml`）→ 该数字即 UID；否则按排序依次分配 1..N。
- 文件名包含 `seen` → 该邮件带 `\\Seen` 标志（模拟已在别处读过）。
- 环境变量 MOCK_IMAP_UIDVALIDITY 指定 UIDVALIDITY（默认 1）；UIDNEXT = 最大 UID + 1。
- UID SEARCH 支持 `ALL` / `SINCE dd-Mon-yyyy`（按邮件 Date 头） / `UID <set>`。
AUTHENTICATE XOAUTH2 会解码并打印客户端送来的 `user=...\\x01auth=Bearer ...` 串（仅本地测试用）。

用法：python tools/mock-imap-server.py [port]   （默认 11430，监听 127.0.0.1）
"""
import base64
import email.utils
import os
import re
import socket
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
FIX_DIR = os.environ.get("MOCK_IMAP_DIR") or os.path.normpath(os.path.join(HERE, "..", "fixtures", "emails"))
UIDVALIDITY = int(os.environ.get("MOCK_IMAP_UIDVALIDITY", "1"))


def load_messages():
    """返回按 UID 升序的 [(uid, seen, raw), ...]。"""
    files = sorted(f for f in os.listdir(FIX_DIR) if f.endswith(".eml"))
    msgs = []
    auto = 0
    for f in files:
        m = re.match(r"^(\d+)", f)
        if m:
            uid = int(m.group(1))
        else:
            auto += 1
            uid = auto
        with open(os.path.join(FIX_DIR, f), "rb") as fh:
            raw = fh.read()
        msgs.append((uid, "seen" in f.lower(), raw))
    msgs.sort(key=lambda t: t[0])
    return msgs


def parse_uid_set(seq: str, uids):
    """解析 UID sequence-set（逗号 + 冒号范围，`*` 表示最大 UID）。返回所选 UID 列表（按原顺序）。"""
    if not uids:
        return []
    mx = max(uids)
    want = set()

    def val(tok):
        return mx if tok == "*" else int(tok)

    for part in seq.split(","):
        if ":" in part:
            a, b = part.split(":", 1)
            lo, hi = val(a), val(b)
            if lo > hi:
                lo, hi = hi, lo
            for u in uids:
                if lo <= u <= hi:
                    want.add(u)
        else:
            want.add(val(part))
    return [u for u in uids if u in want]


def parse_seq(seq: str, total: int):
    """解析 IMAP sequence-set，如 "1:20"、"1:*"、"3"、"1,3:5"。返回 1-based 序号列表。"""
    out = []
    for part in seq.split(","):
        if ":" in part:
            a, b = part.split(":", 1)
            a = 1 if a == "*" else int(a)
            b = total if b == "*" else int(b)
            lo, hi = min(a, b), max(a, b)
            out.extend(range(max(1, lo), min(total, hi) + 1))
        else:
            n = total if part == "*" else int(part)
            if 1 <= n <= total:
                out.append(n)
    return out


def header_of(raw: bytes) -> bytes:
    idx = raw.find(b"\r\n\r\n")
    if idx < 0:
        idx = raw.find(b"\n\n")
        return raw if idx < 0 else raw[: idx + 2]
    return raw[: idx + 4]


def date_ts(raw: bytes):
    """取邮件 Date 头的时间戳；解析失败返回 None。"""
    try:
        head = header_of(raw).decode("utf-8", "replace")
        for line in re.split(r"\r?\n(?![ \t])", head):
            if line.lower().startswith("date:"):
                val = line.split(":", 1)[1].strip()
                dt = email.utils.parsedate_to_datetime(val)
                return dt.timestamp()
    except Exception:  # noqa: BLE001
        pass
    return None


def do_search(criteria: str, msgs):
    """支持 ALL / SINCE <date> / UID <set>；其他未知条件按 ALL 处理（宽松兼容）。"""
    crit = criteria.strip()
    up = crit.upper()
    uids = [m[0] for m in msgs]
    m = re.match(r"(?i)^SINCE\s+(\d{1,2})-([A-Za-z]{3})-(\d{4})\s*$", crit)
    if m:
        months = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"]
        try:
            day, mon, year = int(m.group(1)), months.index(m.group(2).lower()) + 1, int(m.group(3))
            cutoff = email.utils.parsedate_to_datetime(f"{mon:02d}/{day:02d}/{year}").timestamp()
            out = []
            for uid, _seen, raw in msgs:
                ts = date_ts(raw)
                if ts is None or ts >= cutoff:
                    out.append(uid)
            return out
        except Exception:  # noqa: BLE001
            return uids
    m = re.match(r"(?i)^UID\s+(\S+)\s*$", crit)
    if m:
        return parse_uid_set(m.group(1), uids)
    return uids


def fetch_response(tag: str, msgs, seqs_selected, items: str, by_uid: bool):
    """生成 FETCH 响应字节（BODY[HEADER] / BODY[] + UID + FLAGS）。"""
    out = bytearray()
    header_only = "HEADER" in items.upper()
    for seq in seqs_selected:
        uid, seen, raw = msgs[seq - 1]
        data = header_of(raw) if header_only else raw
        flags = r"\Seen" if seen else ""
        section = "BODY[HEADER]" if header_only else "BODY[]"
        out += (
            f"* {seq} FETCH (UID {uid} FLAGS ({flags}) {section} {{{len(data)}}}\r\n".encode()
            + data
            + b")\r\n"
        )
    out += f"{tag} OK FETCH completed\r\n".encode()
    return bytes(out)


def handle(conn, initial_msgs):
    conn.sendall(b"* OK [CAPABILITY IMAP4rev1] mock-imap ready\r\n")
    buf = b""
    msgs = initial_msgs
    while True:
        while b"\r\n" not in buf:
            chunk = conn.recv(4096)
            if not chunk:
                return
            buf += chunk
        line, buf = buf.split(b"\r\n", 1)
        text = line.decode("utf-8", "replace").strip()
        if not text:
            continue
        parts = text.split(" ", 2)
        tag = parts[0]
        cmd = parts[1].upper() if len(parts) > 1 else ""
        rest = parts[2] if len(parts) > 2 else ""
        print(f"[mock] {text}", flush=True)

        if cmd == "CAPABILITY":
            conn.sendall(b"* CAPABILITY IMAP4rev1\r\n" + tag.encode() + b" OK CAPABILITY completed\r\n")
        elif cmd == "LOGIN":
            conn.sendall(tag.encode() + b" OK LOGIN completed\r\n")
        elif cmd == "AUTHENTICATE":
            mech = rest.split(" ", 1)[0].strip().upper()
            if mech != "XOAUTH2":
                conn.sendall(tag.encode() + b" NO unsupported mechanism\r\n")
                continue
            # 非初始响应流程：先发空 challenge，再读取客户端 base64 应答
            conn.sendall(b"+\r\n")
            while b"\r\n" not in buf:
                chunk = conn.recv(4096)
                if not chunk:
                    return
                buf += chunk
            auth_line, buf = buf.split(b"\r\n", 1)
            try:
                decoded = base64.b64decode(auth_line.strip()).decode("utf-8", "replace")
            except Exception:  # noqa: BLE001
                decoded = ""
            print(f"[mock] XOAUTH2 token: {decoded[:60]!r}", flush=True)
            if decoded.startswith("user=") and "auth=Bearer " in decoded and decoded.endswith("\x01\x01"):
                conn.sendall(tag.encode() + b" OK AUTHENTICATE completed\r\n")
            else:
                conn.sendall(tag.encode() + b" NO AUTHENTICATE failed\r\n")
        elif cmd in ("SELECT", "EXAMINE"):
            # 每次 SELECT 重新扫描目录：可在服务器运行期间增删文件模拟新到/删除
            msgs = load_messages()
            n = len(msgs)
            nxt = (msgs[-1][0] + 1) if msgs else 1
            resp = (
                f"* {n} EXISTS\r\n"
                f"* 0 RECENT\r\n"
                f"* OK [UIDVALIDITY {UIDVALIDITY}] UIDs valid\r\n"
                f"* OK [UIDNEXT {nxt}] Predicted next UID\r\n"
                f"{tag} OK [READ-WRITE] SELECT completed\r\n"
            )
            conn.sendall(resp.encode())
        elif cmd == "FETCH":
            seq = rest.split(" ", 1)[0]
            items = rest.split(" ", 1)[1] if " " in rest else ""
            indices = parse_seq(seq, len(msgs))
            conn.sendall(fetch_response(tag, msgs, indices, items, by_uid=False))
        elif cmd == "UID":
            sub = rest.split(" ", 1)[0].upper()
            args = rest.split(" ", 1)[1] if " " in rest else ""
            if sub == "SEARCH":
                found = do_search(args, msgs)
                body = ("* SEARCH " + " ".join(str(u) for u in found)).strip() + "\r\n"
                conn.sendall((body + f"{tag} OK SEARCH completed\r\n").encode())
            elif sub == "FETCH":
                set_s, items = (args.split(" ", 1) + [""])[:2] if " " in args else (args, "")
                uids = [m[0] for m in msgs]
                selected = parse_uid_set(set_s.strip(), uids)
                seqs = []
                for u in selected:
                    for i, m in enumerate(msgs):
                        if m[0] == u:
                            seqs.append(i + 1)
                            break
                conn.sendall(fetch_response(tag, msgs, seqs, items, by_uid=True))
            else:
                conn.sendall(tag.encode() + b" OK OK\r\n")
        elif cmd == "NOOP":
            conn.sendall(tag.encode() + b" OK NOOP completed\r\n")
        elif cmd == "LOGOUT":
            conn.sendall(b"* BYE mock logging out\r\n" + tag.encode() + b" OK LOGOUT completed\r\n")
            return
        else:
            conn.sendall(tag.encode() + b" OK OK\r\n")


def main():
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 11430
    print(f"[mock] dir={FIX_DIR} uidvalidity={UIDVALIDITY}", flush=True)
    srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", port))
    srv.listen(5)
    print(f"[mock] listening on 127.0.0.1:{port}", flush=True)
    while True:
        conn, addr = srv.accept()
        print(f"[mock] client {addr}", flush=True)
        try:
            handle(conn, load_messages())
        except Exception as exc:  # noqa: BLE001
            print(f"[mock] error: {exc}", flush=True)
        finally:
            conn.close()


if __name__ == "__main__":
    main()
