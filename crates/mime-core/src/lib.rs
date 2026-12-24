//! mime-core：邮件解析核心。
//!
//! 职责（对应规格 §4.3 / §8 / §9）：
//! - 将原始邮件字节（.eml 文件或 IMAP 拉取结果）解析为归一化 [`Message`] 模型；
//! - 处理多层 MIME 结构、字符集（UTF-8 / GBK 等）、内嵌图片、附件（对应 F4）；
//! - 基于成熟开源库 `mail-parser`，不自造协议栈。

use mail_parser::{AddressList, MessageParser, TextList};
use serde::{Deserialize, Serialize};

/// 归一化邮件地址。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailAddress {
    /// 显示名（已解码），无则为 `None`。
    pub name: Option<String>,
    /// 地址部分（local@domain）。
    pub address: String,
}

/// 附件 / 内嵌资源。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// 文件名（已解码）。
    pub filename: Option<String>,
    /// MIME 类型，形如 `application/pdf`。
    pub content_type: String,
    /// 解码后字节数。
    pub size: usize,
    /// Content-ID（内嵌图片的 `cid:` 引用目标）。
    pub content_id: Option<String>,
    /// 是否为内嵌资源（inline）。
    pub is_inline: bool,
    /// 解码后的原始字节。不进入 JSON 序列化（体积大）。
    #[serde(skip)]
    pub data: Vec<u8>,
}

/// 归一化后的邮件模型（对应规格 §8 `message` 字段子集）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// Message-ID（去尖括号的规范形式，如 `abc@example.com`）。
    pub message_id: Option<String>,
    /// In-Reply-To 中的 Message-ID 列表（通常 1 个）。
    #[serde(default)]
    pub in_reply_to: Vec<String>,
    /// References 链中的 Message-ID 列表。
    #[serde(default)]
    pub references: Vec<String>,
    /// 主题（已解码）。
    pub subject: Option<String>,
    #[serde(default)]
    pub from: Vec<EmailAddress>,
    /// Reply-To 地址（邮件列表 / 客服系统等；回复时应优先于 From）。
    #[serde(default)]
    pub reply_to: Vec<EmailAddress>,
    #[serde(default)]
    pub to: Vec<EmailAddress>,
    #[serde(default)]
    pub cc: Vec<EmailAddress>,
    #[serde(default)]
    pub bcc: Vec<EmailAddress>,
    /// 发送时间（RFC3339 字符串）。
    pub date: Option<String>,
    /// 发送时间（Unix 秒）。
    pub date_timestamp: Option<i64>,
    /// 纯文本正文（已剥离传输编码）。
    pub body_text: Option<String>,
    /// HTML 正文（已剥离传输编码）。
    pub body_html: Option<String>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

/// 解析失败原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// 输入为空。
    Empty,
    /// 无法解析为邮件。
    Unparseable,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ParseError::Empty => write!(f, "输入为空"),
            ParseError::Unparseable => write!(f, "无法解析为邮件"),
        }
    }
}

impl std::error::Error for ParseError {}

/// 将原始邮件字节（.eml / IMAP 拉取结果）解析为归一化 [`Message`]。
pub fn parse(raw: &[u8]) -> Result<Message, ParseError> {
    if raw.is_empty() {
        return Err(ParseError::Empty);
    }
    let parsed = MessageParser::new().parse(raw).ok_or(ParseError::Unparseable)?;
    Ok(convert(&parsed))
}

fn convert(parsed: &mail_parser::Message<'_>) -> Message {
    let date = parsed.date().map(|d| (d.to_rfc3339(), d.to_timestamp()));

    let body_text = parsed.body_text(0).map(|c| c.into_owned());
    let body_html = parsed.body_html(0).map(|c| c.into_owned());

    let attachments = parsed
        .attachments()
        .map(|part| {
            let content_type = part
                .content_type()
                .map(|ct| match ct.subtype() {
                    Some(sub) => format!("{}/{}", ct.ctype(), sub),
                    None => ct.ctype().to_string(),
                })
                .unwrap_or_else(|| "application/octet-stream".to_string());
            let data = part.decoded().into_owned();
            let size = data.len();
            Attachment {
                filename: part.attachment_name().map(|s| s.to_string()),
                content_type,
                size,
                content_id: part.content_id().map(|s| s.to_string()),
                is_inline: part.is_inline(),
                data,
            }
        })
        .collect();

    Message {
        message_id: parsed.message_id().map(|s| s.to_string()),
        in_reply_to: text_list_to_vec(parsed.in_reply_to()),
        references: text_list_to_vec(parsed.references()),
        subject: parsed.subject().map(|s| s.to_string()),
        from: convert_addresses(parsed.from()),
        reply_to: convert_addresses(parsed.reply_to()),
        to: convert_addresses(parsed.to()),
        cc: convert_addresses(parsed.cc()),
        bcc: convert_addresses(parsed.bcc()),
        date: date.as_ref().map(|(r, _)| r.clone()),
        date_timestamp: date.map(|(_, t)| t),
        body_text,
        body_html,
        attachments,
    }
}

fn text_list_to_vec(list: Option<TextList<'_>>) -> Vec<String> {
    list.map(|l| l.iter().map(|s| s.to_string()).collect())
        .unwrap_or_default()
}

fn convert_addresses(list: Option<AddressList<'_>>) -> Vec<EmailAddress> {
    let Some(list) = list else {
        return Vec::new();
    };
    list.mailboxes()
        .filter_map(|mb| {
            let address = mb.address().unwrap_or("").to_string();
            let name = mb.name().map(|s| s.to_string()).filter(|s| !s.is_empty());
            if address.is_empty() && name.is_none() {
                None
            } else {
                Some(EmailAddress { name, address })
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_minimal_message() {
        let raw = b"From: Ann <ann@example.com>\r\n\
                    To: Bob <bob@example.com>\r\n\
                    Subject: Hello =?UTF-8?B?5L2g5aW9?=\r\n\
                    Message-ID: <abc@example.com>\r\n\
                    Date: Mon, 21 Dec 2026 10:00:00 +0800\r\n\
                    \r\n\
                    Hi Bob, this is a test.\r\n";

        let msg = parse(raw).expect("should parse");
        assert_eq!(msg.subject.as_deref(), Some("Hello 你好"));
        assert_eq!(msg.message_id.as_deref(), Some("abc@example.com"));
        assert_eq!(msg.from.len(), 1);
        assert_eq!(msg.from[0].address, "ann@example.com");
        assert_eq!(msg.from[0].name.as_deref(), Some("Ann"));
        assert_eq!(msg.to.len(), 1);
        assert_eq!(msg.to[0].address, "bob@example.com");
        assert!(msg
            .body_text
            .as_deref()
            .unwrap_or("")
            .contains("Hi Bob"));
        assert!(msg.date.is_some());
    }

    #[test]
    fn empty_input_is_error() {
        assert!(matches!(parse(b""), Err(ParseError::Empty)));
    }

    #[test]
    fn parses_reply_to_header() {
        let raw = b"From: List <list@example.com>\r\nReply-To: Help Desk <reply@example.org>\r\nTo: me@example.com\r\nSubject: hi\r\n\r\nbody";
        let m = parse(raw).unwrap();
        assert_eq!(m.from[0].address, "list@example.com");
        assert_eq!(m.reply_to.len(), 1);
        assert_eq!(m.reply_to[0].name.as_deref(), Some("Help Desk"));
        assert_eq!(m.reply_to[0].address, "reply@example.org");
        // 没有 Reply-To 时为空
        let m2 = parse(b"From: a@b.c\r\nSubject: x\r\n\r\nbody").unwrap();
        assert!(m2.reply_to.is_empty());
    }

}
