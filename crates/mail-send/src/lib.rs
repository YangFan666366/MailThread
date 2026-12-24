//! mail-send：发送侧核心（S2）。
//!
//! - [`compose`]：新写 / 回复 / 回复全部 / 转发的收件人计算、引用块、引用链与 MIME 构建（lettre）；
//! - [`smtp`]：SMTP 传输（隐式 TLS / STARTTLS / 明文；PLAIN/LOGIN/XOAUTH2）。
//!
//! 与 UI 解耦，可单独测试；测试内含极简 mock SMTP 服务器验证端到端发送。

pub mod compose;
pub mod smtp;

pub use compose::{
    build_message, forward_subject, format_address, parse_address, quote_for_forward,
    quote_for_reply, reply_recipients, reply_subject, reply_thread_headers, AttachmentInput,
    BuiltMessage, ComposeDraft, ComposeKind,
};
pub use smtp::{send_built, SmtpAuth, SmtpConfig, TlsMode};
