#!/usr/bin/env python3
"""极简本地 IMAP 服务器（仅用于本地端到端验证）。

支持命令：CAPABILITY / LOGIN / AUTHENTICATE XOAUTH2 / SELECT / EXAMINE /
FETCH / UID FETCH / UID SEARCH / UID STORE / UID COPY / UID MOVE / UID EXPUNGE /
EXPUNGE / LIST / IDLE / NOOP / LOGOUT。

- 每次 SELECT 重新扫描目录（`MOCK_IMAP_DIR` 或 fixtures/emails），可在运行期间增删 .eml
  模拟新到/删除邮件；连接彼此共享服务器状态（标志、移动、IDLE 通知）。
- 文件名以数字开头 → 该数字即 UID；否则按排序依次分配 1..N；文件名含 `seen` → `\\Seen`。
- `UID STORE` / `UID MOVE` 修改内存中的标志与文件夹（MOVE 后从 INBOX 移除并记录日志）。
- `IDLE` 下检测到 INBOX 变化会推送 `* N EXISTS`；客户端发 `DONE` 结束。
- 环境变量 `MOCK_IMAP_UIDVALIDITY` 指定 UIDVALIDITY（默认 1）；`MOCK_IMAP_LOG` 可选输出操作日志。

用法：python tools/mock-imap-server.py [port]   （默认 11430，监听 127.0.0.1）
"""
import base64
import datetime
import email.utils
import os
import re
import socket
import sys
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
FIX_DIR = os.environ.get("MOCK_IMAP_DIR") or os.path.normpath(os.path.join(HERE, "..", "fixtures", "emails"))
UIDVALIDITY = int(os.environ.get("MOCK_IMAP_UIDVALIDITY", "1"))
LOG_PATH = os.environ.get("MOCK_IMAP_LOG", "")

LOCK = threading.Lock()
# 服务器端共享状态：uid -> 标志集合；被移出 INBOX 的 UID；操作记录
FLAG_STATE = {}
MOVED_OUT = set()
OPLOG = []


def record(line: str):
    with LOCK:
        OPLOG.append(line)
        if LOG_PATH:
            try:
                with open(LOG_PATH, "a", encoding="utf-8") as fh:
                    fh.write(line + "\n")
            except OSError:
                pass


def load_messages():
    """返回按 UID 升序的 [{'uid','flags','raw'}, ...]（已应用内存中的标志/移动状态）。"""
    if not os.path.isdir(FIX_DIR):
        return []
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
        if uid in MOVED_OUT:
            continue
        with open(os.path.join(FIX_DIR, f), "rb") as fh:
            raw = fh.read()
        flags = set(FLAG_STATE.get(uid, {"\\Seen"} if "seen" in f.lower() else set()))
        msgs.append({"uid": uid, "flags": flags, "raw": raw})
    msgs.sort(key=lambda x: x["uid"])
    return msgs


def parse_uid_set(seq: str, uids):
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
    try:
        head = header_of(raw).decode("utf-8", "replace")
        for line in re.split(r"\r?\n(?![ \t])", head):
            if line.lower().startswith("date:"):
                val = line.split(":", 1)[1].strip()
                return email.utils.parsedate_to_datetime(val).timestamp()
    except Exception:  # noqa: BLE001
        pass
    return None


def parse_imap_date(s: str):
    months = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"]
    m = re.match(r"^(\d{1,2})-([A-Za-z]{3})-(\d{4})$", s.strip())
    if not m:
        return None
    try:
        return datetime.date(int(m.group(3)), months.index(m.group(2).lower()) + 1, int(m.group(1)))
    except Exception:  # noqa: BLE001
        return None


def do_search(criteria: str, msgs):
    """支持 ALL / SINCE / BEFORE / ON / UID <set>（可与其他条件按空格叠加，宽松兼容）。"""
    crit = criteria.strip()
    tokens = crit.split()
    uids = [m["uid"] for m in msgs]
    out = list(uids)
    i = 0
    while i < len(tokens):
        t = tokens[i].upper()
        if t == "ALL":
            i += 1
            continue
        if t in ("SINCE", "BEFORE", "ON") and i + 1 < len(tokens):
            d = parse_imap_date(tokens[i + 1])
            i += 2
            if d is None:
                continue
            keep = []
            for m in msgs:
                if m["uid"] not in out:
                    continue
                ts = date_ts(m["raw"])
                if ts is None:
                    if t == "BEFORE":
                        keep.append(m["uid"])
                    continue
                md = datetime.datetime.fromtimestamp(ts, datetime.timezone.utc).date()
                ok = (md >= d) if t == "SINCE" else ((md < d) if t == "BEFORE" else (md == d))
                if ok:
                    keep.append(m["uid"])
            out = keep
            continue
        if t == "UID" and i + 1 < len(tokens):
            sel = set(parse_uid_set(tokens[i + 1], uids))
            out = [u for u in out if u in sel]
            i += 2
            continue
        i += 1
    return out


def flags_str(flags) -> str:
    return " ".join(sorted(flags))


def fetch_response(tag: str, msgs, seqs_selected, items: str, by_uid: bool):
    out = bytearray()
    up = items.upper()
    header_only = "HEADER" in up
    flags_only = ("FLAGS" in up) and ("BODY" not in up) and ("RFC822" not in up)
    for seq in seqs_selected:
        m = msgs[seq - 1]
        uid, flags, raw = m["uid"], m["flags"], m["raw"]
        fl = flags_str(flags)
        if flags_only:
            out += f"* {seq} FETCH (UID {uid} FLAGS ({fl}))\r\n".encode()
            continue
        data = header_of(raw) if header_only else raw
        section = "BODY[HEADER]" if header_only else "BODY[]"
        out += (
            f"* {seq} FETCH (UID {uid} FLAGS ({fl}) {section} {{{len(data)}}}\r\n".encode()
            + data
            + b")\r\n"
        )
    out += f"{tag} OK FETCH completed\r\n".encode()
    return bytes(out)


def read_line(conn, buf):
    while b"\r\n" not in buf[0]:
        chunk = conn.recv(4096)
        if not chunk:
            return None
        buf[0] += chunk
    line, buf[0] = buf[0].split(b"\r\n", 1)
    return line.decode("utf-8", "replace").strip()


def handle(conn):
    conn.sendall(b"* OK [CAPABILITY IMAP4rev1 MOVE UIDPLUS IDLE] mock-imap ready\r\n")
    conn.settimeout(None)
    buf = [b""]
    msgs = load_messages()
    while True:
        try:
            text = read_line(conn, buf)
        except OSError:
            return
        if not text:
            return
        parts = text.split(" ", 2)
        tag = parts[0]
        cmd = parts[1].upper() if len(parts) > 1 else ""
        rest = parts[2] if len(parts) > 2 else ""
        print(f"[mock] {text}", flush=True)

        if cmd == "CAPABILITY":
            conn.sendall(
                b"* CAPABILITY IMAP4rev1 MOVE UIDPLUS IDLE\r\n" + tag.encode() + b" OK CAPABILITY completed\r\n"
            )
        elif cmd == "LOGIN":
            conn.sendall(tag.encode() + b" OK LOGIN completed\r\n")
        elif cmd == "AUTHENTICATE":
            mech = rest.split(" ", 1)[0].strip().upper()
            if mech != "XOAUTH2":
                conn.sendall(tag.encode() + b" NO unsupported mechanism\r\n")
                continue
            conn.sendall(b"+\r\n")
            auth_line = read_line(conn, buf)
            if auth_line is None:
                return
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
            with LOCK:
                msgs = load_messages()
            if cmd == "EXAMINE":
                msgs = load_messages()
            n = len(msgs)
            nxt = (msgs[-1]["uid"] + 1) if msgs else 1
            resp = (
                f"* {n} EXISTS\r\n"
                f"* 0 RECENT\r\n"
                f"* OK [UIDVALIDITY {UIDVALIDITY}] UIDs valid\r\n"
                f"* OK [UIDNEXT {nxt}] Predicted next UID\r\n"
                f"{tag} OK [READ-WRITE] SELECT completed\r\n"
            )
            conn.sendall(resp.encode())
        elif cmd == "LIST":
            resp = (
                '* LIST (\\HasNoChildren) "/" "INBOX"\r\n'
                '* LIST (\\HasNoChildren \\Archive) "/" "Archive"\r\n'
                '* LIST (\\HasNoChildren \\Trash) "/" "Trash"\r\n'
                f"{tag} OK LIST completed\r\n"
            )
            conn.sendall(resp.encode())
        elif cmd == "FETCH":
            seq = rest.split(" ", 1)[0]
            items = rest.split(" ", 1)[1] if " " in rest else ""
            with LOCK:
                msgs = load_messages()
            indices = parse_seq(seq, len(msgs))
            conn.sendall(fetch_response(tag, msgs, indices, items, by_uid=False))
        elif cmd == "IDLE":
            conn.sendall(b"+ idling\r\n")
            with LOCK:
                base = [m["uid"] for m in load_messages()]
            sent_change = False
            conn.settimeout(0.35)
            while True:
                # 等待客户端 DONE，同时定期检查 INBOX 是否有变化
                try:
                    chunk = conn.recv(4096)
                    if not chunk:
                        return
                    buf[0] += chunk
                    if b"DONE\r\n" in buf[0] or b"done\r\n" in buf[0].lower():
                        # 消费到 DONE 行为止
                        while b"\r\n" in buf[0]:
                            ln, buf[0] = buf[0].split(b"\r\n", 1)
                            if ln.strip().upper() == b"DONE":
                                break
                        break
                except socket.timeout:
                    with LOCK:
                        cur = [m["uid"] for m in load_messages()]
                    if cur != base:
                        base = cur
                        if not sent_change:
                            sent_change = True
                            conn.sendall(f"* {len(cur)} EXISTS\r\n".encode())
                except OSError:
                    return
            conn.settimeout(None)
            conn.sendall(tag.encode() + b" OK IDLE completed\r\n")
        elif cmd == "UID":
            sub = rest.split(" ", 1)[0].upper()
            args = rest.split(" ", 1)[1] if " " in rest else ""
            if sub == "SEARCH":
                with LOCK:
                    msgs = load_messages()
                found = do_search(args, msgs)
                body = ("* SEARCH " + " ".join(str(u) for u in found)).strip() + "\r\n"
                conn.sendall((body + f"{tag} OK SEARCH completed\r\n").encode())
            elif sub == "FETCH":
                set_s, items = (args.split(" ", 1) + [""])[:2] if " " in args else (args, "")
                with LOCK:
                    msgs = load_messages()
                uids = [m["uid"] for m in msgs]
                selected = parse_uid_set(set_s.strip(), uids)
                seqs = [i + 1 for i, m in enumerate(msgs) if m["uid"] in selected]
                conn.sendall(fetch_response(tag, msgs, seqs, items, by_uid=True))
            elif sub == "STORE":
                set_s, query = args.split(" ", 1) if " " in args else (args, "")
                with LOCK:
                    msgs = load_messages()
                    uids = [m["uid"] for m in msgs]
                    selected = parse_uid_set(set_s.strip(), uids)
                    up = query.upper()
                    add = not up.startswith("-")
                    if ".SILENT" in up:
                        pass
                    flags = re.findall(r"\\([A-Za-z]+)", query)
                    for u in selected:
                        if u in FLAG_STATE:
                            cur = set(FLAG_STATE[u])
                        else:
                            cur = set(next((m["flags"] for m in msgs if m["uid"] == u), set()))
                        for f in flags:
                            name = "\\" + f.capitalize()
                            if f.lower() == "seen":
                                name = "\\Seen"
                            elif f.lower() == "flagged":
                                name = "\\Flagged"
                            elif f.lower() == "deleted":
                                name = "\\Deleted"
                            if add:
                                cur.add(name)
                            else:
                                cur.discard(name)
                        FLAG_STATE[u] = cur
                record(f"STORE {set_s.strip()} {query}")
                conn.sendall(tag.encode() + b" OK STORE completed\r\n")
            elif sub in ("MOVE", "COPY"):
                set_s, target = args.split(" ", 1) if " " in args else (args, "")
                target = target.strip().strip('"')
                with LOCK:
                    msgs = load_messages()
                    uids = [m["uid"] for m in msgs]
                    selected = parse_uid_set(set_s.strip(), uids)
                    if sub == "MOVE" and target.upper() != "INBOX":
                        MOVED_OUT.update(selected)
                record(f"{sub} {set_s.strip()} {target}")
                conn.sendall(tag.encode() + f" OK {sub} completed\r\n".encode())
            elif sub == "EXPUNGE":
                conn.sendall(tag.encode() + b" OK EXPUNGE completed\r\n")
            else:
                conn.sendall(tag.encode() + b" OK OK\r\n")
        elif cmd == "EXPUNGE":
            conn.sendall(tag.encode() + b" OK EXPUNGE completed\r\n")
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
    srv.listen(16)
    print(f"[mock] listening on 127.0.0.1:{port}", flush=True)
    while True:
        conn, addr = srv.accept()
        print(f"[mock] client {addr}", flush=True)

        def run(c=conn):
            try:
                handle(c)
            except Exception as exc:  # noqa: BLE001
                print(f"[mock] error: {exc}", flush=True)
            finally:
                try:
                    c.close()
                except OSError:
                    pass

        threading.Thread(target=run, daemon=True).start()


if __name__ == "__main__":
    main()
