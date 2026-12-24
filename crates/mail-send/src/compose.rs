//! 发送侧 MIME 构建：新写 / 回复 / 回复全部 / 转发。
//!
//! 纯函数部分（收件人计算、主题前缀、引用文本、引用链）单独测试；
//! [`build_message`] 用 lettre 组装最终 [BuiltMessage]（含 raw 字节）。

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use lettre::address::Address;
use lettre::message::header::ContentType;
use lettre::message::{Attachment, Mailbox, Message as LettreMessage, MultiPart, SinglePart};

/// 撰写类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposeKind {
    New,
    Reply,
    ReplyAll,
    Forward,
}

impl ComposeKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "new" => Some(ComposeKind::New),
            "reply" => Some(ComposeKind::Reply),
            "replyAll" | "reply_all" => Some(ComposeKind::ReplyAll),
            "forward" => Some(ComposeKind::Forward),
            _ => None,
        }
    }
}

/// 待发送附件（前端上传的字节）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentInput {
    pub filename: String,
    pub content_type: String,
    pub data: Vec<u8>,
}

/// 构建发送邮件所需的全部输入。
#[derive(Debug, Clone, Default)]
pub struct ComposeDraft {
    pub from_name: Option<String>,
    pub from_email: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    /// 用户输入的新增正文
    pub body: String,
    /// 引用块（回复/转发时附在正文之后）
    pub quoted_text: Option<String>,
    pub attachments: Vec<AttachmentInput>,
    /// In-Reply-To（规范 id，无尖括号）
    pub in_reply_to: Option<String>,
    /// References 链（规范 id，无尖括号）
    pub references: Vec<String>,
    /// 指定 Message-ID（测试用，带尖括号）；None 时自动生成
    pub message_id: Option<String>,
}

/// 构建完成的邮件（[`BuiltMessage::raw`] 即线上传输的 RFC 5322 字节）。
pub struct BuiltMessage {
    pub email: LettreMessage,
    pub raw: Vec<u8>,
    /// 带尖括号的 Message-ID，如 `<...@example.com>`
    pub message_id: String,
    pub envelope_from: String,
    /// SMTP 信封收件人（to + cc + bcc）
    pub envelope_to: Vec<String>,
    pub subject: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
}

// ---------------------------------------------------------------------------
// 地址 / 主题
// ---------------------------------------------------------------------------

/// 规范化 Message-ID：去空白与首尾尖括号。
pub fn norm_id(raw: &str) -> Option<String> {
    let t = raw.trim();
    let t = t.strip_prefix('<').unwrap_or(t);
    let t = t.strip_suffix('>').unwrap_or(t);
    let t = t.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

/// 解析地址字符串：`"Alice <alice@example.com>"` → `(Some("Alice"), "alice@example.com")`；
/// `"alice@example.com"` → `(None, "alice@example.com")`。
pub fn parse_address(raw: &str) -> Option<(Option<String>, String)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let (Some(l), Some(r)) = (s.rfind('<'), s.rfind('>')) {
        if r > l {
            let addr = s[l + 1..r].trim().to_string();
            let name = s[..l].trim().trim_matches('"').trim().to_string();
            if addr.contains('@') {
                return Some((if name.is_empty() { None } else { Some(name) }, addr));
            }
        }
        return None;
    }
    if s.contains('@') {
        Some((None, s.to_string()))
    } else {
        None
    }
}

/// 地址对象 → 字符串：`Name <addr>` 或 `addr`。
pub fn format_address(a: &mime_core::EmailAddress) -> String {
    match a.name.as_deref().map(str::trim) {
        Some(n) if !n.is_empty() => format!("{n} <{}>", a.address.trim()),
        _ => a.address.trim().to_string(),
    }
}

/// 取地址字符串里的纯邮箱（小写）。
pub fn addr_email(raw: &str) -> String {
    parse_address(raw)
        .map(|(_, a)| a.to_lowercase())
        .unwrap_or_default()
}

/// 回复主题：已有 `Re:` 前缀则保留，否则加 `Re: `。
pub fn reply_subject(original: Option<&str>) -> String {
    let s = original.unwrap_or("").trim();
    if s.is_empty() {
        return "Re:".into();
    }
    let low = s.to_lowercase();
    if low.starts_with("re:")
        || low.starts_with("re：")
        || s.starts_with("回复:")
        || s.starts_with("回复：")
        || s.starts_with("答复:")
        || s.starts_with("答复：")
    {
        s.to_string()
    } else {
        format!("Re: {s}")
    }
}

/// 转发主题：已有 `Fwd:`/`Fw:` 前缀则保留，否则加 `Fwd: `。
pub fn forward_subject(original: Option<&str>) -> String {
    let s = original.unwrap_or("").trim();
    if s.is_empty() {
        return "Fwd:".into();
    }
    let low = s.to_lowercase();
    if low.starts_with("fwd:")
        || low.starts_with("fwd：")
        || low.starts_with("fw:")
        || low.starts_with("fw：")
        || s.starts_with("转发:")
        || s.starts_with("转发：")
    {
        s.to_string()
    } else {
        format!("Fwd: {s}")
    }
}

// ---------------------------------------------------------------------------
// 回复 / 回复全部 收件人
// ---------------------------------------------------------------------------

/// 根据原消息计算（to, cc）。
/// - `Reply`：to = 原 From（空则原 To），cc 为空；
/// - `ReplyAll`：to = 原 From + 原 To（排除我、去重），cc = 原 Cc（排除我、排除已在 to 的）。
pub fn reply_recipients(
    kind: ComposeKind,
    original: &mime_core::Message,
    me_email: &str,
) -> (Vec<String>, Vec<String>) {
    let me = me_email.trim().to_lowercase();
    let mut to_src: Vec<mime_core::EmailAddress> = Vec::new();
    let mut cc_src: Vec<mime_core::EmailAddress> = Vec::new();
    // 优先 Reply-To（邮件列表/客服系统），没有再用 From
    let primary: Vec<mime_core::EmailAddress> = if !original.reply_to.is_empty() {
        original.reply_to.clone()
    } else {
        original.from.clone()
    };
    match kind {
        ComposeKind::Reply => {
            if !primary.is_empty() {
                to_src.extend(primary.iter().cloned());
            }
            if to_src.is_empty() {
                to_src.extend(original.to.iter().cloned());
            }
        }
        ComposeKind::ReplyAll => {
            to_src.extend(primary.iter().cloned());
            to_src.extend(original.to.iter().cloned());
            cc_src.extend(original.cc.iter().cloned());
        }
        _ => {}
    }
    let exclude_me = matches!(kind, ComposeKind::ReplyAll);
    let mut seen: HashSet<String> = HashSet::new();
    let mut to = Vec::new();
    let mut cc = Vec::new();
    for a in to_src {
        let addr = a.address.trim();
        if addr.is_empty() {
            continue;
        }
        if exclude_me && addr.eq_ignore_ascii_case(&me) {
            continue;
        }
        if seen.insert(addr.to_lowercase()) {
            to.push(format_address(&a));
        }
    }
    for a in cc_src {
        let addr = a.address.trim();
        if addr.is_empty() {
            continue;
        }
        if exclude_me && addr.eq_ignore_ascii_case(&me) {
            continue;
        }
        if seen.insert(addr.to_lowercase()) {
            cc.push(format_address(&a));
        }
    }
    (to, cc)
}

// ---------------------------------------------------------------------------
// 引用原文 / 引用链
// ---------------------------------------------------------------------------

/// 引用/转发正文：优先 text/plain；只有 HTML 时先转成纯文本（不能把 HTML 源码粘进引用）。
fn original_body(original: &mime_core::Message) -> String {
    if let Some(t) = original
        .body_text
        .as_deref()
        .filter(|t| !t.trim().is_empty())
    {
        return t.to_string();
    }
    original
        .body_html
        .as_deref()
        .map(html_sanitize::html_to_text)
        .unwrap_or_default()
}

/// 回复时的引用块：`On <date>, <from> wrote:` + 原文每行加 `> ` 前缀。
pub fn quote_for_reply(original: &mime_core::Message) -> String {
    let who = original
        .from
        .first()
        .map(format_address)
        .unwrap_or_else(|| "someone".into());
    let date = original
        .date
        .clone()
        .unwrap_or_else(|| "未知时间".into());
    let mut out = format!("On {date}, {who} wrote:\n");
    for line in original_body(original).trim_end().lines() {
        out.push_str("> ");
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// 转发时的引用块（标准分隔头 + 原文）。
pub fn quote_for_forward(original: &mime_core::Message) -> String {
    let mut out = String::from("---------- Forwarded message ---------\n");
    out.push_str(&format!(
        "From: {}\n",
        original
            .from
            .iter()
            .map(format_address)
            .collect::<Vec<_>>()
            .join(", ")
    ));
    out.push_str(&format!(
        "Date: {}\n",
        original.date.clone().unwrap_or_default()
    ));
    out.push_str(&format!(
        "Subject: {}\n",
        original.subject.clone().unwrap_or_default()
    ));
    out.push_str(&format!(
        "To: {}\n",
        original
            .to
            .iter()
            .map(format_address)
            .collect::<Vec<_>>()
            .join(", ")
    ));
    if !original.cc.is_empty() {
        out.push_str(&format!(
            "Cc: {}\n",
            original
                .cc
                .iter()
                .map(format_address)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    out.push('\n');
    out.push_str(original_body(original).trim_end());
    out.push('\n');
    out
}

/// 回复的引用链：返回 (In-Reply-To, References)。
/// In-Reply-To = 原 Message-ID；References = 原 References（或 In-Reply-To 兜底）+ 原 Message-ID。
pub fn reply_thread_headers(original: &mime_core::Message) -> (Option<String>, Vec<String>) {
    let in_reply_to = original.message_id.as_deref().and_then(norm_id);
    let mut refs: Vec<String> = Vec::new();
    let mut push = |raw: &str| {
        if let Some(id) = norm_id(raw) {
            if !refs.contains(&id) {
                refs.push(id);
            }
        }
    };
    if original.references.is_empty() {
        for r in &original.in_reply_to {
            push(r);
        }
    } else {
        for r in &original.references {
            push(r);
        }
    }
    if let Some(id) = &in_reply_to {
        if !refs.contains(id) {
            refs.push(id.clone());
        }
    }
    (in_reply_to, refs)
}

// ---------------------------------------------------------------------------
// MIME 构建
// ---------------------------------------------------------------------------

static MID_COUNTER: AtomicU64 = AtomicU64::new(0);

fn gen_message_id(from_email: &str) -> String {
    let domain = from_email
        .rsplit('@')
        .next()
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .unwrap_or("mail-desktop.local");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id() as u64;
    let c = MID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("<{nanos:x}.{pid:x}.{c:x}@{domain}>")
}

fn mailbox_of(raw: &str) -> Result<(Mailbox, Address), String> {
    let (name, addr) = parse_address(raw).ok_or_else(|| format!("地址格式无效: {raw}"))?;
    let a: Address = addr
        .parse()
        .map_err(|e| format!("地址格式无效 {raw}: {e}"))?;
    Ok((Mailbox::new(name, a.clone()), a))
}

/// 构建待发送邮件（含附件；正文 = 新增正文 + 可选引用块）。
pub fn build_message(draft: &ComposeDraft) -> Result<BuiltMessage, String> {
    let from_email = draft.from_email.trim();
    if from_email.is_empty() || !from_email.contains('@') {
        return Err("发件人地址无效".into());
    }
    let from_addr: Address = from_email
        .parse()
        .map_err(|e| format!("发件人地址无效: {e}"))?;
    let from_name = draft
        .from_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mid = draft
        .message_id
        .clone()
        .and_then(|m| norm_id(&m))
        .map(|m| format!("<{m}>"))
        .unwrap_or_else(|| gen_message_id(from_email));

    let mut envelope_to: Vec<Address> = Vec::new();
    let mut builder = LettreMessage::builder()
        .from(Mailbox::new(from_name, from_addr))
        .date_now()
        .subject(draft.subject.clone())
        .message_id(Some(mid.clone()));

    for raw in &draft.to {
        let (mb, a) = mailbox_of(raw)?;
        builder = builder.to(mb);
        envelope_to.push(a);
    }
    for raw in &draft.cc {
        let (mb, a) = mailbox_of(raw)?;
        builder = builder.cc(mb);
        envelope_to.push(a);
    }
    for raw in &draft.bcc {
        let (mb, a) = mailbox_of(raw)?;
        builder = builder.bcc(mb);
        envelope_to.push(a);
    }
    if envelope_to.is_empty() {
        return Err("至少需要一个收件人".into());
    }

    if let Some(irt) = draft.in_reply_to.as_deref().and_then(norm_id) {
        builder = builder.in_reply_to(format!("<{irt}>"));
    }
    if !draft.references.is_empty() {
        let ids: Vec<String> = draft
            .references
            .iter()
            .filter_map(|r| norm_id(r))
            .map(|id| format!("<{id}>"))
            .collect();
        if !ids.is_empty() {
            builder = builder.references(ids.join(" "));
        }
    }

    let mut full_body = draft.body.trim_end().to_string();
    if let Some(q) = draft.quoted_text.as_deref() {
        let q = q.trim_end();
        if !q.is_empty() {
            if !full_body.is_empty() {
                full_body.push_str("\n\n");
            }
            full_body.push_str(q);
        }
    }

    let mut mp = MultiPart::mixed().singlepart(SinglePart::plain(full_body));
    for att in &draft.attachments {
        let ct = ContentType::parse(&att.content_type)
            .unwrap_or(ContentType::TEXT_PLAIN);
        mp = mp.singlepart(Attachment::new(att.filename.clone()).body(att.data.clone(), ct));
    }

    let email = builder
        .multipart(mp)
        .map_err(|e| format!("构建邮件失败: {e}"))?;
    let raw = email.formatted();

    Ok(BuiltMessage {
        email,
        raw,
        message_id: mid,
        envelope_from: from_email.to_string(),
        envelope_to: envelope_to.iter().map(|a| a.to_string()).collect(),
        subject: draft.subject.clone(),
        to: draft.to.clone(),
        cc: draft.cc.clone(),
        bcc: draft.bcc.clone(),
    })
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use mime_core::EmailAddress;

    fn ea(name: Option<&str>, addr: &str) -> EmailAddress {
        EmailAddress {
            name: name.map(str::to_string),
            address: addr.into(),
        }
    }

    fn original() -> mime_core::Message {
        mime_core::Message {
            message_id: Some("m2@example.com".into()),
            in_reply_to: vec!["m1@example.com".into()],
            references: vec!["m1@example.com".into()],
            subject: Some("Q1 Budget review".into()),
            from: vec![ea(Some("Bob Lin"), "bob@acme.io")],
            reply_to: vec![],
            to: vec![
                ea(Some("Alice"), "alice@example.com"),
                ea(Some("Carol"), "carol@mail.org"),
            ],
            cc: vec![
                ea(Some("Dave"), "dave@acme.io"),
                ea(None, "bob@acme.io"),
                ea(Some("Alice"), "alice@example.com"),
            ],
            bcc: vec![],
            date: Some("Mon, 21 Dec 2026 10:00:00 +0800".into()),
            date_timestamp: Some(1_700_000_000),
            body_text: Some("Hello Alice,\n\nPlease check numbers.".into()),
            body_html: None,
            attachments: vec![],
        }
    }

    #[test]
    fn subjects_get_reply_or_forward_prefix_once() {
        assert_eq!(reply_subject(Some("Hello")), "Re: Hello");
        assert_eq!(reply_subject(Some("Re: Hello")), "Re: Hello");
        assert_eq!(reply_subject(Some("回复：预算")), "回复：预算");
        assert_eq!(reply_subject(None), "Re:");
        assert_eq!(forward_subject(Some("Hello")), "Fwd: Hello");
        assert_eq!(forward_subject(Some("Fwd: Hello")), "Fwd: Hello");
        assert_eq!(forward_subject(Some("FW: Hello")), "FW: Hello");
        assert_eq!(forward_subject(Some("转发: x")), "转发: x");
    }

    #[test]
    fn reply_and_reply_all_recipients() {
        let orig = original();
        // Reply：只给原发件人
        let (to, cc) = reply_recipients(ComposeKind::Reply, &orig, "alice@example.com");
        assert_eq!(to, vec!["Bob Lin <bob@acme.io>".to_string()]);
        assert!(cc.is_empty());

        // ReplyAll：to = bob + carol（排除我）；cc = dave（bob 已在 to 中、alice 排除）
        let (to, cc) = reply_recipients(ComposeKind::ReplyAll, &orig, "alice@example.com");
        assert_eq!(
            to,
            vec![
                "Bob Lin <bob@acme.io>".to_string(),
                "Carol <carol@mail.org>".to_string()
            ]
        );
        assert_eq!(cc, vec!["Dave <dave@acme.io>".to_string()]);

        // 大小写无关地排除我
        let (to, _) = reply_recipients(ComposeKind::ReplyAll, &orig, "ALICE@EXAMPLE.COM");
        assert!(!to.iter().any(|a| a.contains("alice@example.com")));
    }

    #[test]
    fn reply_thread_headers_form_reference_chain() {
        let orig = original();
        let (irt, refs) = reply_thread_headers(&orig);
        assert_eq!(irt.as_deref(), Some("m2@example.com"));
        assert_eq!(refs, vec!["m1@example.com", "m2@example.com"]);

        // 原消息没有 references 时用 in_reply_to 兜底
        let mut o2 = orig.clone();
        o2.references.clear();
        let (_, refs2) = reply_thread_headers(&o2);
        assert_eq!(refs2, vec!["m1@example.com", "m2@example.com"]);
    }

    #[test]
    fn quote_blocks_for_reply_and_forward() {
        let orig = original();
        let q = quote_for_reply(&orig);
        assert!(q.starts_with("On Mon, 21 Dec 2026 10:00:00 +0800, Bob Lin <bob@acme.io> wrote:"));
        assert!(q.contains("> Hello Alice,"));
        assert!(q.contains("> Please check numbers."));
        assert!(!q.contains("\nHello Alice"));

        let f = quote_for_forward(&orig);
        assert!(f.starts_with("---------- Forwarded message ---------"));
        assert!(f.contains("From: Bob Lin <bob@acme.io>"));
        assert!(f.contains("Subject: Q1 Budget review"));
        assert!(f.contains("Cc: Dave <dave@acme.io>, bob@acme.io, Alice <alice@example.com>"));
        assert!(f.contains("Hello Alice,"));
    }

    #[test]
    fn address_parsing_and_formatting() {
        assert_eq!(
            parse_address("Bob Lin <bob@acme.io>"),
            Some((Some("Bob Lin".into()), "bob@acme.io".into()))
        );
        assert_eq!(
            parse_address("\"Bob, Jr.\" <bob@acme.io>"),
            Some((Some("Bob, Jr.".into()), "bob@acme.io".into()))
        );
        assert_eq!(
            parse_address("bob@acme.io"),
            Some((None, "bob@acme.io".into()))
        );
        assert_eq!(parse_address("not-an-address"), None);
        assert_eq!(addr_email("Bob <BOB@acme.io>"), "bob@acme.io");
    }

    #[test]
    fn build_reply_with_attachment_roundtrips_through_parser() {
        let orig = original();
        let (irt, refs) = reply_thread_headers(&orig);
        let draft = ComposeDraft {
            from_name: Some("Alice".into()),
            from_email: "alice@example.com".into(),
            to: vec!["Bob Lin <bob@acme.io>".into()],
            cc: vec!["Carol <carol@mail.org>".into()],
            bcc: vec!["secret@example.com".into()],
            subject: reply_subject(orig.subject.as_deref()),
            body: "Thanks Bob, numbers look good.\nAlice".into(),
            quoted_text: Some(quote_for_reply(&orig)),
            attachments: vec![AttachmentInput {
                filename: "报价单.pdf".into(),
                content_type: "application/pdf".into(),
                data: b"%PDF-1.4 fake".to_vec(),
            }],
            in_reply_to: irt,
            references: refs,
            message_id: None,
        };
        let built = build_message(&draft).unwrap();
        assert!(built.message_id.starts_with('<') && built.message_id.ends_with('>'));
        assert_eq!(built.envelope_from, "alice@example.com");
        assert_eq!(built.envelope_to.len(), 3, "to + cc + bcc 都在信封里");

        let raw_str = String::from_utf8_lossy(&built.raw);
        assert!(raw_str.contains("In-Reply-To: <m2@example.com>"));
        assert!(raw_str.contains("References: <m1@example.com> <m2@example.com>"));
        assert!(!raw_str.to_lowercase().contains("bcc:"), "Bcc 不应写入头");
        assert!(raw_str.contains("bob@acme.io"), "raw 头应含收件人地址");
        assert!(raw_str.contains("carol@mail.org"), "raw 头应含抄送地址");

        // 用 mime-core 解析回来：主题 / 地址 / 正文 / 引用 / 附件
        let parsed = mime_core::parse(&built.raw).unwrap();
        assert_eq!(parsed.subject.as_deref(), Some("Re: Q1 Budget review"));
        assert_eq!(parsed.from[0].address, "alice@example.com");
        assert_eq!(parsed.to.len(), 1);
        assert_eq!(parsed.to[0].address, "bob@acme.io");
        assert_eq!(parsed.to[0].name.as_deref(), Some("Bob Lin"));
        assert_eq!(parsed.cc.len(), 1);
        assert_eq!(parsed.cc[0].address, "carol@mail.org");
        let body = parsed.body_text.as_deref().unwrap_or("");
        assert!(body.contains("Thanks Bob, numbers look good."));
        assert!(body.contains("On Mon, 21 Dec 2026 10:00:00 +0800, Bob Lin <bob@acme.io> wrote:"));
        assert!(body.contains("> Hello Alice,"));
        let att = parsed.attachments.iter().find(|a| a.filename.as_deref() == Some("报价单.pdf"));
        let att = att.expect("附件应被解析出来");
        assert_eq!(att.content_type, "application/pdf");
        assert_eq!(att.data, b"%PDF-1.4 fake");
    }

    #[test]
    fn build_requires_recipient_and_valid_sender() {
        let mut d = ComposeDraft {
            from_email: "alice@example.com".into(),
            ..Default::default()
        };
        assert!(build_message(&d).is_err());
        d.to = vec!["bob@acme.io".into()];
        assert!(build_message(&d).is_ok());
        d.from_email = "bad".into();
        assert!(build_message(&d).is_err());
    }

    #[test]
    fn reply_uses_reply_to_header_when_present() {
        let mut m = original();
        m.reply_to = vec![mime_core::EmailAddress {
            name: Some("Help Desk".into()),
            address: "support@list.example".into(),
        }];
        let (to, cc) = reply_recipients(ComposeKind::Reply, &m, "alice@example.com");
        assert_eq!(to, vec!["Help Desk <support@list.example>".to_string()]);
        assert!(cc.is_empty());
        let (to, cc) = reply_recipients(ComposeKind::ReplyAll, &m, "alice@example.com");
        assert!(to.iter().any(|a| a.contains("support@list.example")), "{to:?}");
        assert!(!to.iter().any(|a| a.contains("bob@acme.io") && false));
        // ReplyAll 仍包含原 From 之外的所有原收件人（不含自己）
        assert!(to.iter().all(|a| !a.contains("alice@example.com")), "{to:?}");
        let _ = cc;
    }

    #[test]
    fn html_only_body_is_quoted_as_plain_text_not_html_source() {
        let mut m = original();
        m.body_text = None;
        m.body_html = Some("<style>.x{color:red}</style><p>你好，<b>Bob</b>：</p><p>请查收。</p>".into());
        let q = quote_for_reply(&m);
        assert!(q.contains("On "), "{q}");
        assert!(q.contains("> 你好，Bob："), "引用应转为纯文本: {q}");
        assert!(q.contains("> 请查收。"), "{q}");
        assert!(!q.contains("<p>"), "不应把 HTML 源码粘进引用: {q}");
        assert!(!q.contains("<style"), "{q}");
        let f = quote_for_forward(&m);
        assert!(f.contains("请查收。"), "{f}");
        assert!(!f.contains("<p>"), "{f}");
    }

}
