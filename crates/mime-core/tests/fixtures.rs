//! S0 回归测试：20 封不同来源/结构的 .eml 样本必须全部可正确读出。
//! 验收对应 §12 S0「能正确读出 20 封不同来源邮件」与 F4「MIME 解析」。

use std::fs;
use std::path::PathBuf;

use mime_core::{parse, Attachment, Message};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/emails")
}

fn load(name: &str) -> Message {
    let raw = fs::read(fixtures_dir().join(name)).unwrap_or_else(|e| panic!("读不到 {name}: {e}"));
    parse(&raw).unwrap_or_else(|e| panic!("解析失败 {name}: {e}"))
}

fn att<'a>(m: &'a Message, filename: &str) -> &'a Attachment {
    m.attachments
        .iter()
        .find(|a| a.filename.as_deref() == Some(filename))
        .unwrap_or_else(|| {
            panic!(
                "找不到附件 {filename}，实际: {:?}",
                m.attachments
                    .iter()
                    .map(|a| a.filename.clone())
                    .collect::<Vec<_>>()
            )
        })
}

fn text(m: &Message) -> &str {
    m.body_text.as_deref().unwrap_or("")
}

#[test]
fn twenty_source_emails_all_parse() {
    let mut files: Vec<_> = fs::read_dir(fixtures_dir())
        .expect("fixtures/emails 不存在")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("eml"))
        .collect();
    files.sort();
    assert_eq!(files.len(), 20, "应恰有 20 封样本");

    for path in &files {
        let raw = fs::read(path).unwrap();
        let m = parse(&raw).unwrap_or_else(|e| panic!("解析失败 {}: {e}", path.display()));
        assert!(m.subject.is_some(), "{} 缺主题", path.display());
        assert!(!m.from.is_empty(), "{} 缺发件人", path.display());
        assert!(m.message_id.is_some(), "{} 缺 Message-ID", path.display());
        assert!(
            m.body_text.is_some() || m.body_html.is_some(),
            "{} 无任何正文",
            path.display()
        );
    }
}

#[test]
fn fixture_contents_match_expectations() {
    // 01 Gmail: multipart/alternative (text + html), UTF-8
    let m = load("01-gmail-plain-utf8.eml");
    assert_eq!(m.subject.as_deref(), Some("Project kickoff notes"));
    assert_eq!(m.from[0].address, "alice.smith@gmail.com");
    assert_eq!(m.from[0].name.as_deref(), Some("Alice Smith"));
    assert!(text(&m).contains("kickoff is scheduled"));
    assert!(m.body_html.is_some());
    assert!(m.attachments.is_empty());

    // 02 Outlook: HTML + QP 中文
    let m = load("02-outlook-qp-html.eml");
    assert_eq!(m.subject.as_deref(), Some("关于下周会议安排"));
    assert_eq!(m.from[0].name.as_deref(), Some("张伟"));
    assert_eq!(m.from[0].address, "zhang.wei@outlook.com");
    assert!(text(&m).contains("下周三上午10点"));
    assert!(m.body_html.is_some());

    // 03 163: GBK + base64
    let m = load("03-163-gbk-base64.eml");
    assert_eq!(m.subject.as_deref(), Some("发票报销流程说明"));
    assert_eq!(m.from[0].name.as_deref(), Some("财务部"));
    assert_eq!(m.from[0].address, "finance@163.com");
    assert!(text(&m).contains("报销系统"));

    // 04 QQ: GBK + base64
    let m = load("04-qq-gbk.eml");
    assert_eq!(m.subject.as_deref(), Some("您的QQ邮箱登录提醒"));
    assert!(text(&m).contains("新设备上登录"));

    // 05 Mailing list: References / In-Reply-To
    let m = load("05-mailing-list-references.eml");
    assert_eq!(m.in_reply_to, vec!["msg-002@lists.example.org"]);
    assert_eq!(
        m.references,
        vec!["msg-001@lists.example.org", "msg-002@lists.example.org"]
    );
    assert!(text(&m).contains("error handling in parse()"));

    // 06 Gmail: PDF 附件
    let m = load("06-gmail-attachment-pdf.eml");
    assert_eq!(m.subject.as_deref(), Some("Invoice #2026-001"));
    assert_eq!(m.attachments.len(), 1);
    let a = att(&m, "invoice-2026-001.pdf");
    assert_eq!(a.content_type, "application/pdf");
    assert!(a.data.starts_with(b"%PDF-1.4"));

    // 07 163: multipart/related 内嵌图 cid
    let m = load("07-163-inline-image.eml");
    assert_eq!(m.subject.as_deref(), Some("图文邮件测试"));
    let a = att(&m, "logo.png");
    assert_eq!(a.content_type, "image/png");
    assert_eq!(a.content_id.as_deref(), Some("img001@163.com"));
    assert!(a.is_inline);
    assert_eq!(&a.data[..4], b"\x89PNG");

    // 08 转发 Fwd
    let m = load("08-forwarded-fwd.eml");
    assert_eq!(m.subject.as_deref(), Some("Fwd: Weekly report"));
    assert!(text(&m).contains("Forwarded message"));
    assert!(text(&m).contains("shipped v1.2"));

    // 09 UTF-8 encoded-words + emoji
    let m = load("09-utf8-encoded-words.eml");
    assert_eq!(m.subject.as_deref(), Some("🎉 发布通知：v2.0 上线"));
    assert_eq!(m.from[0].name.as_deref(), Some("王小明"));
    assert!(text(&m).contains("v2.0 已正式上线"));

    // 10 QP + GBK
    let m = load("10-qp-gbk-chinese.eml");
    assert_eq!(m.subject.as_deref(), Some("报价单"));
    assert_eq!(m.from[0].name.as_deref(), Some("销售部"));
    assert!(text(&m).contains("报价单，请查收"));

    // 11 multipart/mixed: 多附件
    let m = load("11-multipart-mixed-attachments.eml");
    assert_eq!(m.attachments.len(), 2);
    assert_eq!(att(&m, "report.docx").size, 104);
    assert_eq!(att(&m, "chart.png").content_type, "image/png");

    // 12 HTML-only
    let m = load("12-html-only.eml");
    assert_eq!(m.subject.as_deref(), Some("新闻简报 第12期"));
    assert!(m.body_html.is_some());
    assert!(text(&m).contains("本周要闻"));

    // 13 纯文本 + 旧式 Date
    let m = load("13-plain-only-old-date.eml");
    assert_eq!(m.subject.as_deref(), Some("Old newsletter"));
    assert!(m
        .date
        .as_deref()
        .unwrap_or("")
        .starts_with("2024-03-05T09:15:00"));
    assert!(text(&m).contains("old-style plain text"));

    // 14 回复引用
    let m = load("14-reply-quoted.eml");
    assert_eq!(m.subject.as_deref(), Some("Re: Budget review"));
    assert!(text(&m).contains("revise the numbers"));
    assert!(text(&m).contains("> Hi Bob"));

    // 15 Outlook 中文回复
    let m = load("15-outlook-reply-cn.eml");
    assert_eq!(m.subject.as_deref(), Some("回复：合同修改意见"));
    assert!(text(&m).contains("-----原始邮件-----"));

    // 16 base64 + UTF-8
    let m = load("16-base64-utf8.eml");
    assert_eq!(m.subject.as_deref(), Some("会议纪要 2026-12-20"));
    assert!(text(&m).contains("需求范围"));

    // 17 multipart/related: HTML 引用 cid 内嵌图
    let m = load("17-inline-image-html-cid.eml");
    let a = att(&m, "logo.png");
    assert_eq!(a.content_id.as_deref(), Some("logo@example.com"));
    assert!(a.is_inline);

    // 18 GBK 显示名
    let m = load("18-gbk-display-name.eml");
    assert_eq!(m.subject.as_deref(), Some("测试邮件"));
    assert_eq!(m.from[0].name.as_deref(), Some("李伟"));
    assert_eq!(m.from[0].address, "liwei@163.com");
    assert!(text(&m).contains("GBK 显示名称"));

    // 19 日历邀请
    let m = load("19-calendar-invite.eml");
    assert_eq!(m.subject.as_deref(), Some("Invitation: 产品评审会"));
    let a = att(&m, "invite.ics");
    assert_eq!(a.content_type, "text/calendar");

    // 20 较大二进制附件
    let m = load("20-big-attachment.eml");
    let a = att(&m, "data.bin");
    assert_eq!(a.size, 8192);
    assert_eq!(a.data.len(), 8192);
    assert_eq!(&a.data[..256], &(0u8..=255).collect::<Vec<u8>>()[..]);
}
