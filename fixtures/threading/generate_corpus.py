#!/usr/bin/env python3
"""生成 threading 归并引擎的回归语料（100 段往来样本，覆盖 §6 全部规则）。

类型分布（共 100 段）：
- refs_chain      30：标准 References 链（2-5 封，含 cc 变化）
- subject_changed 15：回复改主题（References 完整）
- missing_refs    15：缺 References，靠主题+参与者+时间窗兜底
- forwards        10：转发默认独立（merge_forwards 时可并入）
- duplicates       8：跨文件夹重复副本（同 Message-ID）
- out_of_order     7：引用链 + 乱序输入
- orphans         10：孤立单封
- cc_reply_all     5：回复全部引入新参与者

输出: fixtures/threading/corpus.json
"""
import json
import os
import random

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "corpus.json")

rng = random.Random(20261221)

PEOPLE = [
    "alice@example.com", "bob@acme.io", "carol@mail.org", "dave@corp.cn",
    "erin@163.com", "frank@outlook.com", "grace@example.net", "heidi@qq.com",
    "ivan@dev.studio", "judy@lists.example.org",
]

TOPICS_EN = [
    "Quarterly planning", "Budget review", "Release checklist", "Design sync",
    "Vendor contract", "Hiring loop", "Roadmap draft", "Office move",
]
TOPICS_ZH = [
    "项目进度同步", "合同评审意见", "版本发布计划", "预算复核",
    "供应商报价", "周报汇总", "会议室安排",
]

BASE = 1796000000  # 2026-11-30 前后

messages = []


def topic(i: int) -> str:
    if i % 2 == 0:
        return f"{rng.choice(TOPICS_EN)} #{i:03d}"
    return f"{rng.choice(TOPICS_ZH)} #{i:03d}"


def tid(i: int) -> str:
    return f"T{i:03d}"


def add(i, seq, *, subject, frm, to, cc, date, irt, refs, folder="INBOX",
        msg_id=None, expected=None, expected_merged=None):
    m = {
        "message_id": msg_id if msg_id is not None else f"t{i:03d}-m{seq}@threads.example",
        "in_reply_to": list(irt),
        "references": list(refs),
        "subject": subject,
        "from": [frm],
        "to": list(to),
        "cc": list(cc),
        "date": date,
        "folder": folder,
        "expected_thread": expected,
    }
    if expected_merged is not None:
        m["expected_thread_merged"] = expected_merged
    messages.append(m)


def chain_base(i):
    """第 i 段的起始时间与参与者。"""
    t0 = BASE + i * 2 * 86400 + rng.randint(0, 40000)
    parts = rng.sample(PEOPLE, rng.randint(2, 4))
    return t0, parts, topic(i)


# ---------- 1..30 refs_chain ----------
for i in range(1, 31):
    t0, parts, base = chain_base(i)
    n = rng.randint(2, 5)
    ids = []
    t = t0
    for seq in range(1, n + 1):
        frm = parts[(seq - 1) % len(parts)]
        to_pool = [p for p in parts if p != frm] or parts
        to = [rng.choice(to_pool)]
        cc = []
        if rng.random() < 0.3:
            extra = [p for p in parts if p != frm and p not in to]
            if extra:
                cc = [rng.choice(extra)]
        subj = base if seq == 1 else ("Re: " * min(seq - 1, 2)) + base
        t += rng.randint(1800, 12 * 3600)
        add(i, seq, subject=subj, frm=frm, to=to, cc=cc, date=t,
            irt=ids[-1:], refs=ids, expected=tid(i))
        ids.append(f"t{i:03d}-m{seq}@threads.example")

# ---------- 31..45 subject_changed ----------
for i in range(31, 46):
    t0, parts, base = chain_base(i)
    n = rng.randint(3, 4)
    variants = [
        f"Re: {base}（最终版）",
        f"{base} - revised",
        f"Re: {base} v2",
        f"回复：{base}（最终版）",
    ]
    ids = []
    t = t0
    for seq in range(1, n + 1):
        frm = parts[(seq - 1) % len(parts)]
        to_pool = [p for p in parts if p != frm] or parts
        to = [rng.choice(to_pool)]
        if seq == 1:
            subj = base
        else:
            subj = variants[rng.randrange(len(variants))]
        t += rng.randint(1800, 8 * 3600)
        add(i, seq, subject=subj, frm=frm, to=to, cc=[], date=t,
            irt=ids[-1:], refs=ids, expected=tid(i))
        ids.append(f"t{i:03d}-m{seq}@threads.example")

# ---------- 46..60 missing_refs ----------
for i in range(46, 61):
    t0, parts, base = chain_base(i)
    n = rng.randint(2, 4)
    t = t0
    for seq in range(1, n + 1):
        frm = parts[(seq - 1) % len(parts)]
        to_pool = [p for p in parts if p != frm] or parts
        to = [rng.choice(to_pool)]
        if seq == 1:
            subj = base
        else:
            subj = rng.choice([f"Re: {base}", f"RE: {base}", f"回复：{base}"])
        t += rng.randint(1800, 36 * 3600)  # 间隔 0.5h~1.5d，总跨度在时间窗内
        add(i, seq, subject=subj, frm=frm, to=to, cc=[], date=t,
            irt=[], refs=[], expected=tid(i))

# ---------- 61..70 forwards ----------
for i in range(61, 71):
    t0, parts, base = chain_base(i)
    p0 = parts[0]
    p1 = parts[1]
    p2 = parts[2] if len(parts) > 2 else parts[1]
    # 原邮件
    add(i, 1, subject=base, frm=p0, to=[p1], cc=[], date=t0,
        irt=[], refs=[], expected=tid(i))
    # 转发：默认独立成链；merge_forwards 时并入
    fwd_subj = rng.choice([f"Fwd: {base}", f"转发：{base}", f"FW: {base}"])
    add(i, 2, subject=fwd_subj, frm=p0, to=[p2], cc=[], date=t0 + rng.randint(600, 5 * 3600),
        irt=[], refs=[], expected=f"{tid(i)}_fwd", expected_merged=tid(i))

# ---------- 71..78 duplicates ----------
for i in range(71, 79):
    t0, parts, base = chain_base(i)
    n = rng.randint(2, 3)
    ids = []
    t = t0
    msgs_this = []
    for seq in range(1, n + 1):
        frm = parts[(seq - 1) % len(parts)]
        to_pool = [p for p in parts if p != frm] or parts
        to = [rng.choice(to_pool)]
        subj = base if seq == 1 else f"Re: {base}"
        t += rng.randint(1800, 5 * 3600)
        add(i, seq, subject=subj, frm=frm, to=to, cc=[], date=t,
            irt=ids[-1:], refs=ids, expected=tid(i))
        ids.append(f"t{i:03d}-m{seq}@threads.example")
        msgs_this.append(seq)
    # 在其它文件夹放重复副本（同 Message-ID）
    for seq in rng.sample(msgs_this, k=rng.randint(1, min(2, len(msgs_this)))):
        src = [m for m in messages if m["message_id"] == f"t{i:03d}-m{seq}@threads.example"][0]
        dup = dict(src)
        dup["folder"] = rng.choice(["Archive", "Sent", "已发送", "Trash"])
        messages.append(dup)

# ---------- 79..85 out_of_order ----------
for i in range(79, 86):
    t0, parts, base = chain_base(i)
    n = rng.randint(3, 4)
    ids = []
    t = t0
    for seq in range(1, n + 1):
        frm = parts[(seq - 1) % len(parts)]
        to_pool = [p for p in parts if p != frm] or parts
        to = [rng.choice(to_pool)]
        subj = base if seq == 1 else f"Re: {base}"
        t += rng.randint(1800, 6 * 3600)
        add(i, seq, subject=subj, frm=frm, to=to, cc=[], date=t,
            irt=ids[-1:], refs=ids, expected=tid(i))
        ids.append(f"t{i:03d}-m{seq}@threads.example")

# ---------- 86..95 orphans ----------
for i in range(86, 96):
    frm, to = rng.sample(PEOPLE, 2)
    t0 = BASE + i * 3 * 86400 + rng.randint(0, 40000)
    add(i, 1, subject=f"通知 #{i:03d}", frm=frm, to=[to], cc=[],
        date=t0, irt=[], refs=[], expected=tid(i))

# ---------- 96..100 cc_reply_all ----------
for i in range(96, 101):
    t0, parts, base = chain_base(i)
    p0, p1 = parts[0], parts[1]
    newcomer = next(p for p in PEOPLE if p not in (p0, p1))
    ids = []
    # m1: p0 -> p1
    add(i, 1, subject=base, frm=p0, to=[p1], cc=[], date=t0,
        irt=[], refs=[], expected=tid(i))
    ids.append(f"t{i:03d}-m1@threads.example")
    # m2: p1 回复全部（新增 cc newcomer）
    add(i, 2, subject=f"Re: {base}", frm=p1, to=[p0], cc=[newcomer], date=t0 + 3600,
        irt=ids[-1:], refs=ids, expected=tid(i))
    ids.append(f"t{i:03d}-m2@threads.example")
    # m3: newcomer 回复
    add(i, 3, subject=f"Re: {base}", frm=newcomer, to=[p0, p1], cc=[], date=t0 + 7200,
        irt=ids[-1:], refs=ids, expected=tid(i))
    ids.append(f"t{i:03d}-m3@threads.example")
    # m4: p0 再回复全部
    add(i, 4, subject=f"Re: {base}", frm=p0, to=[p1, newcomer], cc=[], date=t0 + 10800,
        irt=ids[-1:], refs=ids, expected=tid(i))

# 打乱输入顺序（模拟真实拉取顺序）
rng.shuffle(messages)

# 期望对话数
labels_default = {m["expected_thread"] for m in messages}
expected_dups = len(messages) - len({m["message_id"] for m in messages if m["message_id"]})

corpus = {
    "description": "threading 归并引擎回归语料：100 段往来（覆盖 §6 全部规则），消息顺序已打乱",
    "thread_count": 100,
    "message_count": len(messages),
    "expected_conversations_default": len(labels_default),
    "expected_conversations_merge_forwards": len(labels_default) - 10,
    "expected_duplicates": expected_dups,
    "messages": messages,
}

with open(OUT, "w", encoding="utf-8") as f:
    json.dump(corpus, f, ensure_ascii=False, indent=1)

print(f"wrote {OUT}")
print(f"messages={len(messages)} labels_default={len(labels_default)} "
      f"dups={expected_dups} labels_merge={len(labels_default) - 10}")
