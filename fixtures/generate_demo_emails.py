#!/usr/bin/env python3
"""生成 S1 演示用邮件（多封往来的对话，供对话视图演示）。

输出: fixtures/demo-emails/*.eml
演示账号 alice@example.com（这些邮件里 alice 发的即"我方"）。
"""
import os
from email.message import EmailMessage
from email.utils import formataddr

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "demo-emails")
os.makedirs(OUT, exist_ok=True)

PNG_BYTES = bytes.fromhex(
    "89504e470d0a1a0a0000000d4948445200000001000000010806000000"
    "1f15c4890000000d4944415478da63fcffff3f0300050001a5f6454000"
    "00000049454e44ae426082"
)


def save(name, msg):
    with open(os.path.join(OUT, name), "wb") as f:
        f.write(msg.as_bytes())


def base(subject, frm_name, frm_addr, to_addrs, date, msgid, **headers):
    m = EmailMessage()
    m["Subject"] = subject
    m["From"] = formataddr((frm_name, frm_addr))
    m["To"] = ", ".join(formataddr(a) for a in to_addrs)
    m["Date"] = date
    m["Message-ID"] = msgid
    for k, v in headers.items():
        m[k.replace("_", "-")] = v
    return m


# ============ Thread 1: Q1 预算复核（6 封往来） ============

m1 = base("Q1 Budget review", "Bob Lin", "bob@acme.io",
          [("Alice", "alice@example.com")],
          "Mon, 21 Dec 2026 09:00:00 +0800", "<demo-budget-1@acme.io>")
m1.set_content(
    "Hi Alice,\n\nPlease review the Q1 budget draft before Friday.\n"
    "The marketing number looks a bit high to me.\n\nThanks,\nBob\n\n-- \nBob Lin\nAcme Finance\n+86 21 5555 0101\n",
    subtype="plain", charset="utf-8")
save("t1-01-bob.eml", m1)

m2 = base("Re: Q1 Budget review", "Alice", "alice@example.com",
          [("Bob Lin", "bob@acme.io")],
          "Mon, 21 Dec 2026 11:00:00 +0800", "<demo-budget-2@example.com>",
          In_Reply_To="<demo-budget-1@acme.io>",
          References="<demo-budget-1@acme.io>")
m2.set_content(
    "Hi Bob,\n\nI've checked the marketing numbers — they look fine. "
    "The travel budget needs trimming though.\n\n"
    "On Mon, 21 Dec 2026 at 09:00, Bob Lin <bob@acme.io> wrote:\n"
    "> Hi Alice,\n>\n> Please review the Q1 budget draft before Friday.\n"
    "> The marketing number looks a bit high to me.\n>\n> Thanks,\n> Bob\n\n"
    "-- \nAlice Wang\nProduct Team\n",
    subtype="plain", charset="utf-8")
save("t1-02-alice.eml", m2)

m3 = base("Re: Q1 Budget review", "Carol", "carol@mail.org",
          [("Alice", "alice@example.com"), ("Bob Lin", "bob@acme.io")],
          "Mon, 21 Dec 2026 14:30:00 +0800", "<demo-budget-3@mail.org>",
          In_Reply_To="<demo-budget-2@example.com>",
          References="<demo-budget-1@acme.io> <demo-budget-2@example.com>")
m3.set_content(
    "Adding finance perspective: travel can drop by 15% without hurting the plan.\n\n"
    "> I've checked the marketing numbers — they look fine. The travel budget needs trimming though.\n\n"
    "-- \nCarol Zhou\nFinance BP\n",
    subtype="plain", charset="utf-8")
save("t1-03-carol.eml", m3)

m4 = base("Re: Q1 Budget review", "Bob Lin", "bob@acme.io",
          [("Alice", "alice@example.com"), ("Carol", "carol@mail.org")],
          "Tue, 22 Dec 2026 09:10:00 +0800", "<demo-budget-4@acme.io>",
          In_Reply_To="<demo-budget-3@mail.org>",
          References="<demo-budget-1@acme.io> <demo-budget-2@example.com> <demo-budget-3@mail.org>")
m4.set_content(
    "Agreed. I'll update the sheet and send the revised version today.\n\n"
    "-----原始邮件-----\n"
    "发件人: Carol\n发送时间: 2026年12月21日 14:30\n收件人: Alice; Bob Lin\n"
    "主题: Re: Q1 Budget review\n\n"
    "Adding finance perspective: travel can drop by 15% without hurting the plan.\n",
    subtype="plain", charset="utf-8")
m4.add_attachment(b"%PDF-1.4\n% demo budget draft\n%%EOF\n",
                  maintype="application", subtype="pdf", filename="budget-draft-v2.pdf")
save("t1-04-bob.eml", m4)

m5 = base("Re: Q1 Budget review", "Alice", "alice@example.com",
          [("Bob Lin", "bob@acme.io"), ("Carol", "carol@mail.org")],
          "Tue, 22 Dec 2026 10:00:00 +0800", "<demo-budget-5@example.com>",
          In_Reply_To="<demo-budget-4@acme.io>",
          References="<demo-budget-1@acme.io> <demo-budget-2@example.com> <demo-budget-3@mail.org> <demo-budget-4@acme.io>")
m5.set_content(
    "Looks good to me. Let's confirm after Bob sends the revised sheet.\n\n"
    "On Tue, 22 Dec 2026 at 09:10, Bob Lin <bob@acme.io> wrote:\n"
    "> Agreed. I'll update the sheet and send the revised version today.\n\n"
    "-- \nAlice Wang\nProduct Team\n",
    subtype="plain", charset="utf-8")
save("t1-05-alice.eml", m5)

m6 = base("Re: Q1 Budget review", "Bob Lin", "bob@acme.io",
          [("Alice", "alice@example.com")],
          "Tue, 22 Dec 2026 10:30:00 +0800", "<demo-budget-6@acme.io>",
          In_Reply_To="<demo-budget-5@example.com>",
          References="<demo-budget-1@acme.io> <demo-budget-2@example.com> <demo-budget-3@mail.org> <demo-budget-4@acme.io> <demo-budget-5@example.com>")
m6.set_content(
    "Revised budget attached — please confirm and I'll lock it in.\n\n"
    "> Looks good to me.\n\n-- \nBob Lin\n",
    subtype="plain", charset="utf-8")
m6.add_attachment(b"PK\x03\x04" + b"\x12" * 64, maintype="application",
                  subtype="vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                  filename="budget-final.xlsx")
save("t1-06-bob.eml", m6)

# ============ Thread 2: Project kickoff（3 封往来） ============

k1 = base("Project kickoff", "Dave", "dave@corp.cn",
          [("Alice", "alice@example.com")],
          "Mon, 21 Dec 2026 15:00:00 +0800", "<demo-kickoff-1@corp.cn>")
k1.set_content(
    "Hi Alice,\n\nKickoff is set for Wednesday 10:00 in Room 3. "
    "Could you bring the product roadmap?\n\nBest,\nDave\n",
    subtype="plain", charset="utf-8")
save("t2-01-dave.eml", k1)

k2 = base("Re: Project kickoff", "Alice", "alice@example.com",
          [("Dave", "dave@corp.cn")],
          "Mon, 21 Dec 2026 16:20:00 +0800", "<demo-kickoff-2@example.com>",
          In_Reply_To="<demo-kickoff-1@corp.cn>",
          References="<demo-kickoff-1@corp.cn>")
k2.set_content(
    "Sure, I'll bring it. See you Wednesday.\n\n"
    "On Mon, 21 Dec 2026 at 15:00, Dave <dave@corp.cn> wrote:\n"
    "> Hi Alice,\n>\n> Kickoff is set for Wednesday 10:00 in Room 3.\n"
    "> Could you bring the product roadmap?\n>\n> Best,\n> Dave\n",
    subtype="plain", charset="utf-8")
save("t2-02-alice.eml", k2)

k3 = base("Re: Project kickoff", "Dave", "dave@corp.cn",
          [("Alice", "alice@example.com")],
          "Tue, 22 Dec 2026 08:45:00 +0800", "<demo-kickoff-3@corp.cn>",
          In_Reply_To="<demo-kickoff-2@example.com>",
          References="<demo-kickoff-1@corp.cn> <demo-kickoff-2@example.com>")
k3.set_content(
    "Great, thanks! Agenda attached.\n\n"
    "> Sure, I'll bring it. See you Wednesday.\n\n"
    "-- \nDave Chen\nCorp Ops\n",
    subtype="plain", charset="utf-8")
k3.add_attachment(b"%PDF-1.4\n% demo agenda\n%%EOF\n", maintype="application",
                  subtype="pdf", filename="kickoff-agenda.pdf")
save("t2-03-dave.eml", k3)

# ============ Thread 3: 发票（单封，带附件） ============

inv = base("Invoice #2026-001", "Billing", "billing@vendor.example.com",
           [("Alice", "alice@example.com")],
           "Mon, 21 Dec 2026 12:00:00 +0800", "<demo-invoice-1@vendor.example.com>")
inv.set_content(
    "Dear Alice,\n\nPlease find invoice #2026-001 attached.\n\nRegards,\nVendor Billing\n",
    subtype="plain", charset="utf-8")
inv.add_attachment(b"%PDF-1.4\n% demo invoice\n%%EOF\n", maintype="application",
                   subtype="pdf", filename="invoice-2026-001.pdf")
save("t3-01-invoice.eml", inv)

# ============ Thread 4: HTML 邮件（单封） ============

nl = base("新闻简报 第12期", "Newsletter", "news@example.com",
          [("Alice", "alice@example.com")],
          "Mon, 21 Dec 2026 16:00:00 +0800", "<demo-news-12@example.com>")
nl.set_content("<html><body><h1>本周要闻</h1><p>这是纯 HTML 邮件，没有纯文本部分。</p></body></html>",
               subtype="html", charset="utf-8")
save("t4-01-news.eml", nl)

print("demo emails written to", OUT, "total:", len(os.listdir(OUT)))
