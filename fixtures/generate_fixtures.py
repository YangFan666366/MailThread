#!/usr/bin/env python3
"""生成 20 封不同来源/结构的 .eml 样本，供 mime-core 回归测试 (S0 验收)。

用法：python fixtures/generate_fixtures.py
输出：fixtures/emails/*.eml
"""
import os
import quopri
from email.message import EmailMessage
from email.mime.multipart import MIMEMultipart
from email.mime.text import MIMEText
from email.mime.image import MIMEImage
from email.header import Header
from email.utils import formataddr, formatdate, make_msgid

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "emails")
os.makedirs(OUT, exist_ok=True)

# 1x1 透明 PNG（合法最小 PNG，用于内嵌图片/附件）
PNG_1X1 = bytes.fromhex(
    "89504e470d0a1a0a0000000d4948445200000001000000010806000000"
    "1f15c4890000000d4944415478da63fcffff3f0300050001a5f6454000"
    "00000049454e44ae426082"
)


def save(name: str, msg) -> None:
    path = os.path.join(OUT, name)
    with open(path, "wb") as f:
        f.write(msg.as_bytes())
    print("wrote", name)


def modern(subject, frm_name, frm_addr, to_addr, date, msgid):
    """构造一个现代 EmailMessage 头部骨架。"""
    m = EmailMessage()
    m["Subject"] = subject
    m["From"] = formataddr((frm_name, frm_addr)) if frm_name else frm_addr
    m["To"] = to_addr
    m["Date"] = date
    m["Message-ID"] = msgid
    return m


def legacy_headers(m, subject, frm_name, frm_addr, to_addr, msgid, charset="gbk"):
    """为 legacy MIME 消息设置 GBK 编码头部。"""
    m["Subject"] = Header(subject, charset)
    m["From"] = formataddr((str(Header(frm_name, charset)), frm_addr))
    m["To"] = to_addr
    m["Date"] = formatdate(localtime=False)
    m["Message-ID"] = msgid


# ---------- 01 Gmail: multipart/alternative, UTF-8, QP ----------
m = modern("Project kickoff notes", "Alice Smith", "alice.smith@gmail.com",
           "bob@example.com", "Mon, 21 Dec 2026 09:30:00 +0000",
           "<CAF1a2b3c4d5@mail.gmail.com>")
m.set_content("Hi Bob,\n\nThe project kickoff is scheduled for Wednesday 10:00.\n"
              "Please bring the design doc.\n\nThanks,\nAlice\n",
              subtype="plain", charset="utf-8", cte="quoted-printable")
m.add_alternative("<html><body><p>Hi Bob,</p><p>The project kickoff is scheduled "
                  "for <b>Wednesday 10:00</b>.</p><p>Thanks,<br>Alice</p></body></html>",
                  subtype="html", charset="utf-8", cte="quoted-printable")
save("01-gmail-plain-utf8.eml", m)

# ---------- 02 Outlook: HTML + QP, 中文 ----------
m = modern("关于下周会议安排", "张伟", "zhang.wei@outlook.com", "li.na@example.com",
           "Mon, 21 Dec 2026 10:05:00 +0800", "<OL20261221a@outlook.com>")
m.set_content("你好，\n\n下周三上午10点安排一次项目会议，请准时参加。\n\n张伟",
              subtype="plain", charset="utf-8", cte="quoted-printable")
m.add_alternative("<html><body><p>你好，</p><p>下周三上午10点安排一次项目会议，请准时参加。</p>"
                  "<p>张伟</p></body></html>",
                  subtype="html", charset="utf-8", cte="quoted-printable")
save("02-outlook-qp-html.eml", m)

# ---------- 03 163: GBK + base64 ----------
m = MIMEMultipart("alternative")
legacy_headers(m, "发票报销流程说明", "财务部", "finance@163.com",
               "staff@example.com", "<163-20261221-01@163.com>", "gbk")
m.attach(MIMEText("请按以下流程提交发票：\n1. 登录报销系统\n2. 上传发票照片\n3. 等待审批\n",
                  "plain", "gbk"))
save("03-163-gbk-base64.eml", m)

# ---------- 04 QQ: GBK + base64 ----------
m = MIMEText("您的QQ邮箱于12月20日在新设备上登录。如非本人操作，请及时修改密码。\n",
             "plain", "gbk")
legacy_headers(m, "您的QQ邮箱登录提醒", "QQ邮箱团队", "10000@qq.com",
               "user@qq.com", "<qq-20261220-01@qq.com>", "gbk")
save("04-qq-gbk.eml", m)

# ---------- 05 Mailing list: References / In-Reply-To ----------
m = modern("[dev-list] Re: Patch review", "Carol Dev", "carol@lists.example.org",
           "dev-list@lists.example.org", "Mon, 21 Dec 2026 11:20:00 +0000",
           "<msg-003@lists.example.org>")
m["In-Reply-To"] = "<msg-002@lists.example.org>"
m["References"] = "<msg-001@lists.example.org> <msg-002@lists.example.org>"
m["List-Id"] = "Dev List <dev-list.lists.example.org>"
m["List-Unsubscribe"] = "<mailto:dev-list-unsubscribe@lists.example.org>"
m.set_content("I reviewed the patch. Looks good to me.\n\n"
              "One concern: error handling in parse().\n\n-- \nCarol\n",
              subtype="plain", charset="utf-8")
save("05-mailing-list-references.eml", m)

# ---------- 06 Gmail: PDF 附件 ----------
m = modern("Invoice #2026-001", "Billing", "billing@vendor.example.com",
           "alice.smith@gmail.com", "Mon, 21 Dec 2026 12:00:00 +0000",
           "<inv-2026-001@gmail.com>")
m.set_content("Please find the invoice attached.\n", subtype="plain")
pdf = (b"%PDF-1.4\n%fake pdf content for test\n1 0 obj\n<< /Type /Catalog >>\nendobj\n"
       b"trailer\n<< /Root 1 0 R >>\n%%EOF\n")
m.add_attachment(pdf, maintype="application", subtype="pdf",
                 filename="invoice-2026-001.pdf")
save("06-gmail-attachment-pdf.eml", m)

# ---------- 07 163: multipart/related 内嵌图 cid ----------
m = MIMEMultipart("related")
legacy_headers(m, "图文邮件测试", "客服中心", "service@163.com",
               "user@example.com", "<163-20261221-07@163.com>", "gbk")
alt = MIMEMultipart("alternative")
alt.attach(MIMEText("请查看邮件中的图片。", "plain", "gbk"))
alt.attach(MIMEText('<html><body><p>请查看邮件中的图片：</p>'
                    '<img src="cid:img001@163.com" width="120"></body></html>',
                    "html", "gbk"))
m.attach(alt)
img = MIMEImage(PNG_1X1, "png")
img.add_header("Content-ID", "<img001@163.com>")
img.add_header("Content-Disposition", "inline", filename="logo.png")
m.attach(img)
save("07-163-inline-image.eml", m)

# ---------- 08 转发 Fwd ----------
m = modern("Fwd: Weekly report", "Alice Smith", "alice.smith@gmail.com",
           "carol@example.com", "Mon, 21 Dec 2026 13:10:00 +0000",
           "<fwd-20261221@gmail.com>")
m.set_content("---------- Forwarded message ---------\n"
              "From: Dave <dave@example.com>\n"
              "Date: Mon, 21 Dec 2026 at 08:00\n"
              "Subject: Weekly report\n\n"
              "This week we shipped v1.2 and fixed 15 bugs.\n\n"
              "Regards,\nDave\n",
              subtype="plain", charset="utf-8")
save("08-forwarded-fwd.eml", m)

# ---------- 09 UTF-8 encoded-words + emoji ----------
m = modern("🎉 发布通知：v2.0 上线", "王小明", "xiaoming@example.com",
           "team@example.com", "Mon, 21 Dec 2026 14:00:00 +0800",
           "<release-20261221@example.com>")
m.set_content("各位好，\n\nv2.0 已正式上线，感谢大家的努力！🎉\n",
              subtype="plain", charset="utf-8")
save("09-utf8-encoded-words.eml", m)

# ---------- 10 QP + GBK ----------
m = MIMEText("", "plain", "us-ascii")
qp = quopri.encodestring("您好，附件是我们最新的报价单，请查收。\n".encode("gbk")).decode("ascii")
m.set_payload(qp)
m["Content-Type"] = 'text/plain; charset="gbk"'
m["Content-Transfer-Encoding"] = "quoted-printable"
legacy_headers(m, "报价单", "销售部", "sales@company.cn", "buyer@example.com",
               "<quote-20261221@company.cn>", "gbk")
save("10-qp-gbk-chinese.eml", m)

# ---------- 11 multipart/mixed: 多附件 (docx + png) ----------
m = modern("月度报告及配图", "孙丽", "sun.li@example.com", "manager@example.com",
           "Mon, 21 Dec 2026 15:00:00 +0800", "<report-202612@example.com>")
m.set_content("请查收本月报告与配图。\n", subtype="plain", charset="utf-8")
docx = b"PK\x03\x04" + b"\x00" * 100
m.add_attachment(docx, maintype="application",
                 subtype="vnd.openxmlformats-officedocument.wordprocessingml.document",
                 filename="report.docx")
m.add_attachment(PNG_1X1, maintype="image", subtype="png", filename="chart.png")
save("11-multipart-mixed-attachments.eml", m)

# ---------- 12 HTML-only ----------
m = modern("新闻简报 第12期", "Newsletter", "news@example.com",
           "subscriber@example.com", "Mon, 21 Dec 2026 16:00:00 +0800",
           "<news-12@example.com>")
m.set_content("<html><body><h1>本周要闻</h1><p>这是纯 HTML 邮件，没有纯文本部分。</p></body></html>",
              subtype="html", charset="utf-8")
save("12-html-only.eml", m)

# ---------- 13 纯文本 + 旧式 Date ----------
m = modern("Old newsletter", "Editor", "editor@old.example.com",
           "reader@example.com", "Tue, 5 Mar 2024 09:15:00 -0500",
           "<old-001@old.example.com>")
m.set_content("This is an old-style plain text newsletter.\n", subtype="plain")
save("13-plain-only-old-date.eml", m)

# ---------- 14 回复引用 ("> " + "On ... wrote:") ----------
m = modern("Re: Budget review", "Bob", "bob@example.com", "alice.smith@gmail.com",
           "Mon, 21 Dec 2026 17:00:00 +0000", "<reply-14@example.com>")
m.set_content("Thanks, noted. I'll revise the numbers by Friday.\n\n"
              "On Mon, 21 Dec 2026 at 09:00, Alice Smith <alice.smith@gmail.com> wrote:\n"
              "> Hi Bob,\n> \n> Please review the budget for Q1.\n> \n> Thanks,\n> Alice\n",
              subtype="plain", charset="utf-8")
save("14-reply-quoted.eml", m)

# ---------- 15 Outlook 中文回复 (-----原始邮件-----) ----------
m = modern("回复：合同修改意见", "李娜", "li.na@example.com",
           "zhang.wei@outlook.com", "Mon, 21 Dec 2026 17:30:00 +0800",
           "<reply-15@outlook.com>")
m.set_content("好的，我这边已按您的要求修改完毕，请查收。\n\n"
              "-----原始邮件-----\n"
              "发件人: 张伟\n发送时间: 2026年12月20日 14:30\n收件人: 李娜\n"
              "主题: 合同修改意见\n\n请修改第三条款的付款日期。\n",
              subtype="plain", charset="utf-8")
save("15-outlook-reply-cn.eml", m)

# ---------- 16 base64 + UTF-8 ----------
m = modern("会议纪要 2026-12-20", "会务组", "meeting@example.com",
           "all@example.com", "Mon, 21 Dec 2026 18:00:00 +0800",
           "<minutes-20261220@example.com>")
m.set_content("会议纪要正文：\n一、确认了需求范围；\n二、排定了开发计划。\n",
              subtype="plain", charset="utf-8", cte="base64")
save("16-base64-utf8.eml", m)

# ---------- 17 multipart/related: HTML 引用 cid 内嵌图 ----------
m = MIMEMultipart("related")
legacy_headers(m, "带内嵌图片的邮件", "设计部", "design@example.com",
               "client@example.com", "<design-20261221@example.com>", "utf-8")
alt = MIMEMultipart("alternative")
alt.attach(MIMEText("请查看设计稿。", "plain", "utf-8"))
alt.attach(MIMEText('<html><body><p>设计稿如下：</p>'
                    '<img src="cid:logo@example.com"></body></html>', "html", "utf-8"))
m.attach(alt)
img = MIMEImage(PNG_1X1, "png")
img.add_header("Content-ID", "<logo@example.com>")
img.add_header("Content-Disposition", "inline", filename="logo.png")
m.attach(img)
save("17-inline-image-html-cid.eml", m)

# ---------- 18 GBK 显示名 ----------
m = MIMEText("这是一封用于测试 GBK 显示名称的邮件。\n", "plain", "gbk")
legacy_headers(m, "测试邮件", "李伟", "liwei@163.com", "test@example.com",
               "<gbk-20261221@163.com>", "gbk")
save("18-gbk-display-name.eml", m)

# ---------- 19 日历邀请 (text/calendar 附件) ----------
m = modern("Invitation: 产品评审会", "Calendar", "calendar@example.com",
           "team@example.com", "Mon, 21 Dec 2026 19:00:00 +0800",
           "<invite-19@example.com>")
m.set_content("您被邀请参加产品评审会。\n", subtype="plain", charset="utf-8")
ics = ("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\n"
       "SUMMARY:产品评审会\r\nDTSTART:20261223T140000Z\r\nDTEND:20261223T150000Z\r\n"
       "END:VEVENT\r\nEND:VCALENDAR\r\n")
m.add_attachment(ics.encode("utf-8"), maintype="text", subtype="calendar",
                 filename="invite.ics")
save("19-calendar-invite.eml", m)

# ---------- 20 较大二进制附件 ----------
m = modern("Large attachment test", "Sender", "sender@example.com",
           "recv@example.com", "Mon, 21 Dec 2026 20:00:00 +0800",
           "<big-20@example.com>")
m.set_content("See attached binary data.\n", subtype="plain")
m.add_attachment(bytes(range(256)) * 32, maintype="application",
                 subtype="octet-stream", filename="data.bin")
save("20-big-attachment.eml", m)

print("Done. Total:", len(os.listdir(OUT)))
