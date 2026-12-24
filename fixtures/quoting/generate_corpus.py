#!/usr/bin/env python3
"""生成 quoting 回归语料（§7 引用剥离打磨）。

输出 fixtures/quoting/corpus.json：
每个用例 {id, category, body, expected_new, expected_has_quoted}。
- expected_new 为期望的「本次新增内容」；
- 测试同时校验：原文每个非空行都保留在 new_content + quoted_content 中（不丢内容）。
"""
import json
import os

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "corpus.json")
cases = []


def add(cid, category, body, expected_new, has_quoted=True):
    cases.append({
        "id": cid,
        "category": category,
        "body": body,
        "expected_new": expected_new,
        "expected_has_quoted": has_quoted,
    })


# 1) > 引用（多级 / 中英文 / 全角）
add("gt-01", "gt-quote",
    "Thanks, see you tomorrow.\n\n> Hi Alice,\n> Can we move the meeting to 10?\n> Thanks",
    "Thanks, see you tomorrow.")
add("gt-02", "gt-quote",
    "收到，明天见。\n\n>> 上一轮引用\n> 这一轮引用\n> 继续",
    "收到，明天见。")
add("gt-03", "gt-quote",
    "LGTM.\n> old\n\nI will merge it today.",
    "LGTM.\n\nI will merge it today.")
add("gt-04", "gt-quote",
    "Acknowledged.\n\n＞ 全角引用行\n＞ 第二行",
    "Acknowledged.")

# 2) 英文 On ... wrote:
add("on-01", "on-wrote-en",
    "Agreed.\n\nOn Mon, 21 Dec 2026 at 09:00, Alice <a@x> wrote:\n> old text\n> more",
    "Agreed.")
add("on-02", "on-wrote-en",
    "Will do.\n\nOn Dec 20, 2026, at 14:30, Bob Lin <bob@acme.io> wrote:\n\n> please check\n> the numbers",
    "Will do.")
add("on-03", "on-wrote-en",
    "Sure.\n\nOn Mon, 21 Dec 2026 at 09:00,\nAlice <a@x> wrote:\n> old text",
    "Sure.")
add("on-04", "on-wrote-en",
    "Sounds good.\n\nOn Tue, 22 Dec 2026, Carol <carol@mail.org>\nwrote:\n> long body\n> line two\n> line three",
    "Sounds good.")

# 3) 中文 在 ... 写道：
add("zai-01", "zai-wrote-zh",
    "好的，收到。\n\n在 2026年12月20日 14:30，张伟 <z@x> 写道：\n> 请修改合同",
    "好的，收到。")
add("zai-02", "zai-wrote-zh",
    "已处理。\n\n在 2026年12月20日 14:30，张伟\n<z@x> 写道：\n> 请修改合同",
    "已处理。")
add("zai-03", "zai-wrote-zh",
    "没问题。\n\n在 2026年12月21日 09:15，\"李四\" <li@example.cn> 写道:\n> 报价单见附件",
    "没问题。")

# 4) 中文原始邮件分隔条
add("orig-zh-01", "separator-zh",
    "已修改。\n\n-----原始邮件-----\n发件人: 张伟\n\n请修改第三条款。",
    "已修改。")
add("orig-zh-02", "separator-zh",
    "收到。\n\n------------------ 原始邮件 ------------------\n发件人: A\n\n正文",
    "收到。")
add("orig-zh-03", "separator-zh",
    "好的。\n\n----- 转发邮件 -----\n发件人：王五\n日期：2026年12月20日\n主题：报价\n\n请报价。",
    "好的。")
add("orig-zh-04", "separator-zh",
    "看到了。\n\n-----邮件原件-----\n发件人: 张三\n\n内容",
    "看到了。")

# 5) 英文原始邮件 / 转发分隔条
add("orig-en-01", "separator-en",
    "See below.\n\n-----Original Message-----\nFrom: Bob <bob@acme.io>\nSent: Monday, December 21, 2026 9:00 AM\nTo: Alice <alice@example.com>\nSubject: Budget\n\nOriginal body.",
    "See below.")
add("orig-en-02", "separator-en",
    "FYI.\n\n---------- Forwarded message ---------\nFrom: Bob <bob@acme.io>\nDate: Mon, Dec 21, 2026\nSubject: Invoice\nTo: Carol <carol@mail.org>\n\nPlease pay.",
    "FYI.")
add("orig-en-03", "separator-en",
    "Noted.\n\n-----Original Message-----\nFrom: Bob\n\nThanks.",
    "Noted.")

# 6) Outlook 头块（无分隔条，直接 From:/Sent:/To:/Subject:）
add("hdr-en-01", "outlook-header",
    "Sounds good, let's ship it.\n\nFrom: Bob Lin <bob@acme.io>\nSent: Monday, 21 December 2026 09:00\nTo: Alice <alice@example.com>\nSubject: Q1 budget\n\nOriginal body here.",
    "Sounds good, let's ship it.")
add("hdr-en-02", "outlook-header",
    "Approved.\n\nFrom: Carol <carol@mail.org>\nDate: Tue, 22 Dec 2026 10:00:00 +0800\nTo: Bob <bob@acme.io>; Alice <alice@example.com>\nCc: Dave <dave@acme.io>\nSubject: Re: Invoice\n\nPlease pay by Friday.",
    "Approved.")
add("hdr-zh-01", "outlook-header",
    "收到，周五前给反馈。\n\n发件人：王五 <wang@example.cn>\n发送时间：2026年12月20日 10:00\n收件人：张三\n主题：报价单\n\n附件已发。",
    "收到，周五前给反馈。")
add("hdr-zh-02", "outlook-header",
    "已阅。\n\n发件人: 李四 <li@example.cn>\n时间: 2026年12月21日 8:30\n收件人: 张三\n抄送: 王五\n主题: 周报\n\n本周进展如下。",
    "已阅。")
add("hdr-zh-03", "outlook-header",
    "好。\n\n寄件者: 陳大文 <chan@example.hk>\n日期: 2026年12月21日\n收件者: 李小明\n主旨: 會議\n\n請準時出席。",
    "好。")

# 7) 签名 -- 
add("sig-01", "signature",
    "好的，明天见。\n\n-- \n张三\n某某公司市场部\n电话：13800000000",
    "好的，明天见。")
add("sig-02", "signature",
    "Sure, attaching the draft.\n\n--\nBob Lin\nAcme Finance\n+86 21 5555 0101",
    "Sure, attaching the draft.")
add("sig-03", "signature",
    "收到。\n\n-- \n李四\n销售部",
    "收到。")

# 8) 移动端签名
add("mob-en-01", "mobile-signature",
    "Sounds good, let's ship it.\n\nSent from my iPhone",
    "Sounds good, let's ship it.")
add("mob-en-02", "mobile-signature",
    "Will review tonight.\n\nSent from my iPad",
    "Will review tonight.")
add("mob-en-03", "mobile-signature",
    "OK.\n\nGet Outlook for Android\n\nFrom: Bob <bob@acme.io>\nSent: Mon, 21 Dec 2026 09:00\nTo: Alice <alice@example.com>\nSubject: Hi\n\nBody",
    "OK.")
add("mob-zh-01", "mobile-signature",
    "收到，周五前给反馈。\n\n发自我的华为手机",
    "收到，周五前给反馈。")
add("mob-zh-02", "mobile-signature",
    "好的。\n\n发自我的iPhone",
    "好的。")
add("mob-zh-03", "mobile-signature",
    "马上处理。\n\n发自我的小米手机\n\n发件人：王五 <wang@example.cn>\n发送时间：2026年12月20日 10:00\n收件人：张三\n主题：报价单\n\n附件已发。",
    "马上处理。")

# 9) 免责声明（中英文）
add("disc-zh-01", "disclaimer",
    "请查收附件。\n\n免责声明：本邮件所载信息仅供收件人使用，未经许可不得转发。\n如有疑问请联系发件人。",
    "请查收附件。")
add("disc-zh-02", "disclaimer",
    "报价单见附件，请确认。\n\n重要提示：本邮件及附件包含机密信息，如非收件人误收，请通知发件人并删除。",
    "报价单见附件，请确认。")
add("disc-zh-03", "disclaimer",
    "已发送。\n\n保密声明\n本邮件仅供指定收件人阅读，不得复制或传播。",
    "已发送。")
add("disc-en-01", "disclaimer",
    "Please review the attached invoice.\n\nCONFIDENTIALITY NOTICE: This email and any attachments are confidential.",
    "Please review the attached invoice.")
add("disc-en-02", "disclaimer",
    "See attached.\n\nThis message and any attachments are confidential and intended solely for the addressee.\nIf you received this in error, please notify the sender.",
    "See attached.")
add("disc-en-03", "disclaimer",
    "Thanks!\n\nPlease consider the environment before printing this email.",
    "Thanks!")

# 10) 组合场景（正文 + 签名 + 引用 + 免责声明）
add("combo-01", "combined",
    "好的，按这个方案推进。\n\n-- \n李四\n销售部\n\n-----原始邮件-----\n发件人: 张三\n发送时间: 2026年12月20日 10:00\n收件人: 李四\n主题: 方案\n\n请确认方案。",
    "好的，按这个方案推进。")
add("combo-02", "combined",
    "Thanks, approved.\n\nSent from my iPhone\n\nOn 21 Dec 2026, at 09:00, Bob Lin <bob@acme.io> wrote:\n> Hi Alice,\n> Please approve the budget.\n> -- Bob Lin\n> Acme Finance",
    "Thanks, approved.")
add("combo-03", "combined",
    "收到，我明天上午回复你。\n\n免责声明：本邮件内容仅供收件人参考。\n\n在 2026年12月20日 18:00，王五 <wang@example.cn> 写道：\n> 明天能确认吗？\n> -----原始邮件-----\n> 发件人: 张三\n> 正文",
    "收到，我明天上午回复你。")
add("combo-04", "combined",
    "Please find the revised numbers below.\n\nFrom: Carol <carol@mail.org>\nSent: Tue, 22 Dec 2026 10:00\nTo: Bob <bob@acme.io>\nSubject: Re: Q1\n\n> old quote line\n\nRegards,\nCarol",
    "Please find the revised numbers below.")
add("combo-05", "combined",
    "已更新，请查收。\n\n-- \n张三\n\n在 2026年12月20日 14:30，李四 <li@example.cn> 写道：\n> 请补充预算表\n> 谢谢",
    "已更新，请查收。")
add("combo-06", "combined",
    "Done.\n\nBest regards,\nBob",
    "Done.\n\nBest regards,\nBob",
    has_quoted=False)

# 11) 无引用（不得误删正文）
add("plain-01", "no-quote",
    "Just a simple message.\nNo quotes here.",
    "Just a simple message.\nNo quotes here.", has_quoted=False)
add("plain-02", "no-quote",
    "Hi Alice,\n\nCould you review the contract by Friday?\n\nThanks,\nBob",
    "Hi Alice,\n\nCould you review the contract by Friday?\n\nThanks,\nBob", has_quoted=False)
add("plain-03", "no-quote",
    "第一段。\n\n第二段。\n\n第三段。",
    "第一段。\n\n第二段。\n\n第三段。", has_quoted=False)
add("plain-04", "no-quote",
    "We discussed the > symbol in class today.\nThat is all.",
    "We discussed the > symbol in class today.\nThat is all.", has_quoted=False)
add("plain-05", "no-quote",
    "The price is 100 -- 200 dollars.\nLet me know.",
    "The price is 100 -- 200 dollars.\nLet me know.", has_quoted=False)
add("plain-06", "no-quote",
    "From: the beginning to the end, we worked hard.\nNo header here.",
    "From: the beginning to the end, we worked hard.\nNo header here.", has_quoted=False)

# 12) 仅引用（新增为空）
add("only-01", "edge",
    "> 全部都是引用\n> 没有新增内容",
    "")
add("only-02", "edge",
    "-----原始邮件-----\n发件人: 张三\n\n正文",
    "")
add("empty-01", "edge", "", "", has_quoted=False)

# 13) 真实感较强的混合（Gmail / Outlook / 163 / QQ 常见形态）
add("real-gmail-01", "realistic",
    "Hi Bob,\n\nAll three numbers look right to me. Let's lock them in.\n\nBest,\nAlice\n\nOn Mon, Dec 21, 2026 at 9:00 AM Bob Lin <bob.lin@acme.io> wrote:\n> Hi Alice,\n>\n> Here are the revised numbers:\n> Marketing 12k\n> R&D 45k\n>\n> On Fri, Dec 18, 2026 at 4:12 PM Alice <alice@example.com> wrote:\n>> Can you re-check the marketing line?\n>> Thanks",
    "Hi Bob,\n\nAll three numbers look right to me. Let's lock them in.\n\nBest,\nAlice")
add("real-outlook-01", "realistic",
    "Thanks, I will take a look this afternoon.\n\nRegards,\nAlice\n\nFrom: Bob Lin <bob.lin@acme.io>\nSent: Monday, December 21, 2026 9:00 AM\nTo: Alice <alice@example.com>\nCc: Carol <carol@mail.org>\nSubject: RE: Q1 Budget review\n\nHi Alice,\n\nPlease review the attached draft.\n\n-----Original Message-----\nFrom: Alice <alice@example.com>\nSent: Friday, December 18, 2026 4:12 PM\nTo: Bob Lin <bob.lin@acme.io>\nSubject: Q1 Budget review\n\nCan you send the draft?",
    "Thanks, I will take a look this afternoon.\n\nRegards,\nAlice")
add("real-163-01", "realistic",
    "好的，我看一下。\n\n发自我的iPhone\n\n------------------ 原始邮件 ------------------\n发件人: \"王五\" <wangwu@163.com>;\n发送时间: 2026年12月21日(星期一) 上午9:30\n收件人: \"张三\" <zhangsan@163.com>;\n主题: 回复：合同修订\n\n附件是修订后的合同，请确认。\n\n-----原始邮件-----\n发件人: 张三\n发送时间: 2026年12月20日 18:00\n主题: 合同修订\n\n请帮忙修改第三条。",
    "好的，我看一下。")
add("real-qq-01", "realistic",
    "没问题，明天发你。\n\n------------------ 原始邮件 ------------------\n发件人: \"李四\" <lisi@qq.com>;\n发送时间: 2026年12月21日 10:20\n收件人: \"张三\" <zhangsan@qq.com>;\n主题: 报价单确认\n\n报价单什么时候能给？",
    "没问题，明天发你。")
add("real-qq-02", "realistic",
    "收到，谢谢！\n\n在 2026年12月21日 10:20，李四 <lisi@qq.com> 写道：\n> 报价单已发，请查收。\n>\n> --\n> 李四\n> 销售部",
    "收到，谢谢！")
add("real-mixed-01", "realistic",
    "I agree with the plan.\n\n-- \nAlice Chen\nProduct Manager\nEmail: alice@example.com\n\nOn Tue, 22 Dec 2026 at 10:00, Bob Lin <bob@acme.io> wrote:\n> Should we proceed?\n> -- \n> Bob Lin",
    "I agree with the plan.")
add("real-mixed-02", "realistic",
    "确认无误，可以付款。\n\n--\n财务部 王芳\n电话：021-55550101\n\n发件人：李四 <lisi@example.cn>\n发送时间：2026年12月21日 11:00\n收件人：王芳\n主题：付款申请\n\n请审批这笔款项。",
    "确认无误，可以付款。")
add("real-mixed-03", "realistic",
    "Please see my comments inline.\n\n> Should we use option A?\n\nYes, option A is cheaper.\n\n> What about the timeline?\n\nTwo weeks.\n\nSent from my iPhone",
    "Please see my comments inline.\n\nYes, option A is cheaper.\n\nTwo weeks.")

# 校验：非空行守恒
for c in cases:
    non_empty = [l for l in c["body"].splitlines() if l.strip()]
    if c["expected_new"]:
        new_lines = [l for l in c["expected_new"].splitlines() if l.strip()]
        # 期望的新增内容非空行必须是原文行的子集（顺序敏感检查由 Rust 测试覆盖）
        for l in new_lines:
            assert l in non_empty, (c["id"], l)

os.makedirs(HERE, exist_ok=True)
with open(OUT, "w", encoding="utf-8") as f:
    json.dump({"version": 1, "cases": cases}, f, ensure_ascii=False, indent=1)

from collections import Counter
print("wrote", OUT, "cases:", len(cases))
print("by category:", dict(Counter(c["category"] for c in cases)))
