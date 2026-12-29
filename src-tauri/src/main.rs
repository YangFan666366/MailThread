#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! 对话式邮箱客户端 · S3 桌面壳（Tauri 2，可发布 MVP）。
//!
//! S2 能力（§12）：
//! - SQLite 持久化与离线缓存（`storage`：账号 / 消息 / 附件 / 对话 / 已读与星标状态）
//! - SMTP 发送：新写 / 回复 / 回复全部 / 转发 + 附件（`mail-send`）
//! - OAuth2：授权码 + PKCE（本地回环回调，`oauth2`）、IMAP `AUTHENTICATE XOAUTH2`、
//!   SMTP XOAUTH2、refresh_token 刷新
//! - 已读 / 星标 / 归档 / 删除（写入 SQLite，重启后保留）
//!
//! S3（§12 可发布 MVP）新增：
//! - 本地全文搜索（SQLite FTS5：主题 / 正文 / 发件人，`search_messages`）
//! - 传统视图（邮件列表 + 阅读 pane + 单消息星标/已读/删除，`list_messages` / `get_message` 等）
//! - 设置（主题 / 远程图片策略 / 同步频率 / 签名 / 存储位置 / 关于）
//! - 草稿（`save_draft` / `list_drafts` / `get_draft` / `delete_draft`，发送成功自动移除）
//! - 安全基线：HTML 经 `html-sanitize` 白名单清洗 + iframe 沙箱 + 远程图片默认阻止
//! - 手动同步收件箱（`sync_account`）+ 应用日志（`<data_dir>/logs/app.log`，含 panic 记录）
//!
//! 凭据用 Windows DPAPI 加密（`storage::Store::set_secret`），不落明文。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State};

use html_sanitize as sanitize;
use mime_core as mime;
use quoting;
use storage::{AccountRow, DraftRow, Secret, Store, StoredMessage, ThreadSync};
use threading as thr;
use sanitize::SanitizeOptions;

const FOLDER_INBOX: &str = storage::FOLDER_INBOX;
const FOLDER_SENT: &str = storage::FOLDER_SENT;
#[allow(dead_code)]
const FOLDER_ARCHIVE: &str = storage::FOLDER_ARCHIVE;
#[allow(dead_code)]
const FOLDER_TRASH: &str = storage::FOLDER_TRASH;

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// 状态
// ---------------------------------------------------------------------------

/// 进行中的 OAuth2 授权流程（state → flow）。
struct OAuthFlow {
    cfg: oauth2::OAuthConfig,
    redirect_uri: String,
    code_verifier: String,
    state: String,
    listener: TcpListener,
    code: Option<String>,
    error: Option<String>,
    created_at: i64,
}

struct AppState {
    store: Store,
    active: Option<i64>,
    oauth: HashMap<String, OAuthFlow>,
}

impl AppState {
    fn new(store: Store) -> Self {
        let active = store
            .accounts()
            .ok()
            .and_then(|a| a.first().map(|a| a.id));
        Self {
            store,
            active,
            oauth: HashMap::new(),
        }
    }

    fn active_account(&self) -> Option<AccountRow> {
        self.active.and_then(|id| self.store.account(id).ok().flatten())
    }
}

// ---------------------------------------------------------------------------
// 视图结构（camelCase 序列化给前端）
// ---------------------------------------------------------------------------

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ProviderInfo {
    provider: String,
    imap_host: String,
    imap_port: u16,
    smtp_host: String,
    smtp_port: u16,
    tls: bool,
    oauth_supported: bool,
    oauth_auth_endpoint: String,
    oauth_token_endpoint: String,
    oauth_scopes: String,
    oauth_extra_params: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AccountInfo {
    id: i64,
    email: String,
    display_name: String,
    provider: String,
    imap_host: String,
    imap_port: u16,
    smtp_host: String,
    smtp_port: u16,
    tls: bool,
    smtp_tls: bool,
    smtp_plain: bool,
    auth_kind: String,
    demo: bool,
    active: bool,
    has_secret: bool,
    message_count: usize,
    thread_count: usize,
    /// 账号级签名（留空则使用全局设置中的签名）
    signature: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ThreadSummary {
    id: i64,
    subject: String,
    participants: Vec<String>,
    latest: Option<i64>,
    earliest: Option<i64>,
    message_count: usize,
    latest_from: String,
    latest_from_address: String,
    latest_from_is_me: bool,
    snippet: String,
    unread_count: usize,
    starred: bool,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
struct AttachmentView {
    index: usize,
    filename: Option<String>,
    content_type: String,
    size: usize,
    is_inline: bool,
    content_id: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MessageView {
    /// 消息 rowid（用于回复/转发/取附件）
    index: usize,
    message_id: Option<String>,
    subject: Option<String>,
    from_name: Option<String>,
    from_address: String,
    to: Vec<String>,
    cc: Vec<String>,
    date: Option<String>,
    date_timestamp: Option<i64>,
    folder: String,
    body_new: String,
    body_quoted: String,
    has_quoted: bool,
    body_text_raw: String,
    /// 清洗后的 HTML 文档（远程图片阻止，默认渲染用；无 HTML 正文时为 None）
    html_blocked: Option<String>,
    /// 清洗后的 HTML 文档（允许加载远程图片；仅用户显式开启后使用）
    html_remote: Option<String>,
    attachments: Vec<AttachmentView>,
    is_me: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ThreadDetail {
    id: i64,
    subject: String,
    participants: Vec<String>,
    message_count: usize,
    earliest: Option<i64>,
    latest: Option<i64>,
    starred: bool,
    messages: Vec<MessageView>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AttachmentPayload {
    filename: Option<String>,
    content_type: String,
    base64: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ComposePrefill {
    kind: String,
    to: Vec<String>,
    cc: Vec<String>,
    subject: String,
    quoted_text: String,
    in_reply_to: Option<String>,
    references: Vec<String>,
    original_from: String,
    original_date: Option<String>,
    original_body: String,
    /// 转发时预填的原邮件附件（前端展示为附件 chip，发送时原样回传）
    attachments: Vec<ComposeAttachmentView>,
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct ComposeAttachmentView {
    filename: String,
    content_type: String,
    base64: String,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct AttachmentInput {
    filename: String,
    #[serde(default)]
    content_type: String,
    base64: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SendInput {
    #[serde(default)]
    account_id: Option<i64>,
    kind: String,
    #[serde(default)]
    to: Vec<String>,
    #[serde(default)]
    cc: Vec<String>,
    #[serde(default)]
    bcc: Vec<String>,
    #[serde(default)]
    subject: String,
    #[serde(default)]
    body: String,
    /// 回复/转发引用的原消息 rowid
    #[serde(default)]
    reply_to: Option<i64>,
    #[serde(default)]
    attachments: Vec<AttachmentInput>,
    /// 从草稿发送时回传草稿 id（发送成功后删除该草稿）
    #[serde(default)]
    draft_id: Option<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SendResult {
    account_id: i64,
    saved_id: i64,
    thread_id: Option<i64>,
    message_id: String,
    to: Vec<String>,
    cc: Vec<String>,
    subject: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OAuthStartResult {
    state: String,
    auth_url: String,
    redirect_uri: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OAuthPollResult {
    status: String,
    error: Option<String>,
}

/// 给前端的令牌视图（camelCase；与 oauth2 crate 内部解析 token 端点响应用的 snake_case 区分）。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TokenSetView {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
    token_type: Option<String>,
    scope: Option<String>,
    expires_at: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OAuthTokensInput {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_at: Option<i64>,
    token_endpoint: String,
    client_id: String,
    #[serde(default)]
    client_secret: Option<String>,
}

// ---------------------------- S3 视图 / 输入 ----------------------------

/// 传统视图：邮件列表项。
#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
struct MessageSummary {
    id: i64,
    thread_id: Option<i64>,
    subject: String,
    from_name: Option<String>,
    from_address: String,
    to: Vec<String>,
    date: Option<String>,
    date_timestamp: Option<i64>,
    folder: String,
    snippet: String,
    is_read: bool,
    is_starred: bool,
    has_attachments: bool,
    is_me: bool,
}

/// 传统视图：单封邮件详情（阅读 pane）。
#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
struct MessageDetail {
    id: i64,
    thread_id: Option<i64>,
    message_id: Option<String>,
    subject: Option<String>,
    from_name: Option<String>,
    from_address: String,
    from_display: String,
    to: Vec<String>,
    cc: Vec<String>,
    bcc: Vec<String>,
    date: Option<String>,
    date_timestamp: Option<i64>,
    folder: String,
    is_read: bool,
    is_starred: bool,
    is_me: bool,
    /// 纯文本正文（无 text/plain 时由 HTML 提取）
    body_text: String,
    html_blocked: Option<String>,
    html_remote: Option<String>,
    attachments: Vec<AttachmentView>,
    has_quoted: bool,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct SettingsUpdate {
    theme: Option<String>,
    /// "block" | "allow"
    remote_images: Option<String>,
    sync_interval_min: Option<u32>,
    signature: Option<String>,
    /// 远程图片发件人白名单（完整地址 / @域名 / 域名）
    remote_allow_senders: Option<Vec<String>>,
    /// 启用本地离线翻译按钮
    translate_enabled: Option<bool>,
    /// 翻译目标语言（当前仅 "zh"）
    translate_target_lang: Option<String>,
    /// 深色模式下对 HTML 正文进行「夜间柔化」（手动开启，默认关闭）
    html_night_soften: Option<bool>,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
struct SettingsView {
    theme: String,
    remote_images: String,
    sync_interval_min: u32,
    signature: String,
    remote_allow_senders: Vec<String>,
    translate_enabled: bool,
    translate_target_lang: String,
    html_night_soften: bool,
    data_dir: String,
    db_path: String,
    db_size_bytes: u64,
    log_path: String,
    version: String,
    license: String,
    github_url: String,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct DraftInput {
    #[serde(default)]
    id: Option<i64>,
    #[serde(default = "default_draft_kind")]
    kind: String,
    #[serde(default)]
    reply_to: Option<i64>,
    #[serde(default)]
    to: Vec<String>,
    #[serde(default)]
    cc: Vec<String>,
    #[serde(default)]
    bcc: Vec<String>,
    #[serde(default)]
    subject: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    attachments: Vec<AttachmentInput>,
}

fn default_draft_kind() -> String {
    "new".into()
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct DraftAttachment {
    filename: String,
    #[serde(default)]
    content_type: String,
    base64: String,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
struct DraftView {
    id: i64,
    kind: String,
    reply_to: Option<i64>,
    to: Vec<String>,
    cc: Vec<String>,
    bcc: Vec<String>,
    subject: String,
    body: String,
    attachments: Vec<DraftAttachment>,
    updated_at: i64,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
struct DraftSummary {
    id: i64,
    kind: String,
    reply_to: Option<i64>,
    to: Vec<String>,
    cc: Vec<String>,
    subject: String,
    snippet: String,
    attachment_count: usize,
    updated_at: i64,
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct SyncResult {
    /// 本次从服务器拉取入库的邮件数（新增 + 更新）
    fetched: usize,
    added: usize,
    /// 远端已删除（或 UIDVALIDITY 重置清空）而本地移除的条数
    removed: usize,
    /// 是否因 UIDVALIDITY 变化重置重建
    reset: bool,
    message_count: usize,
    thread_count: usize,
    message: String,
}

// ---------------------------------------------------------------------------
// 纯函数辅助
// ---------------------------------------------------------------------------

fn detect_impl(email: &str) -> ProviderInfo {
    let domain = email
        .rsplit('@')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let mut p = ProviderInfo {
        provider: "自定义".into(),
        imap_host: String::new(),
        imap_port: 993,
        smtp_host: String::new(),
        smtp_port: 587,
        tls: true,
        oauth_supported: false,
        oauth_auth_endpoint: String::new(),
        oauth_token_endpoint: String::new(),
        oauth_scopes: String::new(),
        oauth_extra_params: String::new(),
    };
    match domain.as_str() {
        "gmail.com" | "googlemail.com" => {
            p.provider = "Gmail".into();
            p.imap_host = "imap.gmail.com".into();
            p.smtp_host = "smtp.gmail.com".into();
            p.smtp_port = 465;
            p.oauth_supported = true;
            p.oauth_auth_endpoint = "https://accounts.google.com/o/oauth2/v2/auth".into();
            p.oauth_token_endpoint = "https://oauth2.googleapis.com/token".into();
            p.oauth_scopes = "https://mail.google.com/ email".into();
            p.oauth_extra_params = "access_type=offline&prompt=consent".into();
        }
        "outlook.com" | "hotmail.com" | "live.com" | "msn.com" | "outlook.cn" => {
            p.provider = "Outlook".into();
            p.imap_host = "outlook.office365.com".into();
            p.smtp_host = "smtp.office365.com".into();
            p.smtp_port = 587;
            p.oauth_supported = true;
            p.oauth_auth_endpoint =
                "https://login.microsoftonline.com/common/oauth2/v2.0/authorize".into();
            p.oauth_token_endpoint =
                "https://login.microsoftonline.com/common/oauth2/v2.0/token".into();
            p.oauth_scopes = "https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send offline_access email".into();
            p.oauth_extra_params = String::new();
        }
        "qq.com" | "foxmail.com" => {
            p.provider = "QQ 邮箱".into();
            p.imap_host = "imap.qq.com".into();
            p.smtp_host = "smtp.qq.com".into();
            p.smtp_port = 465;
        }
        "163.com" => {
            p.provider = "网易 163".into();
            p.imap_host = "imap.163.com".into();
            p.smtp_host = "smtp.163.com".into();
            p.smtp_port = 465;
        }
        "126.com" => {
            p.provider = "网易 126".into();
            p.imap_host = "imap.126.com".into();
            p.smtp_host = "smtp.126.com".into();
            p.smtp_port = 465;
        }
        "yeah.net" => {
            p.provider = "网易 yeah.net".into();
            p.imap_host = "imap.yeah.net".into();
            p.smtp_host = "smtp.yeah.net".into();
            p.smtp_port = 465;
        }
        "sina.com" | "sina.cn" => {
            p.provider = "新浪邮箱".into();
            p.imap_host = "imap.sina.com".into();
            p.smtp_host = "smtp.sina.com".into();
            p.smtp_port = 465;
        }
        "aliyun.com" => {
            p.provider = "阿里邮箱".into();
            p.imap_host = "imap.aliyun.com".into();
            p.smtp_host = "smtp.aliyun.com".into();
            p.smtp_port = 465;
        }
        "139.com" => {
            p.provider = "139 邮箱".into();
            p.imap_host = "imap.139.com".into();
            p.smtp_host = "smtp.139.com".into();
            p.smtp_port = 465;
        }
        other => {
            p.imap_host = if other.is_empty() {
                "imap.example.com".into()
            } else {
                format!("imap.{other}")
            };
            p.smtp_host = if other.is_empty() {
                String::new()
            } else {
                format!("smtp.{other}")
            };
        }
    }
    p
}

fn fmt_addr(a: &mime::EmailAddress) -> String {
    match &a.name {
        Some(n) if !n.trim().is_empty() => format!("{} <{}>", n.trim(), a.address),
        _ => a.address.clone(),
    }
}

/// 将 HTML 正文清洗为两个可直接放进沙箱 iframe 的文档：
/// (`blocked` 远程图片阻止、`remote` 允许远程图片)。无 HTML 时返回 `(None, None)`。
fn html_documents(html: Option<&str>) -> (Option<String>, Option<String>) {
    html_documents_with_cid(html, &HashMap::new())
}

/// 同 [`html_documents`]，并把 `cid:` 内嵌图片引用替换为附件对应的 `data:` 地址。
fn html_documents_with_cid(
    html: Option<&str>,
    cid_map: &HashMap<String, String>,
) -> (Option<String>, Option<String>) {
    match html.filter(|h| !h.trim().is_empty()) {
        Some(h) => {
            let resolved = sanitize::resolve_cid_sources(h, cid_map);
            (
                Some(sanitize::sanitize_document(
                    &resolved,
                    &SanitizeOptions {
                        allow_remote_images: false,
                    },
                )),
                Some(sanitize::sanitize_document(
                    &resolved,
                    &SanitizeOptions {
                        allow_remote_images: true,
                    },
                )),
            )
        }
        None => (None, None),
    }
}

/// 规范化 Content-ID：去尖括号、trim、小写。
fn normalize_cid(cid: &str) -> String {
    cid.trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .to_ascii_lowercase()
}

/// 为一条消息的内嵌附件构造 `cid → data:image/...;base64,...` 映射（仅安全位图类型，≤10MB）。
fn build_cid_map(store: &Store, attachments: &[storage::StoredAttachment]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for a in attachments {
        let Some(cid) = a.content_id.as_deref().map(normalize_cid).filter(|c| !c.is_empty()) else {
            continue;
        };
        let ct = a
            .content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let ct = if ct == "image/jpg" { "image/jpeg".to_string() } else { ct };
        if !matches!(
            ct.as_str(),
            "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp"
        ) {
            continue;
        }
        if a.size > 10 * 1024 * 1024 {
            continue;
        }
        if let Ok(bytes) = store.attachment_bytes(a.id) {
            map.insert(
                cid,
                format!(
                    "data:{ct};base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(bytes)
                ),
            );
        }
    }
    map
}

/// 用于展示/摘要/引用的纯文本正文：优先 `text/plain`，否则从 HTML 提取文本。
fn plain_body(m: &mime::Message) -> String {
    match &m.body_text {
        Some(t) if !t.trim().is_empty() => t.clone(),
        _ => m
            .body_html
            .as_deref()
            .map(sanitize::html_to_text)
            .unwrap_or_default(),
    }
}

fn to_thread_message(m: &mime::Message, folder: &str) -> thr::ThreadMessage {
    thr::ThreadMessage {
        message_id: m.message_id.clone(),
        in_reply_to: m.in_reply_to.clone(),
        references: m.references.clone(),
        subject: m.subject.clone(),
        from: m.from.iter().map(|a| a.address.clone()).collect(),
        to: m.to.iter().map(|a| a.address.clone()).collect(),
        cc: m.cc.iter().map(|a| a.address.clone()).collect(),
        date: m.date_timestamp,
        folder: Some(folder.to_string()),
    }
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn guess_content_type(filename: &str) -> String {
    let lower = filename.to_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or("");
    match ext {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "txt" => "text/plain",
        "html" | "htm" => "text/html",
        "csv" => "text/csv",
        "zip" => "application/zip",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
    .to_string()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                if let (Some(h), Some(l)) = (hi, lo) {
                    out.push((h * 16 + l) as u8);
                    i += 3;
                    continue;
                }
                out.push(b'%');
                i += 1;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn parse_query(query: &str) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        if let Some((k, v)) = pair.split_once('=') {
            m.insert(percent_decode(k), percent_decode(v));
        } else {
            m.insert(percent_decode(pair), String::new());
        }
    }
    m
}

fn parse_extra_params(raw: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for pair in raw.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            let k = percent_decode(k.trim());
            if !k.is_empty() {
                out.push((k, percent_decode(v.trim())));
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 对话归并与查询（基于 SQLite 缓存）
// ---------------------------------------------------------------------------

/// 从 SQLite 全部消息重建归并结果并写回 thread / message.thread_id。
fn rebuild_threads(store: &Store, account_id: i64) -> Result<(), String> {
    let msgs = store.messages(account_id).map_err(|e| e.to_string())?;
    let tms: Vec<thr::ThreadMessage> = msgs
        .iter()
        .map(|sm| to_thread_message(&sm.msg, &sm.folder))
        .collect();
    let result = thr::build_threads(&tms, &thr::ThreadConfig::default());
    let mut syncs: Vec<ThreadSync> = Vec::with_capacity(result.conversations.len());
    for conv in &result.conversations {
        // conv.message_indices 已按时间升序；稳定键取对话内最早消息的 msg_key
        let key = conv
            .message_indices
            .iter()
            .filter_map(|&i| msgs.get(i))
            .map(|m| m.msg_key.clone())
            .next()
            .unwrap_or_else(|| format!("empty:{}:{}", account_id, conv.subject));
        let mut message_ids: Vec<i64> = conv
            .message_indices
            .iter()
            .filter_map(|&i| msgs.get(i).map(|m| m.id))
            .collect();
        message_ids.sort_unstable();
        message_ids.dedup();
        syncs.push(ThreadSync {
            key,
            subject: conv.subject.clone(),
            participants: conv.participants.clone(),
            earliest: conv.earliest,
            latest: conv.latest,
            message_ids,
        });
    }
    store
        .sync_threads(account_id, &syncs)
        .map_err(|e| e.to_string())
}

fn account_info(st: &AppState, row: &AccountRow) -> Result<AccountInfo, String> {
    let (message_count, thread_count) = st.store.counts(row.id).map_err(|e| e.to_string())?;
    let has_secret = st.store.has_secret(row.id).map_err(|e| e.to_string())?;
    Ok(AccountInfo {
        id: row.id,
        email: row.email.clone(),
        display_name: row.display_name.clone(),
        provider: row.provider.clone(),
        imap_host: row.imap_host.clone(),
        imap_port: row.imap_port,
        smtp_host: row.smtp_host.clone(),
        smtp_port: row.smtp_port,
        tls: row.imap_tls,
        smtp_tls: row.smtp_tls,
        smtp_plain: row.smtp_plain,
        auth_kind: row.auth_kind.clone(),
        demo: row.demo,
        active: st.active == Some(row.id),
        has_secret,
        message_count,
        thread_count,
        signature: row.signature.clone(),
    })
}

fn thread_summaries(
    st: &AppState,
    account_id: i64,
    folder: &str,
) -> Result<Vec<ThreadSummary>, String> {
    let rows = st.store.threads(account_id).map_err(|e| e.to_string())?;
    let me_email = st
        .store
        .account(account_id)
        .ok()
        .flatten()
        .map(|a| a.email.to_lowercase())
        .unwrap_or_default();
    let mut out = Vec::new();
    for t in rows {
        if !t.folders.iter().any(|f| f == folder) {
            continue;
        }
        let msgs = st
            .store
            .thread_messages(t.id)
            .map_err(|e| e.to_string())?;
        let Some(last) = msgs.last() else {
            continue;
        };
        let raw_text = plain_body(&last.msg);
        let stripped = quoting::strip_quotes(&raw_text);
        let snippet_src = if !stripped.new_content.trim().is_empty() {
            stripped.new_content
        } else {
            stripped.quoted_content
        };
        let snippet: String = collapse_ws(&snippet_src).chars().take(90).collect();
        let latest_from = last
            .msg
            .from
            .first()
            .map(|a| match &a.name {
                Some(n) if !n.trim().is_empty() => n.trim().to_string(),
                _ => a.address.clone(),
            })
            .unwrap_or_default();
        let latest_from_address = last
            .msg
            .from
            .first()
            .map(|a| a.address.clone())
            .unwrap_or_default();
        let latest_from_is_me = !latest_from_address.is_empty()
            && last
                .msg
                .from
                .iter()
                .any(|a| a.address.eq_ignore_ascii_case(&me_email));
        out.push(ThreadSummary {
            id: t.id,
            subject: t.subject,
            participants: t.participants,
            latest: t.latest,
            earliest: t.earliest,
            message_count: t.total_count,
            latest_from,
            latest_from_address,
            latest_from_is_me,
            snippet,
            unread_count: t.unread_count,
            starred: t.starred,
        });
    }
    Ok(out)
}

fn thread_detail(st: &AppState, tid: i64) -> Result<ThreadDetail, String> {
    let t = st
        .store
        .thread(tid)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "对话不存在".to_string())?;
    let me = st
        .store
        .account(t.account_id)
        .map_err(|e| e.to_string())?
        .map(|a| a.email.to_lowercase())
        .unwrap_or_default();
    let sms = st.store.thread_messages(tid).map_err(|e| e.to_string())?;
    let mut messages = Vec::with_capacity(sms.len());
    for sm in &sms {
        let m = &sm.msg;
        let raw_text = plain_body(m);
        let stripped = quoting::strip_quotes(&raw_text);
        let cid_map = build_cid_map(&st.store, &sm.attachments);
        let (html_blocked, html_remote) =
            html_documents_with_cid(m.body_html.as_deref(), &cid_map);
        let from = m.from.first().cloned().unwrap_or(mime::EmailAddress {
            name: None,
            address: String::new(),
        });
        let is_me = m.from.iter().any(|a| a.address.eq_ignore_ascii_case(&me));
        let attachments = sm
            .attachments
            .iter()
            .enumerate()
            .map(|(i, a)| AttachmentView {
                index: i,
                filename: a.filename.clone(),
                content_type: a.content_type.clone(),
                size: a.size,
                is_inline: a.is_inline,
                content_id: a.content_id.clone(),
            })
            .collect();
        messages.push(MessageView {
            index: sm.id as usize,
            message_id: m.message_id.clone(),
            subject: m.subject.clone(),
            from_name: from.name.clone(),
            from_address: from.address.clone(),
            to: m.to.iter().map(fmt_addr).collect(),
            cc: m.cc.iter().map(fmt_addr).collect(),
            date: m.date.clone(),
            date_timestamp: m.date_timestamp,
            folder: sm.folder.clone(),
            body_new: stripped.new_content,
            body_quoted: stripped.quoted_content,
            has_quoted: stripped.has_quoted,
            body_text_raw: raw_text,
            html_blocked,
            html_remote,
            attachments,
            is_me,
        });
    }
    Ok(ThreadDetail {
        id: tid,
        subject: t.subject,
        participants: t.participants,
        message_count: messages.len(),
        earliest: t.earliest,
        latest: t.latest,
        starred: t.starred,
        messages,
    })
}

// ---------------------------------------------------------------------------
// 演示数据
// ---------------------------------------------------------------------------

#[cfg(test)]
fn demo_emails_dir() -> PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/demo-emails")
}

#[cfg(test)]
fn demo_account_row() -> AccountRow {
    AccountRow {
        email: "alice@example.com".into(),
        display_name: "Alice（演示）".into(),
        provider: "本地演示数据".into(),
        imap_host: String::new(),
        imap_port: 0,
        imap_tls: false,
        // 演示账号的发送走本地 mock SMTP（tools/mock-smtp-server.py，127.0.0.1:2525 明文）
        smtp_host: "127.0.0.1".into(),
        smtp_port: 2525,
        smtp_tls: false,
        smtp_plain: true,
        auth_kind: "none".into(),
        oauth_token_endpoint: String::new(),
        oauth_client_id: String::new(),
        oauth_scope: String::new(),
        demo: true,
        ..Default::default()
    }
}

/// 导入演示邮件（幂等：已有 demo 账号直接返回其 id）。仅测试使用，不编入发布包。
#[cfg(test)]
fn import_demo(store: &Store) -> Result<i64, String> {
    if let Some(a) = store
        .accounts()
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|a| a.demo)
    {
        return Ok(a.id);
    }
    let dir = demo_emails_dir();
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map_err(|e| format!("读取演示邮件目录失败 {}: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("eml"))
        .collect();
    files.sort();
    let mut messages = Vec::new();
    for f in &files {
        let raw = std::fs::read(f).map_err(|e| format!("读取 {} 失败: {e}", f.display()))?;
        if let Ok(m) = mime_core::parse(&raw) {
            messages.push(m);
        }
    }
    if messages.is_empty() {
        return Err("未找到演示邮件（fixtures/demo-emails）".into());
    }
    let id = store
        .insert_account(&demo_account_row())
        .map_err(|e| e.to_string())?;
    store
        .upsert_messages(id, FOLDER_INBOX, &messages)
        .map_err(|e| e.to_string())?;
    rebuild_threads(store, id)?;
    Ok(id)
}

// ---------------------------------------------------------------------------
// IMAP 只读拉取（密码 或 XOAUTH2）
// ---------------------------------------------------------------------------

enum ImapAuth<'a> {
    Password { user: &'a str, pass: &'a str },
    XOAuth2 { user: &'a str, token: &'a str },
}

struct XOAuth2Authenticator<'a> {
    user: &'a str,
    token: &'a str,
}

impl<'a> imap::Authenticator for XOAuth2Authenticator<'a> {
    type Response = String;
    fn process(&self, _challenge: &[u8]) -> Self::Response {
        format!("user={}\x01auth=Bearer {}\x01\x01", self.user, self.token)
    }
}

fn login_session<T: Read + Write>(
    client: imap::Client<T>,
    auth: ImapAuth<'_>,
) -> Result<imap::Session<T>, String> {
    match auth {
        ImapAuth::Password { user, pass } => client
            .login(user, pass)
            .map_err(|(e, _)| format!("登录失败: {e}")),
        ImapAuth::XOAuth2 { user, token } => {
            let authn = XOAuth2Authenticator { user, token };
            client
                .authenticate("XOAUTH2", &authn)
                .map_err(|(e, _)| format!("OAuth2（XOAUTH2）认证失败: {e}"))
        }
    }
}

/// 统一用于新建 IMAP 连接的 boxed 流（TLS 与明文都可装进同一类型）。
trait ImapStream: Read + Write {}
impl<T: Read + Write> ImapStream for T {}

/// 拥有所有权的 IMAP 凭据。
#[derive(Clone)]
enum ImapCred {
    Password { user: String, pass: String },
    XOAuth2 { user: String, token: String },
}

impl ImapCred {
    fn auth(&self) -> ImapAuth<'_> {
        match self {
            ImapCred::Password { user, pass } => ImapAuth::Password { user, pass },
            ImapCred::XOAuth2 { user, token } => ImapAuth::XOAuth2 { user, token },
        }
    }
}

/// 准备 IMAP 登录凭据；OAuth2 临近过期时自动刷新并返回需要写回的新 secret。
fn prepare_imap_cred(
    acc: &AccountRow,
    secret: Option<Secret>,
) -> Result<(ImapCred, Option<Secret>), String> {
    let mut secret_mut = secret;
    if acc.auth_kind == "oauth2" {
        let need_refresh = match &secret_mut {
            Some(s) => {
                s.access_token.as_deref().unwrap_or("").is_empty()
                    || s.access_token_expires_at
                        .map(|e| e <= now_unix() + 60)
                        .unwrap_or(true)
            }
            None => true,
        };
        if need_refresh {
            let fresh = refresh_secret_for(acc, secret_mut.clone())?;
            secret_mut = Some(fresh);
        }
        let t = secret_mut
            .as_ref()
            .and_then(|s| s.access_token.clone())
            .filter(|t| !t.is_empty())
            .ok_or_else(|| "OAuth2 账号缺少 access_token，请重新授权".to_string())?;
        let fresh = secret_mut.clone();
        return Ok((
            ImapCred::XOAuth2 {
                user: acc.email.clone(),
                token: t,
            },
            if acc.auth_kind == "oauth2" { fresh } else { None },
        ));
    }
    let p = secret_mut
        .as_ref()
        .and_then(|s| s.password.clone())
        .filter(|p| !p.is_empty())
        .ok_or_else(|| "账号缺少密码/授权码".to_string())?;
    Ok((
        ImapCred::Password {
            user: acc.email.clone(),
            pass: p,
        },
        None,
    ))
}

/// 打开一个新的 IMAP 会话（TLS 或明文），完成后由调用方 `logout`。
fn open_imap_session(
    host: &str,
    port: u16,
    use_tls: bool,
    cred: &ImapCred,
) -> Result<imap::Session<Box<dyn ImapStream>>, String> {
    if use_tls {
        let tls = native_tls::TlsConnector::builder()
            .build()
            .map_err(|e| format!("初始化 TLS 失败: {e}"))?;
        let tcp = TcpStream::connect((host, port))
            .map_err(|e| format!("连接 {host}:{port} 失败: {e}"))?;
        let stream = tls
            .connect(host, tcp)
            .map_err(|e| format!("TLS 握手失败: {e}"))?;
        let mut client = imap::Client::new(Box::new(stream) as Box<dyn ImapStream>);
        client
            .read_greeting()
            .map_err(|e| format!("读取服务器问候失败: {e}"))?;
        login_session(client, cred.auth())
    } else {
        let stream = TcpStream::connect((host, port))
            .map_err(|e| format!("连接 {host}:{port} 失败: {e}"))?;
        let mut client = imap::Client::new(Box::new(stream) as Box<dyn ImapStream>);
        client
            .read_greeting()
            .map_err(|e| format!("读取服务器问候失败: {e}"))?;
        login_session(client, cred.auth())
    }
}

fn caps_has(caps: &imap::types::Capabilities, name: &str) -> bool {
    caps.has_str(name)
}

/// 批量读取给定 UID 的服务器标志 (`\Seen`, `\Flagged`)。
fn fetch_flags_map<S: Read + Write>(
    session: &mut imap::Session<S>,
    uids: &[u32],
) -> HashMap<u32, (bool, bool)> {
    let mut map = HashMap::new();
    let mut chunks: Vec<u32> = uids.to_vec();
    chunks.sort_unstable();
    chunks.dedup();
    for chunk in chunks.chunks(500) {
        let set = join_uids(chunk);
        let Ok(fetched) = session.uid_fetch(set.as_str(), "(UID FLAGS)") else {
            continue;
        };
        for f in fetched.iter() {
            let Some(uid) = f.uid else { continue };
            let mut seen = false;
            let mut flagged = false;
            for fl in f.flags() {
                match fl {
                    imap::types::Flag::Seen => seen = true,
                    imap::types::Flag::Flagged => flagged = true,
                    _ => {}
                }
            }
            map.insert(uid, (seen, flagged));
        }
    }
    map
}

/// 从 1970-01-01 起第 `days` 天对应的公历 (年, 月, 日)。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// IMAP `SINCE` 检索用日期（`days_ago` 天前，UTC），格式如 `22-Dec-2026`。
fn imap_date_days_ago(days_ago: u64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let secs = now_unix() - (days_ago as i64) * 86_400;
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    format!("{}-{}-{}", d, MONTHS[(m - 1) as usize], y)
}

/// 给定 Unix 秒对应的 IMAP 检索日期（UTC），格式如 `22-Dec-2026`。
fn imap_date_from_ts(secs: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    format!("{}-{}-{}", d, MONTHS[(m - 1) as usize], y)
}

// ---------------------------------------------------------------------------
// IMAP 真增量同步（UIDVALIDITY + UID 水位）
// ---------------------------------------------------------------------------
//
// 同步状态以 (account_id, folder) 为单位持久化在 SQLite `folder_sync`：
//   uid_validity  —— 服务器 SELECT 返回值；变化说明 UID 已失效，需清空本地该文件夹重建
//   last_uid      —— 已处理到的最大 UID；下次只拉 UID > last_uid 的新邮件
//
// - 首次同步（无水位）：按邮件 Date 取最新 SYNC_INITIAL_LIMIT 封作为基线，
//   之后以服务器 `UIDNEXT - 1` 作为水位（新到邮件 UID 必然 >= UIDNEXT）。
// - 后续同步：`UID SEARCH ALL` 得到服务器现存 UID 集合 →
//     新邮件 = 集合中 > last_uid 的 UID（只 FETCH 这些，不再重复下载旧邮件正文）；
//     水位之前、却不在集合里的本地 UID = 远端已删除 → 本地同步移除；
//     水位推进到 max(UIDNEXT - 1, 现存最大 UID)；单次最多处理 SYNC_NEW_BATCH_LIMIT 封。
// - 兼容旧行为：UID 顺序不代表收信时间顺序（实测 QQ 邮箱），因此基线仍按 Date 排序挑选。

/// 首次/基线同步拉取的最新邮件封数。
const SYNC_INITIAL_LIMIT: u32 = 30;
/// 单次增量同步最多处理的新 UID 数；更多的留给下一次同步继续（水位只推进到已处理处）。
const SYNC_NEW_BATCH_LIMIT: usize = 500;

/// IMAP 拉取到的一封邮件：服务器 UID + `\Seen` 标志 + 解析结果。
#[derive(Debug, Clone)]
struct FetchedMail {
    uid: u32,
    seen: bool,
    msg: mime::Message,
}

impl FetchedMail {
    fn into_storage(self) -> storage::FetchedMessage {
        storage::FetchedMessage {
            msg: self.msg,
            uid: Some(self.uid),
            seen: Some(self.seen),
        }
    }
}

/// 一次收件箱同步（基线或增量）的网络结果，交给 [`apply_folder_sync`] 落库。
#[derive(Debug)]
struct InboxSyncOutcome {
    uid_validity: Option<u32>,
    /// 同步后已处理到的最大 UID；下次从此值 +1 继续
    last_uid: u32,
    uid_next: Option<u32>,
    /// 是否为首轮/无水位时的基线拉取（按 Date 取最新 N 封）
    baseline: bool,
    /// UIDVALIDITY 变化：调用方需先清空本地该文件夹再重建
    reset: bool,
    mails: Vec<FetchedMail>,
    /// 远端已不存在的本地消息 id
    removed_ids: Vec<i64>,
    /// 取不到正文/解析失败而跳过的邮件数
    failed: usize,
    /// 服务器上 UID → (`\Seen`, `\Flagged`)；增量同步时用于回填其他客户端的已读/星标变化
    server_flags: HashMap<u32, (bool, bool)>,
}

/// 「加载更早邮件」的网络结果。
#[derive(Debug, Default)]
struct OlderOutcome {
    mails: Vec<FetchedMail>,
    failed: usize,
    /// 是否还有更早的候选邮件（本次已取满 limit 时可能为 true，仅作提示）
    has_more: bool,
}

/// 「加载更早邮件」命令返回。
#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct LoadOlderResult {
    fetched: usize,
    added: usize,
    has_more: bool,
    message: String,
}

/// 同步事件载荷（后端主动同步 → 前端刷新 + 提示）。
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct MailSyncedEvent {
    account_id: i64,
    added: usize,
    removed: usize,
    result: SyncResult,
}

/// 一次同步写入本地库后的统计。
#[derive(Debug, Default)]
struct AppliedSync {
    inserted: usize,
    updated: usize,
    removed: usize,
    reset: bool,
    baseline: bool,
    failed: usize,
}

fn join_uids(uids: &[u32]) -> String {
    uids.iter()
        .map(|u| u.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

fn search_uids<S: Read + Write>(
    session: &mut imap::Session<S>,
    criteria: &str,
) -> Result<Vec<u32>, String> {
    let set = session
        .uid_search(criteria)
        .map_err(|e| format!("UID SEARCH {criteria} 失败: {e}"))?;
    let mut v: Vec<u32> = set.into_iter().collect();
    v.sort_unstable();
    Ok(v)
}

/// 按 UID 集合取完整原文 + FLAGS。`BODY.PEEK[]` 只读取正文，
/// **不会**把服务器上的邮件标成 `\Seen`（RFC822/BODY[] 会）。
/// 返回解析成功的邮件（按 UID 升序）与跳过条数。
fn fetch_mails<S: Read + Write>(
    session: &mut imap::Session<S>,
    uids: &[u32],
) -> Result<(Vec<FetchedMail>, usize), String> {
    let mut out: Vec<FetchedMail> = Vec::new();
    let mut failed = 0usize;
    let mut seen_uid: std::collections::HashSet<u32> = std::collections::HashSet::new();
    for chunk in uids.chunks(50) {
        let set = join_uids(chunk);
        let fetched = session
            .uid_fetch(set.as_str(), "(UID FLAGS BODY.PEEK[])")
            .map_err(|e| format!("FETCH 失败: {e}"))?;
        for f in fetched.iter() {
            let Some(uid) = f.uid else { continue };
            if !seen_uid.insert(uid) {
                continue;
            }
            let Some(body) = f.body() else {
                // 搜索与 FETCH 之间被删除/移走：跳过，水位仍会越过它
                failed += 1;
                continue;
            };
            match mime_core::parse(body) {
                Ok(msg) => {
                    let seen = f
                        .flags()
                        .iter()
                        .any(|fl| matches!(fl, imap::types::Flag::Seen));
                    out.push(FetchedMail { uid, seen, msg });
                }
                Err(e) => {
                    failed += 1;
                    log_line("WARN", &format!("解析 UID {uid} 的邮件失败，已跳过: {e}"));
                }
            }
        }
    }
    out.sort_by_key(|m| m.uid);
    Ok((out, failed))
}

/// 在一批候选 UID 里按邮件 `Date` 头倒序挑出最新的 `limit` 封。
///
/// 不能拿 UID 最大的若干封当「最新」：部分邮箱（实测 QQ 邮箱）的 UID 顺序
/// 不等于收信时间顺序，末尾 UID 里可能混着多年前的旧信。
fn pick_latest_by_date<S: Read + Write>(
    session: &mut imap::Session<S>,
    candidates: &[u32],
    limit: usize,
) -> Result<Vec<u32>, String> {
    if candidates.is_empty() {
        return Ok(vec![]);
    }
    let mut dated: Vec<(i64, u32)> = Vec::with_capacity(candidates.len());
    for chunk in candidates.chunks(200) {
        let set = join_uids(chunk);
        let fetched = session
            .uid_fetch(set.as_str(), "(UID BODY.PEEK[HEADER])")
            .map_err(|e| format!("FETCH 邮件头失败: {e}"))?;
        for f in fetched.iter() {
            if let Some(uid) = f.uid {
                let ts = f
                    .header()
                    .and_then(|raw| mime_core::parse(raw).ok())
                    .and_then(|m| m.date_timestamp)
                    .unwrap_or(0);
                dated.push((ts, uid));
            }
        }
    }
    let mut seen: std::collections::HashSet<u32> = dated.iter().map(|(_, u)| *u).collect();
    for u in candidates {
        if seen.insert(*u) {
            dated.push((0, *u));
        }
    }
    dated.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    dated.truncate(limit);
    Ok(dated.into_iter().map(|(_, u)| u).collect())
}

/// 基线同步：`SINCE` 120 天 → 1 年 → ALL 圈定候选，按 Date 取最新 `SYNC_INITIAL_LIMIT` 封；
/// 以 `UIDNEXT - 1`（服务器未给出 UIDNEXT 时取全部 UID 最大值）作为后续增量水位。
fn baseline_sync<S: Read + Write>(
    session: &mut imap::Session<S>,
    mailbox_exists: u32,
    uid_validity: Option<u32>,
    uid_next: Option<u32>,
) -> Result<InboxSyncOutcome, String> {
    let limit = SYNC_INITIAL_LIMIT.max(1) as usize;
    let mut mails: Vec<FetchedMail> = Vec::new();
    let mut failed = 0usize;
    if mailbox_exists > 0 {
        let mut candidates: Vec<u32> = Vec::new();
        for days in [120u64, 365] {
            let q = format!("SINCE {}", imap_date_days_ago(days));
            if let Ok(set) = session.uid_search(q.as_str()) {
                candidates = set.into_iter().collect();
                candidates.sort_unstable();
                if candidates.len() >= limit {
                    break;
                }
            }
        }
        if candidates.len() < limit {
            if let Ok(set) = session.uid_search("ALL") {
                candidates = set.into_iter().collect();
                candidates.sort_unstable();
            }
        }
        if !candidates.is_empty() {
            let chosen = pick_latest_by_date(session, &candidates, limit)?;
            let (fetched, bad) = fetch_mails(session, &chosen)?;
            mails = fetched;
            failed = bad;
        }
    }
    let max_fetched = mails.iter().map(|m| m.uid).max().unwrap_or(0);
    let last_uid = match uid_next {
        Some(n) => n.saturating_sub(1).max(max_fetched),
        None => match search_uids(session, "ALL") {
            Ok(all) => all.last().copied().unwrap_or(0).max(max_fetched),
            Err(_) => max_fetched,
        },
    };
    Ok(InboxSyncOutcome {
        uid_validity,
        last_uid,
        uid_next,
        baseline: true,
        reset: false,
        mails,
        removed_ids: Vec::new(),
        failed,
        server_flags: HashMap::new(),
    })
}

/// 增量同步：`UID SEARCH ALL` 取得服务器现存 UID 集合，
/// 只 FETCH 大于水位的新 UID；不在集合里的本地 UID 视为远端已删除。
fn incremental_sync<S: Read + Write>(
    session: &mut imap::Session<S>,
    prev: &storage::FolderSyncState,
    uid_validity: Option<u32>,
    uid_next: Option<u32>,
    local_uids: &[(i64, u32)],
) -> Result<InboxSyncOutcome, String> {
    let all_uids = search_uids(session, "ALL")?;
    let cursor = prev.last_uid;
    let mut new_uids: Vec<u32> = all_uids.iter().copied().filter(|u| *u > cursor).collect();
    new_uids.sort_unstable();
    let capped = new_uids.len() > SYNC_NEW_BATCH_LIMIT;
    if capped {
        new_uids.truncate(SYNC_NEW_BATCH_LIMIT);
    }
    let (mails, failed) = fetch_mails(session, &new_uids)?;
    let last_uid = if capped {
        // 还有没处理的新 UID：水位只推进到本批最后一封，剩余的下次继续
        new_uids.last().copied().unwrap_or(cursor).max(cursor)
    } else {
        let max_seen = mails
            .iter()
            .map(|m| m.uid)
            .max()
            .unwrap_or(0)
            .max(new_uids.last().copied().unwrap_or(0));
        let max_all = all_uids.last().copied().unwrap_or(0);
        match uid_next {
            Some(n) => n.saturating_sub(1).max(max_seen).max(max_all).max(cursor),
            None => max_seen.max(max_all).max(cursor),
        }
    };
    let server_set: std::collections::HashSet<u32> = all_uids.iter().copied().collect();
    let removed_ids: Vec<i64> = local_uids
        .iter()
        .filter(|(_, uid)| !server_set.contains(uid))
        .map(|(id, _)| *id)
        .collect();
    // 回填已有邮件与其他客户端的 \Seen / \Flagged 变化（新拉取的 UID 也一并查询，落库后统一套用）
    let mut flag_uids: Vec<u32> = local_uids
        .iter()
        .map(|(_, u)| *u)
        .chain(new_uids.iter().copied())
        .collect();
    flag_uids.sort_unstable();
    flag_uids.dedup();
    let server_flags = if flag_uids.is_empty() {
        HashMap::new()
    } else {
        fetch_flags_map(session, &flag_uids)
    };
    Ok(InboxSyncOutcome {
        uid_validity,
        last_uid,
        uid_next,
        baseline: false,
        reset: false,
        mails,
        removed_ids,
        failed,
        server_flags,
    })
}

/// 在已 `SELECT INBOX` 的会话上执行同步：有匹配 UIDVALIDITY 的水位走增量，否则走基线；
/// UIDVALIDITY 变化时标记 `reset`（调用方清空本地文件夹后按基线重建）。
fn sync_selected<S: Read + Write>(
    session: &mut imap::Session<S>,
    mailbox_exists: u32,
    uid_validity: Option<u32>,
    uid_next: Option<u32>,
    prev: Option<&storage::FolderSyncState>,
    local_uids: &[(i64, u32)],
) -> Result<InboxSyncOutcome, String> {
    if let (Some(p), Some(sv)) = (prev, uid_validity) {
        if p.uid_validity == Some(sv) {
            return incremental_sync(session, p, uid_validity, uid_next, local_uids);
        }
    }
    let reset = matches!((prev, uid_validity), (Some(p), Some(sv)) if p.uid_validity.is_some() && p.uid_validity != Some(sv));
    let mut out = baseline_sync(session, mailbox_exists, uid_validity, uid_next)?;
    out.reset = reset;
    if reset {
        // 整体重建：无需再逐条核对远端删除
        out.removed_ids.clear();
    }
    Ok(out)
}

fn fetch_with_session<S: Read + Write>(
    mut session: imap::Session<S>,
    prev: Option<&storage::FolderSyncState>,
    local_uids: &[(i64, u32)],
) -> Result<InboxSyncOutcome, String> {
    let mailbox = match session.select("INBOX") {
        Ok(m) => m,
        Err(e) => {
            let _ = session.logout();
            return Err(format!("SELECT INBOX 失败: {e}"));
        }
    };
    let res = sync_selected(
        &mut session,
        mailbox.exists,
        mailbox.uid_validity,
        mailbox.uid_next,
        prev,
        local_uids,
    );
    let _ = session.logout();
    res
}

fn sync_inbox_imap(
    host: &str,
    port: u16,
    use_tls: bool,
    auth: ImapAuth<'_>,
    prev: Option<&storage::FolderSyncState>,
    local_uids: &[(i64, u32)],
) -> Result<InboxSyncOutcome, String> {
    if use_tls {
        let tls = native_tls::TlsConnector::builder()
            .build()
            .map_err(|e| format!("初始化 TLS 失败: {e}"))?;
        let client = imap::connect((host, port), host, &tls)
            .map_err(|e| format!("连接 {host}:{port} 失败: {e}"))?;
        let session = login_session(client, auth)?;
        fetch_with_session(session, prev, local_uids)
    } else {
        let stream = TcpStream::connect((host, port))
            .map_err(|e| format!("连接 {host}:{port} 失败: {e}"))?;
        let mut client = imap::Client::new(stream);
        client
            .read_greeting()
            .map_err(|e| format!("读取服务器问候失败: {e}"))?;
        let session = login_session(client, auth)?;
        fetch_with_session(session, prev, local_uids)
    }
}

/// 把一次同步结果落库：按需清空重建/移除远端已删消息 → upsert（含 UID、\Seen）→ 保存水位 → 重建对话。
fn apply_folder_sync(
    store: &Store,
    account_id: i64,
    folder: &str,
    outcome: InboxSyncOutcome,
) -> Result<AppliedSync, String> {
    let InboxSyncOutcome {
        uid_validity,
        last_uid,
        uid_next,
        baseline,
        reset,
        mails,
        removed_ids,
        failed,
        server_flags,
    } = outcome;
    let mut removed = 0usize;
    if reset {
        removed = store
            .clear_folder(account_id, folder)
            .map_err(|e| e.to_string())?;
    } else if !removed_ids.is_empty() {
        removed = store
            .delete_messages(&removed_ids)
            .map_err(|e| e.to_string())?;
    }
    let items: Vec<storage::FetchedMessage> = mails.into_iter().map(|f| f.into_storage()).collect();
    let report = store
        .upsert_fetched(account_id, folder, &items)
        .map_err(|e| e.to_string())?;
    // 服务器标志回填：只更新没有本地待回写操作的字段，避免覆盖刚点下的已读/星标
    if !server_flags.is_empty() {
        let pending = store.outbox_pending(account_id).map_err(|e| e.to_string())?;
        let local = store
            .folder_message_uids(account_id, folder)
            .map_err(|e| e.to_string())?;
        for (mid, uid) in local {
            let Some((seen, flagged)) = server_flags.get(&uid).copied() else {
                continue;
            };
            let read = if pending.contains(&(mid, "seen".to_string())) {
                None
            } else {
                Some(seen)
            };
            let star = if pending.contains(&(mid, "starred".to_string())) {
                None
            } else {
                Some(flagged)
            };
            if read.is_some() || star.is_some() {
                store
                    .update_message_flags(mid, read, star)
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    store
        .set_folder_sync(
            account_id,
            folder,
            &storage::FolderSyncState {
                uid_validity,
                last_uid,
                uid_next,
                last_sync_at: now_unix(),
            },
        )
        .map_err(|e| e.to_string())?;
    rebuild_threads(store, account_id)?;
    Ok(AppliedSync {
        inserted: report.inserted,
        updated: report.updated,
        removed,
        reset,
        baseline,
        failed,
    })
}

// ---------------------------------------------------------------------------
// IMAP 双向同步：回写队列（outbox）、加载更早邮件、实时监听（IDLE）
// ---------------------------------------------------------------------------

/// 把对话内的收件箱消息（有服务器 UID）加入回写队列。
fn enqueue_thread_op(store: &Store, thread_id: i64, op: &str, value: &str) -> Result<usize, String> {
    let Some(t) = store.thread(thread_id).map_err(|e| e.to_string())? else {
        return Ok(0);
    };
    let msgs = store.thread_messages(thread_id).map_err(|e| e.to_string())?;
    let mut n = 0usize;
    for m in msgs {
        if m.folder == FOLDER_INBOX && m.uid.is_some() {
            store
                .enqueue_outbox(t.account_id, m.id, op, value)
                .map_err(|e| e.to_string())?;
            n += 1;
        }
    }
    Ok(n)
}

/// 把单条收件箱消息加入回写队列。
fn enqueue_message_op(
    store: &Store,
    message_id: i64,
    op: &str,
    value: &str,
) -> Result<usize, String> {
    let Some(sm) = store.message(message_id).map_err(|e| e.to_string())? else {
        return Ok(0);
    };
    if sm.folder != FOLDER_INBOX || sm.uid.is_none() {
        return Ok(0);
    }
    let Some(account_id) = store.message_account(message_id).map_err(|e| e.to_string())? else {
        return Ok(0);
    };
    store
        .enqueue_outbox(account_id, message_id, op, value)
        .map_err(|e| e.to_string())?;
    Ok(1)
}

/// 服务器上的特殊文件夹（按 LIST 的 special-use 属性或常见名称识别）。
#[derive(Debug, Default, Clone)]
struct SpecialFolders {
    archive: Option<String>,
    trash: Option<String>,
}

fn detect_special_folders<S: Read + Write>(session: &mut imap::Session<S>) -> SpecialFolders {
    let mut out = SpecialFolders::default();
    let Ok(names) = session.list(None, Some("*")) else {
        return out;
    };
    for n in names.iter() {
        let name = n.name().to_string();
        let lower = name.to_ascii_lowercase();
        let leaf = lower.rsplit(['/', '.']).next().unwrap_or(&lower);
        let mut is_trash = matches!(
            leaf,
            "trash" | "deleted" | "deleted messages" | "deleted items" | "已删除" | "垃圾箱" | "垃圾桶"
        );
        let mut is_archive = matches!(
            leaf,
            "archive" | "archives" | "all mail" | "归档" | "存档" | "所有邮件"
        );
        for a in n.attributes() {
            if let imap::types::NameAttribute::Custom(c) = a {
                let l = c.trim_start_matches('\\').to_ascii_lowercase();
                if l == "trash" {
                    is_trash = true;
                } else if l == "archive" || l == "all" {
                    is_archive = true;
                }
            }
            if matches!(a, imap::types::NameAttribute::NoSelect) {
                is_trash = false;
                is_archive = false;
            }
        }
        if is_trash && out.trash.is_none() {
            out.trash = Some(name.clone());
        }
        if is_archive && out.archive.is_none() {
            out.archive = Some(name.clone());
        }
    }
    out
}

/// 按回写队列顺序在服务器执行操作；返回每个 outbox 行的结果。
fn flush_outbox_imap(
    host: &str,
    port: u16,
    use_tls: bool,
    cred: &ImapCred,
    ops: &[storage::OutboxItem],
) -> Result<Vec<(i64, Result<(), String>)>, String> {
    if ops.is_empty() {
        return Ok(Vec::new());
    }
    let mut session = open_imap_session(host, port, use_tls, cred)?;
    let res = (|| -> Result<Vec<(i64, Result<(), String>)>, String> {
        session
            .select("INBOX")
            .map_err(|e| format!("SELECT INBOX 失败: {e}"))?;
        let caps = session
            .capabilities()
            .map_err(|e| format!("读取服务器能力失败: {e}"))?;
        let has_move = caps_has(&caps, "MOVE");
        let has_uidplus = caps_has(&caps, "UIDPLUS");
        let folders = detect_special_folders(&mut session);
        let mut results: Vec<(i64, Result<(), String>)> = Vec::with_capacity(ops.len());
        for op in ops {
            // 没有 UID 的操作无法回写；标志类操作只对仍在收件箱的消息有效。
            // 注意：archive/trash 操作入队后本地 folder 已立刻变为 Archive/Trash，
            // 因此不能按当前 folder 跳过它们（它们表示「把 INBOX 里的该 UID 移走」）。
            if op.uid.is_none() {
                results.push((op.id, Ok(())));
                continue;
            }
            if matches!(op.op.as_str(), "seen" | "starred") && op.folder != FOLDER_INBOX {
                results.push((op.id, Ok(())));
                continue;
            }
            let uid = op.uid.unwrap();
            let set = uid.to_string();
            let r: Result<(), String> = match op.op.as_str() {
                "seen" => {
                    let q = if op.value == "1" {
                        "+FLAGS.SILENT (\\Seen)"
                    } else {
                        "-FLAGS.SILENT (\\Seen)"
                    };
                    session
                        .uid_store(set.as_str(), q)
                        .map(|_| ())
                        .map_err(|e| format!("UID STORE \\Seen 失败: {e}"))
                }
                "starred" => {
                    let q = if op.value == "1" {
                        "+FLAGS.SILENT (\\Flagged)"
                    } else {
                        "-FLAGS.SILENT (\\Flagged)"
                    };
                    session
                        .uid_store(set.as_str(), q)
                        .map(|_| ())
                        .map_err(|e| format!("UID STORE \\Flagged 失败: {e}"))
                }
                "archive" | "trash" => {
                    let (target, label) = if op.op == "archive" {
                        (folders.archive.clone(), "归档")
                    } else {
                        (folders.trash.clone(), "垃圾箱")
                    };
                    match target {
                        None => Err(format!("服务器上找不到{label}文件夹，操作仅保存在本地")),
                        Some(folder) => {
                            let moved = if has_move {
                                session
                                    .uid_mv(set.as_str(), folder.as_str())
                                    .map_err(|e| format!("UID MOVE 到「{folder}」失败: {e}"))
                            } else {
                                session
                                    .uid_copy(set.as_str(), folder.as_str())
                                    .map_err(|e| format!("UID COPY 到「{folder}」失败: {e}"))?;
                                session
                                    .uid_store(set.as_str(), "+FLAGS.SILENT (\\Deleted)")
                                    .map_err(|e| format!("标记 \\Deleted 失败: {e}"))?;
                                if has_uidplus {
                                    session
                                        .uid_expunge(set.as_str())
                                        .map(|_| ())
                                        .map_err(|e| format!("UID EXPUNGE 失败: {e}"))
                                } else {
                                    session
                                        .expunge()
                                        .map(|_| ())
                                        .map_err(|e| format!("EXPUNGE 失败: {e}"))
                                }
                            };
                            moved
                        }
                    }
                }
                other => Err(format!("未知的回写操作: {other}")),
            };
            results.push((op.id, r));
        }
        Ok(results)
    })();
    let _ = session.logout();
    res
}

/// 回写某账号待同步的操作（网络部分在调用线程执行；调用方应处于 blocking 线程）。
fn flush_outbox_for_account(app: &AppHandle, account_id: i64) -> Result<(usize, usize), String> {
    let (account, secret, ops) = {
        let state = app.state::<Mutex<AppState>>();
        let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
        let Some(account) = st.store.account(account_id).map_err(|e| e.to_string())? else {
            return Ok((0, 0));
        };
        let secret = st.store.get_secret(account_id).map_err(|e| e.to_string())?;
        let ops = st.store.outbox_items(account_id).map_err(|e| e.to_string())?;
        (account, secret, ops)
    };
    if ops.is_empty() || account.demo || account.imap_host.trim().is_empty() {
        return Ok((0, 0));
    }
    let (cred, fresh) = prepare_imap_cred(&account, secret)?;
    if let Some(sec) = fresh {
        let state = app.state::<Mutex<AppState>>();
        let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
        st.store.set_secret(account_id, &sec).map_err(|e| e.to_string())?;
    }
    let results = flush_outbox_imap(
        &account.imap_host,
        account.imap_port,
        account.imap_tls,
        &cred,
        &ops,
    )?;
    let mut ok = 0usize;
    let mut failed = 0usize;
    let mut last_err: Option<String> = None;
    {
        let state = app.state::<Mutex<AppState>>();
        let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
        for (id, r) in results {
            match r {
                Ok(()) => {
                    st.store.outbox_done(id).map_err(|e| e.to_string())?;
                    ok += 1;
                }
                Err(e) => {
                    let _ = st.store.outbox_fail(id, &e);
                    failed += 1;
                    last_err = Some(e);
                }
            }
        }
    }
    if failed > 0 {
        log_line(
            "WARN",
            &format!(
                "outbox({account_id}): 回写 {ok} 项成功，{failed} 项失败（下次重试）: {}",
                last_err.unwrap_or_default()
            ),
        );
    } else if ok > 0 {
        log_line("INFO", &format!("outbox({account_id}): 已回写 {ok} 项操作"));
    }
    Ok((ok, failed))
}

/// 后台线程回写待同步操作（不阻塞命令返回）。
fn kick_outbox_flush(app: AppHandle, account_id: i64) {
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(e) = flush_outbox_for_account(&app, account_id) {
            log_line("WARN", &format!("outbox({account_id}): 回写连接失败: {e}"));
        }
    });
}

/// 读取一批 UID 的邮件头并按 Date 解析成时间戳（用于同日「加载更早」筛选）。
fn fetch_header_dates<S: Read + Write>(
    session: &mut imap::Session<S>,
    uids: &[u32],
) -> Result<Vec<(i64, u32)>, String> {
    let mut out = Vec::new();
    for chunk in uids.chunks(200) {
        let set = join_uids(chunk);
        let fetched = session
            .uid_fetch(set.as_str(), "(UID BODY.PEEK[HEADER])")
            .map_err(|e| format!("FETCH 邮件头失败: {e}"))?;
        for f in fetched.iter() {
            if let Some(uid) = f.uid {
                let ts = f
                    .header()
                    .and_then(|raw| mime_core::parse(raw).ok())
                    .and_then(|m| m.date_timestamp)
                    .unwrap_or(0);
                out.push((ts, uid));
            }
        }
    }
    Ok(out)
}

/// 从服务器拉取早于 `oldest_ts` 的 `limit` 封收件箱邮件（按 Date 倒序挑最近的旧邮件）。
fn fetch_older_imap(
    host: &str,
    port: u16,
    use_tls: bool,
    cred: &ImapCred,
    local_uids: &std::collections::HashSet<u32>,
    oldest_ts: i64,
    limit: usize,
) -> Result<OlderOutcome, String> {
    let limit = limit.max(1);
    let mut session = open_imap_session(host, port, use_tls, cred)?;
    let res = (|| -> Result<OlderOutcome, String> {
        session
            .select("INBOX")
            .map_err(|e| format!("SELECT INBOX 失败: {e}"))?;
        let day = imap_date_from_ts(oldest_ts);
        let before = search_uids(&mut session, &format!("BEFORE {day}"))?;
        let cand: Vec<u32> = before
            .into_iter()
            .filter(|u| !local_uids.contains(u))
            .collect();
        let total_before = cand.len();
        let mut chosen = pick_latest_by_date(&mut session, &cand, limit)?;
        let mut has_more = total_before > chosen.len();
        // 同一天里更早的邮件（IMAP BEFORE/ON 只按日期粒度）
        if chosen.len() < limit {
            let on = search_uids(&mut session, &format!("ON {day}")).unwrap_or_default();
            let day_uids: Vec<u32> = on
                .into_iter()
                .filter(|u| !local_uids.contains(u) && !chosen.contains(u))
                .collect();
            if !day_uids.is_empty() {
                let mut dated = fetch_header_dates(&mut session, &day_uids)?;
                dated.retain(|(ts, _)| *ts < oldest_ts);
                dated.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
                let remain = limit - chosen.len();
                if dated.len() > remain {
                    has_more = true;
                }
                for (_, u) in dated.into_iter().take(remain) {
                    chosen.push(u);
                }
            }
        }
        if chosen.is_empty() {
            return Ok(OlderOutcome {
                mails: Vec::new(),
                failed: 0,
                has_more: false,
            });
        }
        let (mails, failed) = fetch_mails(&mut session, &chosen)?;
        Ok(OlderOutcome {
            mails,
            failed,
            has_more,
        })
    })();
    let _ = session.logout();
    res
}

/// 「加载更早邮件」：拉取比当前收件箱最旧一封更早的 30 封并入库（不改增量水位）。
fn load_older_blocking(app: &AppHandle) -> Result<LoadOlderResult, String> {
    let (account, secret, local_uids, oldest_ts) = {
        let state = app.state::<Mutex<AppState>>();
        let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
        let account = st
            .active_account()
            .ok_or_else(|| "当前没有激活的账号".to_string())?;
        if account.demo || account.imap_host.trim().is_empty() {
            return Err("演示账号不支持同步".into());
        }
        let secret = st.store.get_secret(account.id).map_err(|e| e.to_string())?;
        let local_uids = st
            .store
            .folder_message_uids(account.id, FOLDER_INBOX)
            .map_err(|e| e.to_string())?;
        let oldest_ts = st
            .store
            .folder_oldest_timestamp(account.id, FOLDER_INBOX)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "收件箱里还没有邮件，请先同步收件箱".to_string())?;
        (account, secret, local_uids, oldest_ts)
    };
    let (cred, fresh) = prepare_imap_cred(&account, secret)?;
    if let Some(sec) = fresh {
        let state = app.state::<Mutex<AppState>>();
        let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
        st.store.set_secret(account.id, &sec).map_err(|e| e.to_string())?;
    }
    let local_set: std::collections::HashSet<u32> = local_uids.iter().map(|(_, u)| *u).collect();
    let outcome = fetch_older_imap(
        &account.imap_host,
        account.imap_port,
        account.imap_tls,
        &cred,
        &local_set,
        oldest_ts,
        SYNC_INITIAL_LIMIT as usize,
    )?;
    if outcome.mails.is_empty() {
        return Ok(LoadOlderResult {
            fetched: 0,
            added: 0,
            has_more: false,
            message: "没有更早的邮件了".to_string(),
        });
    }
    let items: Vec<storage::FetchedMessage> =
        outcome.mails.into_iter().map(|f| f.into_storage()).collect();
    let fetched = items.len();
    let (added, total, threads) = {
        let state = app.state::<Mutex<AppState>>();
        let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
        let report = st
            .store
            .upsert_fetched(account.id, FOLDER_INBOX, &items)
            .map_err(|e| e.to_string())?;
        rebuild_threads(&st.store, account.id)?;
        let after = st.store.counts(account.id).map_err(|e| e.to_string())?;
        (report.inserted, after.0, after.1)
    };
    let message = format!(
        "已加载更早邮件：拉取 {fetched} 封，新增 {added} 封{}；当前共 {total} 封 / {threads} 个对话",
        if outcome.has_more { "，可能还有更早的邮件" } else { "" }
    );
    log_line("INFO", &format!("load_older_inbox({}): {message}", account.id));
    Ok(LoadOlderResult {
        fetched,
        added,
        has_more: outcome.has_more,
        message,
    })
}

#[tauri::command]
async fn load_older_inbox(app: AppHandle) -> Result<LoadOlderResult, String> {
    let app2 = app.clone();
    tauri::async_runtime::spawn_blocking(move || load_older_blocking(&app2))
        .await
        .map_err(|e| format!("加载更早邮件任务异常: {e}"))?
}

/// 执行一次完整同步（阻塞版本）：回写 outbox → 增量/基线拉取 → 落库 → 通知前端。
/// 手动同步、IDLE 实时同步、托盘菜单与自动同步都走这里。
fn perform_sync_blocking(app: &AppHandle, account_id: Option<i64>) -> Result<SyncResult, String> {
    let (account, secret, prev_state, local_uids) = {
        let state = app.state::<Mutex<AppState>>();
        let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
        let id = account_id
            .or(st.active)
            .ok_or_else(|| "当前没有激活的账号".to_string())?;
        let account = st
            .store
            .account(id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "账号不存在".to_string())?;
        let secret = st.store.get_secret(id).map_err(|e| e.to_string())?;
        let prev_state = st
            .store
            .folder_sync(id, FOLDER_INBOX)
            .map_err(|e| e.to_string())?;
        let local_uids = st
            .store
            .folder_message_uids(id, FOLDER_INBOX)
            .map_err(|e| e.to_string())?;
        (account, secret, prev_state, local_uids)
    };
    if account.demo || account.imap_host.trim().is_empty() {
        return Err("该账号没有配置 IMAP 服务器（演示账号不支持同步）".into());
    }

    // 1) 先处理本地待回写操作（已读/星标/归档/删除）
    let mut outbox_note = String::new();
    match flush_outbox_for_account(app, account.id) {
        Ok((ok, failed)) if ok + failed > 0 => {
            if failed > 0 {
                outbox_note = format!("；本地修改回写 {ok} 项成功、{failed} 项失败（下次重试）");
            }
        }
        Ok(_) => {}
        Err(e) => {
            log_line("WARN", &format!("sync({}): 回写失败: {e}", account.id));
            outbox_note = format!("；本地修改回写失败（稍后重试）：{e}");
        }
    }

    // 2) 网络同步收件箱
    let acc2 = account.clone();
    let (cred, fresh) = prepare_imap_cred(&acc2, secret)?;
    if let Some(sec) = fresh {
        let state = app.state::<Mutex<AppState>>();
        let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
        st.store
            .set_secret(account.id, &sec)
            .map_err(|e| e.to_string())?;
    }
    let outcome = sync_inbox_imap(
        &acc2.imap_host,
        acc2.imap_port,
        acc2.imap_tls,
        cred.auth(),
        prev_state.as_ref(),
        &local_uids,
    )?;

    // 3) 落库
    let state = app.state::<Mutex<AppState>>();
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let id = account.id;
    let applied = apply_folder_sync(&st.store, id, FOLDER_INBOX, outcome)?;
    let after = st.store.counts(id).map_err(|e| e.to_string())?;
    let fetched = applied.inserted + applied.updated;
    let added = applied.inserted;
    let mut message = if applied.reset {
        format!(
            "UIDVALIDITY 变化，已重置收件箱并重建：拉取 {} 封，新增 {} 封",
            fetched, added
        )
    } else if applied.baseline {
        format!("同步完成（已建立增量水位）：拉取 {} 封，新增 {} 封", fetched, added)
    } else {
        match (fetched, applied.removed) {
            (0, 0) => "增量同步完成：没有新邮件".to_string(),
            (n, 0) => format!("增量同步完成：新邮件 {} 封", n),
            (0, r) => format!("增量同步完成：远端已删除 {} 封", r),
            (n, r) => format!("增量同步完成：新邮件 {} 封，远端已删除 {} 封", n, r),
        }
    };
    if applied.failed > 0 {
        message.push_str(&format!("，{} 封无法解析已跳过", applied.failed));
    }
    message.push_str(&outbox_note);
    message.push_str(&format!("；当前共 {} 封 / {} 个对话", after.0, after.1));
    log_line("INFO", &format!("sync_account({id}): {message}"));
    let result = SyncResult {
        fetched,
        added,
        removed: applied.removed,
        reset: applied.reset,
        message_count: after.0,
        thread_count: after.1,
        message,
    };
    drop(st);
    if applied.inserted > 0 || applied.removed > 0 || applied.reset {
        let payload = MailSyncedEvent {
            account_id: id,
            added: applied.inserted,
            removed: applied.removed,
            result: result.clone(),
        };
        let _ = app.emit("mail-synced", &payload);
    }
    Ok(result)
}

/// 连接实时监听用会话（保持具体流类型以支持 IDLE 的读超时设置）。
enum WatchConn {
    Tls(imap::Session<native_tls::TlsStream<TcpStream>>),
    Plain(imap::Session<TcpStream>),
}

fn watch_connect(host: &str, port: u16, use_tls: bool, cred: &ImapCred) -> Result<WatchConn, String> {
    if use_tls {
        let tls = native_tls::TlsConnector::builder()
            .build()
            .map_err(|e| format!("初始化 TLS 失败: {e}"))?;
        let client = imap::connect((host, port), host, &tls)
            .map_err(|e| format!("连接 {host}:{port} 失败: {e}"))?;
        Ok(WatchConn::Tls(login_session(client, cred.auth())?))
    } else {
        let stream = TcpStream::connect((host, port))
            .map_err(|e| format!("连接 {host}:{port} 失败: {e}"))?;
        let mut client = imap::Client::new(stream);
        client
            .read_greeting()
            .map_err(|e| format!("读取服务器问候失败: {e}"))?;
        Ok(WatchConn::Plain(login_session(client, cred.auth())?))
    }
}

fn active_account_is(app: &AppHandle, account_id: i64) -> bool {
    let state = app.state::<Mutex<AppState>>();
    let Ok(st) = state.lock() else {
        return false;
    };
    st.active == Some(account_id)
}

fn account_fingerprint(a: &AccountRow) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{}|{}",
        a.email, a.imap_host, a.imap_port, a.imap_tls, a.smtp_host, a.smtp_port, a.smtp_tls, a.smtp_plain
    )
}

fn account_config_unchanged(app: &AppHandle, account_id: i64, fingerprint: &str) -> bool {
    let state = app.state::<Mutex<AppState>>();
    let Ok(st) = state.lock() else {
        return false;
    };
    match st.store.account(account_id) {
        Ok(Some(a)) => account_fingerprint(&a) == fingerprint,
        _ => false,
    }
}

/// 在已登录的会话上执行 IDLE 监听；不支持 IDLE 的服务器退化为每 60 秒轮询同步。
fn realtime_idle_loop<S>(
    app: &AppHandle,
    account_id: i64,
    fingerprint: &str,
    session: &mut imap::Session<S>,
) -> Result<(), String>
where
    S: Read + Write + imap::extensions::idle::SetReadTimeout,
{
    session
        .select("INBOX")
        .map_err(|e| format!("SELECT INBOX 失败: {e}"))?;
    let caps = session
        .capabilities()
        .map_err(|e| format!("读取服务器能力失败: {e}"))?;
    if !caps_has(&caps, "IDLE") {
        log_line("INFO", "服务器不支持 IMAP IDLE，实时同步改为每 60 秒轮询");
        let _ = session.logout();
        loop {
            std::thread::sleep(Duration::from_secs(60));
            if !active_account_is(app, account_id) || !account_config_unchanged(app, account_id, fingerprint) {
                break;
            }
            if let Err(e) = perform_sync_blocking(app, Some(account_id)) {
                log_line("WARN", &format!("轮询同步失败: {e}"));
            }
        }
        return Ok(());
    }
    log_line("INFO", &format!("实时同步：账号 {account_id} 进入 IMAP IDLE 监听"));
    loop {
        if !active_account_is(app, account_id) || !account_config_unchanged(app, account_id, fingerprint) {
            break;
        }
        let wait_res = {
            let mut handle = session
                .idle()
                .map_err(|e| format!("IDLE 启动失败: {e}"))?;
            handle.set_keepalive(Duration::from_secs(29 * 60));
            // 45 秒超时便于及时检查账号切换/退出；服务器推送新邮件则立即返回
            handle.wait_with_timeout(Duration::from_secs(45))
        };
        match wait_res {
            Ok(imap::extensions::idle::WaitOutcome::TimedOut) => {}
            Ok(imap::extensions::idle::WaitOutcome::MailboxChanged) => {
                log_line("INFO", &format!("IDLE：账号 {account_id} 收件箱发生变化"));
                if let Err(e) = perform_sync_blocking(app, Some(account_id)) {
                    log_line("WARN", &format!("IDLE 触发同步失败: {e}"));
                }
            }
            Err(e) => return Err(format!("IDLE 等待失败: {e}")),
        }
    }
    let _ = session.logout();
    Ok(())
}

fn watch_account_cycle(app: &AppHandle, account: &AccountRow) -> Result<(), String> {
    let secret = {
        let state = app.state::<Mutex<AppState>>();
        let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
        st.store.get_secret(account.id).map_err(|e| e.to_string())?
    };
    let (cred, fresh) = prepare_imap_cred(account, secret)?;
    if let Some(sec) = fresh {
        let state = app.state::<Mutex<AppState>>();
        let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
        st.store
            .set_secret(account.id, &sec)
            .map_err(|e| e.to_string())?;
    }
    let conn = watch_connect(
        &account.imap_host,
        account.imap_port,
        account.imap_tls,
        &cred,
    )?;
    let fp = account_fingerprint(account);
    match conn {
        WatchConn::Tls(mut s) => realtime_idle_loop(app, account.id, &fp, &mut s),
        WatchConn::Plain(mut s) => realtime_idle_loop(app, account.id, &fp, &mut s),
    }
}

/// 后台实时同步线程：监听当前激活账号；切换账号或断线后自动重连。
fn realtime_watcher_loop(app: AppHandle) {
    let mut current_id: Option<i64> = None;
    loop {
        let account = {
            let state = app.state::<Mutex<AppState>>();
            let st = state.lock().ok();
            st.and_then(|st| st.store.account(st.active?).ok().flatten())
        };
        let Some(account) = account.filter(|a| !a.demo && !a.imap_host.trim().is_empty()) else {
            current_id = None;
            std::thread::sleep(Duration::from_secs(5));
            continue;
        };
        if current_id != Some(account.id) {
            current_id = Some(account.id);
            log_line(
                "INFO",
                &format!("实时同步：开始监听账号 {}（{}:{}）", account.id, account.imap_host, account.imap_port),
            );
        }
        if let Err(e) = watch_account_cycle(&app, &account) {
            log_line("WARN", &format!("实时同步连接中断（30 秒后重连）: {e}"));
            std::thread::sleep(Duration::from_secs(30));
        } else {
            std::thread::sleep(Duration::from_secs(3));
        }
    }
}

fn start_realtime_watcher(app: &AppHandle) {
    let handle = app.clone();
    let _ = std::thread::Builder::new()
        .name("mail-realtime".into())
        .spawn(move || realtime_watcher_loop(handle));
}

// ---------------------------------------------------------------------------
// 发送准备与保存
// ---------------------------------------------------------------------------

struct PreparedSend {
    account_id: i64,
    smtp: mail_send::SmtpConfig,
    draft: mail_send::ComposeDraft,
}

struct SentMail {
    raw: Vec<u8>,
    message_id: String,
    to: Vec<String>,
    cc: Vec<String>,
    subject: String,
}

fn smtp_config_for(
    account: &AccountRow,
    secret: Option<&Secret>,
) -> Result<mail_send::SmtpConfig, String> {
    if account.smtp_host.trim().is_empty() {
        return Err("该账号未配置 SMTP 服务器，无法发送".into());
    }
    let tls = if account.smtp_plain {
        mail_send::TlsMode::None
    } else if account.smtp_port == 465 {
        mail_send::TlsMode::Wrapper
    } else {
        mail_send::TlsMode::StartTls
    };
    let auth = if account.demo || account.auth_kind == "none" {
        mail_send::SmtpAuth::None
    } else if account.auth_kind == "oauth2" {
        let token = secret
            .and_then(|s| s.access_token.clone())
            .filter(|t| !t.is_empty())
            .ok_or_else(|| "OAuth2 账号缺少 access_token，请重新授权".to_string())?;
        mail_send::SmtpAuth::XOAuth2 {
            user: account.email.clone(),
            access_token: token,
        }
    } else {
        let pass = secret
            .and_then(|s| s.password.clone())
            .filter(|p| !p.is_empty())
            .ok_or_else(|| "账号缺少密码/授权码".to_string())?;
        mail_send::SmtpAuth::Password {
            user: account.email.clone(),
            pass,
        }
    };
    Ok(mail_send::SmtpConfig {
        host: account.smtp_host.clone(),
        port: account.smtp_port,
        tls,
        auth,
        timeout_secs: 30,
    })
}

/// 用 refresh_token 刷新 access_token（账号 auth_kind=oauth2）。
fn refresh_secret_for(
    account: &AccountRow,
    secret: Option<Secret>,
) -> Result<Secret, String> {
    let mut sec = secret.unwrap_or_default();
    let rt = sec
        .refresh_token
        .clone()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "缺少 refresh_token，请重新授权".to_string())?;
    if account.oauth_token_endpoint.trim().is_empty() {
        return Err("缺少 OAuth2 令牌端点".into());
    }
    let cfg = oauth2::OAuthConfig {
        auth_endpoint: String::new(),
        token_endpoint: account.oauth_token_endpoint.clone(),
        client_id: account.oauth_client_id.clone(),
        client_secret: sec.client_secret.clone(),
        scopes: vec![],
        extra_auth_params: vec![],
    };
    let ts = oauth2::refresh_access_token(&cfg, &rt)?;
    sec.access_token = Some(ts.access_token);
    sec.access_token_expires_at = ts.expires_at;
    if let Some(r) = ts.refresh_token {
        sec.refresh_token = Some(r);
    }
    Ok(sec)
}

fn prepare_send(st: &AppState, input: &SendInput) -> Result<PreparedSend, String> {
    let account_id = input
        .account_id
        .or(st.active)
        .ok_or_else(|| "当前没有激活的账号".to_string())?;
    let account = st
        .store
        .account(account_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "账号不存在".to_string())?;
    let kind = mail_send::ComposeKind::parse(&input.kind)
        .ok_or_else(|| format!("未知的撰写类型: {}", input.kind))?;

    let orig: Option<StoredMessage> = match kind {
        mail_send::ComposeKind::New => None,
        _ => {
            let idx = input
                .reply_to
                .ok_or_else(|| "缺少被回复/转发的原消息".to_string())?;
            Some(
                st.store
                    .message(idx)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "原消息不存在".to_string())?,
            )
        }
    };

    let mut quoted_text: Option<String> = None;
    let mut in_reply_to: Option<String> = None;
    let mut references: Vec<String> = Vec::new();
    if let Some(o) = &orig {
        match kind {
            mail_send::ComposeKind::Reply | mail_send::ComposeKind::ReplyAll => {
                quoted_text = Some(mail_send::quote_for_reply(&o.msg));
                let (irt, refs) = mail_send::reply_thread_headers(&o.msg);
                in_reply_to = irt;
                references = refs;
            }
            mail_send::ComposeKind::Forward => {
                quoted_text = Some(mail_send::quote_for_forward(&o.msg));
            }
            mail_send::ComposeKind::New => {}
        }
    }

    let mut to = input.to.clone();
    let mut cc = input.cc.clone();
    if to.is_empty() && cc.is_empty() {
        if let Some(o) = &orig {
            if matches!(
                kind,
                mail_send::ComposeKind::Reply | mail_send::ComposeKind::ReplyAll
            ) {
                let (t, c) = mail_send::reply_recipients(kind, &o.msg, &account.email);
                to = t;
                cc = c;
            }
        }
    }

    let subject = if input.subject.trim().is_empty() {
        match (kind, &orig) {
            (mail_send::ComposeKind::Reply | mail_send::ComposeKind::ReplyAll, Some(o)) => {
                mail_send::reply_subject(o.msg.subject.as_deref())
            }
            (mail_send::ComposeKind::Forward, Some(o)) => {
                mail_send::forward_subject(o.msg.subject.as_deref())
            }
            _ => String::new(),
        }
    } else {
        input.subject.clone()
    };

    let mut attachments = Vec::with_capacity(input.attachments.len());
    for a in &input.attachments {
        let data = base64::engine::general_purpose::STANDARD
            .decode(a.base64.trim())
            .map_err(|e| format!("附件 {} 的 base64 无效: {e}", a.filename))?;
        let content_type = if a.content_type.trim().is_empty() {
            guess_content_type(&a.filename)
        } else {
            a.content_type.clone()
        };
        attachments.push(mail_send::AttachmentInput {
            filename: a.filename.clone(),
            content_type,
            data,
        });
    }
    // 转发兜底：若调用方没带原附件（如直接调用后端），自动补上原邮件的非内嵌附件
    if kind == mail_send::ComposeKind::Forward && attachments.is_empty() {
        if let Some(o) = &orig {
            for (idx, a) in o.attachments.iter().enumerate() {
                if a.is_inline && a.filename.is_none() {
                    continue;
                }
                if let Ok(bytes) = st.store.attachment_bytes(a.id) {
                    attachments.push(mail_send::AttachmentInput {
                        filename: a
                            .filename
                            .clone()
                            .unwrap_or_else(|| format!("附件{}", idx + 1)),
                        content_type: a.content_type.clone(),
                        data: bytes,
                    });
                }
            }
        }
    }
    if attachments.len() > 20 {
        return Err("附件数量过多（最多 20 个）".into());
    }
    let total_att_bytes: usize = attachments.iter().map(|a| a.data.len()).sum();
    if total_att_bytes > 25 * 1024 * 1024 {
        return Err("附件总大小超过 25MB 上限".into());
    }

    let mut secret = st.store.get_secret(account_id).map_err(|e| e.to_string())?;
    if account.auth_kind == "oauth2" {
        let need_refresh = match &secret {
            Some(s) => {
                s.access_token.as_deref().unwrap_or("").is_empty()
                    || s.access_token_expires_at
                        .map(|e| e <= now_unix() + 60)
                        .unwrap_or(true)
            }
            None => true,
        };
        if need_refresh {
            let fresh = refresh_secret_for(&account, secret)?;
            st.store
                .set_secret(account_id, &fresh)
                .map_err(|e| e.to_string())?;
            secret = Some(fresh);
        }
    }
    let smtp = smtp_config_for(&account, secret.as_ref())?;

    let draft = mail_send::ComposeDraft {
        from_name: Some(account.display_name.clone()),
        from_email: account.email.clone(),
        to,
        cc,
        bcc: input.bcc.clone(),
        subject,
        body: input.body.clone(),
        quoted_text,
        attachments,
        in_reply_to,
        references,
        message_id: None,
    };

    Ok(PreparedSend {
        account_id,
        smtp,
        draft,
    })
}

/// 把发送出去的原始邮件保存为已发送并重新归并，返回 (saved_id, thread_id)。
fn save_sent_to_store(
    store: &Store,
    account_id: i64,
    raw: &[u8],
) -> Result<(i64, Option<i64>), String> {
    let parsed = mime_core::parse(raw).map_err(|e| format!("解析已发送邮件失败: {e}"))?;
    let ids = store
        .upsert_messages(account_id, FOLDER_SENT, &[parsed])
        .map_err(|e| e.to_string())?;
    let saved_id = *ids.first().ok_or_else(|| "保存已发送邮件失败".to_string())?;
    rebuild_threads(store, account_id)?;
    let tid = store
        .thread_of_message(saved_id)
        .map_err(|e| e.to_string())?;
    Ok((saved_id, tid))
}

// ---------------------------------------------------------------------------
// OAuth2 回调监听
// ---------------------------------------------------------------------------

fn poll_flow(flow: &mut OAuthFlow) -> OAuthPollResult {
    if let Some(err) = &flow.error {
        return OAuthPollResult {
            status: "error".into(),
            error: Some(err.clone()),
        };
    }
    if flow.code.is_some() {
        return OAuthPollResult {
            status: "ready".into(),
            error: None,
        };
    }
    match flow.listener.accept() {
        Ok((mut stream, _)) => {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let first = req.lines().next().unwrap_or("").to_string();
            let ok = first.starts_with("GET /callback");
            let query = first
                .split_whitespace()
                .nth(1)
                .and_then(|p| p.split_once('?'))
                .map(|(_, q)| q)
                .unwrap_or("");
            let params = parse_query(query);
            let mut body = "授权已完成，可以关闭此页面并返回应用。".to_string();
            let mut status_line = "HTTP/1.1 200 OK";
            if !ok {
                body = "无效回调".into();
                status_line = "HTTP/1.1 404 Not Found";
            } else if let Some(e) = params.get("error") {
                flow.error = Some(format!("授权被拒绝或失败: {e}"));
                body = format!("授权失败: {e}");
            } else if params.get("state") != Some(&flow.state) {
                flow.error = Some("state 不匹配，疑似 CSRF，已拒绝".into());
                body = "state 不匹配".into();
                status_line = "HTTP/1.1 400 Bad Request";
            } else if let Some(code) = params.get("code").filter(|c| !c.is_empty()) {
                flow.code = Some(code.clone());
            }
            let html = format!(
                "<!doctype html><meta charset=\"utf-8\"><title>OAuth2 授权</title><body style=\"font-family:system-ui;padding:40px\"><h2>{body}</h2></body>"
            );
            let resp = format!(
                "{status_line}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                html.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        Err(e) => {
            flow.error = Some(format!("回调监听失败: {e}"));
        }
    }
    if let Some(err) = &flow.error {
        OAuthPollResult {
            status: "error".into(),
            error: Some(err.clone()),
        }
    } else if flow.code.is_some() {
        OAuthPollResult {
            status: "ready".into(),
            error: None,
        }
    } else {
        OAuthPollResult {
            status: "pending".into(),
            error: None,
        }
    }
}

fn open_browser(url: &str) {
    #[cfg(windows)]
    {
        // 用 ShellExecuteW 直接交给系统默认浏览器：避免 `cmd /C start` 把 URL 中的 `&` 当作命令分隔符
        // （否则授权 URL 的 query 参数会被截断，只剩第一个参数）。
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "shell32")]
        extern "system" {
            fn ShellExecuteW(
                hwnd: *mut std::ffi::c_void,
                lp_operation: *const u16,
                lp_file: *const u16,
                lp_parameters: *const u16,
                lp_directory: *const u16,
                n_show_cmd: i32,
            ) -> *mut std::ffi::c_void;
        }
        let wide = |s: &str| -> Vec<u16> {
            OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
        };
        let op = wide("open");
        let file = wide(url);
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
            );
        }
    }
    #[cfg(not(windows))]
    {
        let _ = url;
    }
}

/// 允许交给系统打开的外链方案（与 HTML 清洗器允许的 href 一致）。
/// 其余方案（`javascript:` / `file:` / 自定义协议等）一律拒绝。
fn is_openable_external(url: &str) -> bool {
    let t = url.trim();
    if t.is_empty() || t.chars().any(|c| c.is_control()) {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    ["http://", "https://", "mailto:", "tel:"]
        .iter()
        .any(|p| lower.starts_with(p))
}

// ---------------------------------------------------------------------------
// S3 辅助：日志
// ---------------------------------------------------------------------------

static LOG_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// 追加一行应用日志（`<data_dir>/logs/app.log`）；未初始化时静默忽略。
fn log_line(level: &str, msg: &str) {
    if let Some(p) = LOG_PATH.get() {
        // 日志轮转：单文件超过 2MB 时改名 app.log.1（只保留 1 个历史文件）
        const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;
        if let Ok(meta) = std::fs::metadata(p) {
            if meta.len() > MAX_LOG_BYTES {
                let mut old = p.clone();
                old.set_file_name("app.log.1");
                let _ = std::fs::remove_file(&old);
                let _ = std::fs::rename(p, &old);
            }
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "[{}] [{}] {}", now_unix(), level, msg);
        }
    }
}

/// 初始化文件日志与 panic 钩子，返回日志文件路径。
fn init_logging(data_dir: &std::path::Path) -> PathBuf {
    let dir = data_dir.join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("app.log");
    let _ = LOG_PATH.set(path.clone());
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log_line("PANIC", &format!("{info}"));
        default_hook(info);
    }));
    log_line(
        "INFO",
        &format!(
            "启动 mail-desktop v{} 数据目录 {} (sqlite {})",
            env!("CARGO_PKG_VERSION"),
            data_dir.display(),
            storage::sqlite_version()
        ),
    );
    path
}

// ---------------------------------------------------------------------------
// S3 辅助：设置
// ---------------------------------------------------------------------------

const GITHUB_URL: &str = "https://github.com/YangFan666366/MailThread";

fn parse_u32_setting(v: Option<String>, default: u32) -> u32 {
    v.and_then(|x| x.trim().parse::<u32>().ok()).unwrap_or(default)
}

fn settings_view(st: &AppState) -> Result<SettingsView, String> {
    let all = st.store.all_settings().map_err(|e| e.to_string())?;
    let get = |k: &str| all.get(k).cloned();
    let theme = match get("theme").as_deref() {
        Some("dark") => "dark".to_string(),
        _ => "light".to_string(),
    };
    let remote_images = match get("remote_images").as_deref() {
        Some("allow") => "allow".to_string(),
        _ => "block".to_string(),
    };
    let sync_interval_min = parse_u32_setting(get("sync_interval_min"), 15).min(1440);
    let signature = get("signature").unwrap_or_default();
    let remote_allow_senders: Vec<String> = get("remote_allow_senders")
        .and_then(|v| serde_json::from_str::<Vec<String>>(&v).ok())
        .unwrap_or_default();
    let translate_enabled = get("translate_enabled").as_deref() == Some("1");
    let translate_target_lang = match get("translate_target_lang").as_deref() {
        Some("zh") | None => "zh".to_string(),
        Some(v) => v.to_string(),
    };
    let html_night_soften = get("html_night_soften").as_deref() == Some("1");
    let root = st.store.root().to_path_buf();
    let db_path = root.join("mail.db");
    let db_size_bytes = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
    Ok(SettingsView {
        theme,
        remote_images,
        sync_interval_min,
        signature,
        remote_allow_senders,
        translate_enabled,
        translate_target_lang,
        html_night_soften,
        data_dir: root.display().to_string(),
        db_path: db_path.display().to_string(),
        db_size_bytes,
        log_path: LOG_PATH
            .get()
            .cloned()
            .unwrap_or_else(|| root.join("logs").join("app.log"))
            .display()
            .to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        license: "MIT".to_string(),
        github_url: GITHUB_URL.to_string(),
    })
}

/// 校验并规范化远程图片发件人白名单：小写、去重、限制条目数。
/// 允许的形式：完整地址 `a@b.com`、域 `@b.com`、域名 `b.com`。
fn normalize_sender_allowlist(list: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for raw in list {
        let s = raw.trim().to_ascii_lowercase();
        if s.is_empty() {
            continue;
        }
        if s.len() > 254
            || s.chars().any(|c| c.is_whitespace() || c.is_control())
            || s.matches('@').count() > 1
        {
            return Err(format!("发件人白名单条目无效: {raw}"));
        }
        let (local, domain) = if let Some(at) = s.find('@') {
            (s[..at].to_string(), s[at + 1..].to_string())
        } else {
            (String::new(), s.trim_start_matches('@').to_string())
        };
        if !domain.contains('.') || domain.starts_with('.') || domain.ends_with('.') {
            return Err(format!("发件人白名单条目无效: {raw}"));
        }
        let entry = if local.is_empty() {
            format!("@{domain}")
        } else {
            format!("{local}@{domain}")
        };
        if !out.contains(&entry) {
            out.push(entry);
        }
    }
    if out.len() > 200 {
        return Err("发件人白名单最多 200 条".into());
    }
    Ok(out)
}

fn apply_settings_update(st: &AppState, upd: &SettingsUpdate) -> Result<SettingsView, String> {
    if let Some(theme) = &upd.theme {
        if theme != "light" && theme != "dark" {
            return Err("外观只支持 light / dark".into());
        }
        st.store.set_setting("theme", theme).map_err(|e| e.to_string())?;
    }
    if let Some(ri) = &upd.remote_images {
        if ri != "block" && ri != "allow" {
            return Err("远程图片策略只支持 block / allow".into());
        }
        st.store.set_setting("remote_images", ri).map_err(|e| e.to_string())?;
    }
    if let Some(min) = upd.sync_interval_min {
        if min > 1440 {
            return Err("同步频率需在 0–1440 分钟之间（0 表示关闭自动同步）".into());
        }
        st.store
            .set_setting("sync_interval_min", &min.to_string())
            .map_err(|e| e.to_string())?;
    }
    if let Some(sig) = &upd.signature {
        if sig.chars().count() > 2000 {
            return Err("签名过长（最多 2000 字符）".into());
        }
        st.store.set_setting("signature", sig).map_err(|e| e.to_string())?;
    }
    if let Some(list) = &upd.remote_allow_senders {
        let norm = normalize_sender_allowlist(list)?;
        let json = serde_json::to_string(&norm).map_err(|e| e.to_string())?;
        st.store
            .set_setting("remote_allow_senders", &json)
            .map_err(|e| e.to_string())?;
    }
    if let Some(enabled) = upd.translate_enabled {
        st.store
            .set_setting("translate_enabled", if enabled { "1" } else { "0" })
            .map_err(|e| e.to_string())?;
    }
    if let Some(lang) = &upd.translate_target_lang {
        if lang != "zh" {
            return Err("当前仅支持翻译成简体中文（zh）".into());
        }
        st.store
            .set_setting("translate_target_lang", lang)
            .map_err(|e| e.to_string())?;
    }
    if let Some(v) = upd.html_night_soften {
        st.store
            .set_setting("html_night_soften", if v { "1" } else { "0" })
            .map_err(|e| e.to_string())?;
    }
    log_line("INFO", "设置已更新");
    settings_view(st)
}

// ---------------------------------------------------------------------------
// S3 辅助：搜索 / 传统视图 / 草稿
// ---------------------------------------------------------------------------

/// 公历 (y, m, d) → 自 1970-01-01 起的天数（Howard Hinnant 算法）。
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// 解析 `YYYY-MM-DD` 为当天 UTC 00:00 的 Unix 秒。
fn parse_ymd_utc(s: &str) -> Option<i64> {
    let mut it = s.trim().split('-');
    let y: i64 = it.next()?.parse().ok()?;
    let m: u32 = it.next()?.parse().ok()?;
    let d: u32 = it.next()?.parse().ok()?;
    if it.next().is_some() || !(1970..=2200).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some(days_from_civil(y, m, d) * 86_400)
}

/// 按空白切分搜索词（支持双引号包裹的短语）。
fn split_search_tokens(q: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    for ch in q.chars() {
        match ch {
            '"' => in_quote = !in_quote,
            c if c.is_whitespace() && !in_quote => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// 把查询串解析为结构化过滤条件：
/// `from:` `subject:` `has:attachment` `is:unread` `is:read` `is:starred` `before:YYYY-MM-DD` `after:YYYY-MM-DD`，
/// 其余词作为自由文本全文检索。
fn parse_search_query(query: &str) -> storage::SearchFilter {
    let mut f = storage::SearchFilter::default();
    let mut words: Vec<String> = Vec::new();
    for tok in split_search_tokens(query) {
        let mut handled = true;
        if let Some((k, v)) = tok.split_once(':') {
            let key = k.to_ascii_lowercase();
            let val = v.trim();
            match key.as_str() {
                "from" if !val.is_empty() => f.from = Some(val.to_lowercase()),
                "subject" if !val.is_empty() => f.subject = Some(val.to_string()),
                "has" if val.eq_ignore_ascii_case("attachment") || val.eq_ignore_ascii_case("attachments") => {
                    f.has_attachment = true;
                }
                "is" => match val.to_ascii_lowercase().as_str() {
                    "unread" => f.unread = Some(true),
                    "read" => f.unread = Some(false),
                    "starred" => f.starred = Some(true),
                    _ => handled = false,
                },
                "before" => match parse_ymd_utc(val) {
                    Some(ts) => f.before = Some(ts),
                    None => handled = false,
                },
                "after" => match parse_ymd_utc(val) {
                    Some(ts) => f.after = Some(ts),
                    None => handled = false,
                },
                _ => handled = false,
            }
        } else {
            handled = false;
        }
        if !handled {
            words.push(tok);
        }
    }
    f.text = words.join(" ");
    f
}

fn do_search(
    st: &AppState,
    query: &str,
    limit: Option<usize>,
) -> Result<Vec<storage::SearchHit>, String> {
    let Some(account_id) = st.active else {
        return Ok(vec![]);
    };
    let q = query.trim();
    if q.is_empty() {
        return Ok(vec![]);
    }
    let f = parse_search_query(q);
    if f.is_empty() {
        return Ok(vec![]);
    }
    let structured = f.from.is_some()
        || f.subject.is_some()
        || f.has_attachment
        || f.unread.is_some()
        || f.starred.is_some()
        || f.before.is_some()
        || f.after.is_some();
    if !structured && f.text.chars().count() >= 1 {
        return st
            .store
            .search(account_id, &f.text, limit.unwrap_or(50))
            .map_err(|e| e.to_string());
    }
    st.store
        .search_filtered(account_id, &f, limit.unwrap_or(50))
        .map_err(|e| e.to_string())
}

fn do_list_messages(st: &AppState, folder: &str) -> Result<Vec<MessageSummary>, String> {
    let Some(account_id) = st.active else {
        return Ok(vec![]);
    };
    let me = st
        .store
        .account(account_id)
        .map_err(|e| e.to_string())?
        .map(|a| a.email.to_lowercase())
        .unwrap_or_default();
    let msgs = st
        .store
        .folder_messages(account_id, folder)
        .map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(msgs.len());
    for sm in msgs {
        let m = &sm.msg;
        let from = m.from.first();
        let snippet_src = {
            let s = quoting::strip_quotes(&plain_body(m));
            if !s.new_content.trim().is_empty() {
                s.new_content
            } else {
                s.quoted_content
            }
        };
        let snippet: String = collapse_ws(&snippet_src).chars().take(100).collect();
        out.push(MessageSummary {
            id: sm.id,
            thread_id: sm.thread_id,
            subject: m.subject.clone().unwrap_or_default(),
            from_name: from.and_then(|a| a.name.clone()),
            from_address: from.map(|a| a.address.clone()).unwrap_or_default(),
            to: m.to.iter().map(fmt_addr).collect(),
            date: m.date.clone(),
            date_timestamp: m.date_timestamp,
            folder: sm.folder.clone(),
            snippet,
            is_read: sm.is_read,
            is_starred: sm.is_starred,
            has_attachments: !sm.attachments.is_empty(),
            is_me: m.from.iter().any(|a| a.address.eq_ignore_ascii_case(&me)),
        });
    }
    Ok(out)
}

fn do_get_message(st: &AppState, id: i64) -> Result<MessageDetail, String> {
    let sm = st
        .store
        .message(id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "消息不存在".to_string())?;
    let account_id = st
        .store
        .message_account(id)
        .map_err(|e| e.to_string())?
        .or(st.active);
    let me = match account_id {
        Some(aid) => st
            .store
            .account(aid)
            .map_err(|e| e.to_string())?
            .map(|a| a.email.to_lowercase())
            .unwrap_or_default(),
        None => String::new(),
    };
    // 打开即标为已读（与传统客户端一致；可再「标为未读」）
    st.store
        .set_message_read(id, true)
        .map_err(|e| e.to_string())?;
    let _ = enqueue_message_op(&st.store, id, "seen", "1");
    let m = &sm.msg;
    let from = m.from.first().cloned().unwrap_or(mime::EmailAddress {
        name: None,
        address: String::new(),
    });
    let text = plain_body(m);
    let cid_map = build_cid_map(&st.store, &sm.attachments);
    let (html_blocked, html_remote) =
        html_documents_with_cid(m.body_html.as_deref(), &cid_map);
    let stripped = quoting::strip_quotes(&text);
    let attachments = sm
        .attachments
        .iter()
        .enumerate()
        .map(|(i, a)| AttachmentView {
            index: i,
            filename: a.filename.clone(),
            content_type: a.content_type.clone(),
            size: a.size,
            is_inline: a.is_inline,
            content_id: a.content_id.clone(),
        })
        .collect();
    Ok(MessageDetail {
        id: sm.id,
        thread_id: sm.thread_id,
        message_id: m.message_id.clone(),
        subject: m.subject.clone(),
        from_name: from.name.clone(),
        from_address: from.address.clone(),
        from_display: fmt_addr(&from),
        to: m.to.iter().map(fmt_addr).collect(),
        cc: m.cc.iter().map(fmt_addr).collect(),
        bcc: m.bcc.iter().map(fmt_addr).collect(),
        date: m.date.clone(),
        date_timestamp: m.date_timestamp,
        folder: sm.folder.clone(),
        is_read: true,
        is_starred: sm.is_starred,
        is_me: m.from.iter().any(|a| a.address.eq_ignore_ascii_case(&me)),
        body_text: text,
        html_blocked,
        html_remote,
        attachments,
        has_quoted: stripped.has_quoted,
    })
}

fn draft_to_view(store: &Store, row: &DraftRow) -> Result<DraftView, String> {
    let metas = store.draft_attachments(row.id).map_err(|e| e.to_string())?;
    let mut attachments = Vec::with_capacity(metas.len());
    for meta in metas {
        let bytes = store
            .read_draft_attachment(&meta.local_path)
            .map_err(|e| e.to_string())?;
        attachments.push(DraftAttachment {
            filename: meta.filename,
            content_type: meta.content_type,
            base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        });
    }
    Ok(DraftView {
        id: row.id,
        kind: row.kind.clone(),
        reply_to: row.reply_to,
        to: row.to.clone(),
        cc: row.cc.clone(),
        bcc: row.bcc.clone(),
        subject: row.subject.clone(),
        body: row.body.clone(),
        attachments,
        updated_at: row.updated_at,
    })
}

fn do_save_draft(st: &AppState, input: &DraftInput) -> Result<DraftView, String> {
    let account = st
        .active_account()
        .ok_or_else(|| "当前没有激活的账号".to_string())?;
    let kind = match input.kind.trim() {
        "new" => "new",
        "reply" => "reply",
        "replyAll" => "replyAll",
        "forward" => "forward",
        other => return Err(format!("未知的草稿类型: {other}")),
    };
    if let Some(rid) = input.reply_to {
        if st
            .store
            .message(rid)
            .map_err(|e| e.to_string())?
            .is_none()
        {
            return Err("引用的原消息不存在".into());
        }
    }
    if input.attachments.len() > 20 {
        return Err("附件数量过多（最多 20 个）".into());
    }
    let mut atts: Vec<storage::DraftAttachmentInput> =
        Vec::with_capacity(input.attachments.len());
    let mut total_bytes = 0usize;
    for a in &input.attachments {
        let name = a.filename.trim();
        if name.is_empty() {
            return Err("附件缺少文件名".into());
        }
        let data = base64::engine::general_purpose::STANDARD
            .decode(a.base64.trim())
            .map_err(|e| format!("附件 {name} 的 base64 无效: {e}"))?;
        total_bytes += data.len();
        if total_bytes > 25 * 1024 * 1024 {
            return Err("草稿附件总大小超过 25MB 上限".into());
        }
        atts.push(storage::DraftAttachmentInput {
            filename: name.to_string(),
            content_type: if a.content_type.trim().is_empty() {
                guess_content_type(name)
            } else {
                a.content_type.clone()
            },
            data,
        });
    }
    let row = DraftRow {
        id: input.id.unwrap_or(0),
        account_id: account.id,
        kind: kind.to_string(),
        reply_to: input.reply_to,
        to: input.to.clone(),
        cc: input.cc.clone(),
        bcc: input.bcc.clone(),
        subject: input.subject.clone(),
        body: input.body.clone(),
        updated_at: 0,
    };
    if row.id > 0 {
        let existing = st
            .store
            .draft(row.id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "草稿不存在".to_string())?;
        if existing.account_id != account.id {
            return Err("草稿不属于当前账号".into());
        }
    }
    // 附件字节写入 <root>/draft-attachments/... 文件；SQLite 只存元数据
    let id = st
        .store
        .save_draft_with_attachments(&row, &atts)
        .map_err(|e| e.to_string())?;
    let saved = st
        .store
        .draft(id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "草稿保存失败".to_string())?;
    draft_to_view(&st.store, &saved)
}

fn do_list_drafts(st: &AppState) -> Result<Vec<DraftSummary>, String> {
    let Some(account_id) = st.active else {
        return Ok(vec![]);
    };
    let rows = st.store.drafts(account_id).map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(rows.len());
    for r in &rows {
        let snippet: String = collapse_ws(&r.body).chars().take(80).collect();
        let att_count = st
            .store
            .draft_attachments(r.id)
            .map_err(|e| e.to_string())?
            .len();
        out.push(DraftSummary {
            id: r.id,
            kind: r.kind.clone(),
            reply_to: r.reply_to,
            to: r.to.clone(),
            cc: r.cc.clone(),
            subject: r.subject.clone(),
            snippet,
            attachment_count: att_count,
            updated_at: r.updated_at,
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Tauri 命令：账号
// ---------------------------------------------------------------------------

#[tauri::command]
fn detect_provider(email: String) -> ProviderInfo {
    detect_impl(&email)
}

#[tauri::command]
fn list_accounts(state: State<'_, Mutex<AppState>>) -> Result<Vec<AccountInfo>, String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let rows = st.store.accounts().map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(rows.len());
    for r in &rows {
        out.push(account_info(&st, r)?);
    }
    Ok(out)
}

#[tauri::command]
fn switch_account(state: State<'_, Mutex<AppState>>, id: i64) -> Result<(), String> {
    let mut st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    if st.store.account(id).map_err(|e| e.to_string())?.is_none() {
        return Err("账号不存在".into());
    }
    st.active = Some(id);
    Ok(())
}

#[tauri::command]
fn delete_account(state: State<'_, Mutex<AppState>>, id: i64) -> Result<(), String> {
    let mut st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    st.store.delete_account(id).map_err(|e| e.to_string())?;
    if st.active == Some(id) {
        st.active = st
            .store
            .accounts()
            .map_err(|e| e.to_string())?
            .last()
            .map(|a| a.id);
    }
    Ok(())
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct UpdateAccountInput {
    id: i64,
    email: String,
    display_name: String,
    #[serde(default)]
    signature: String,
    imap_host: String,
    imap_port: u16,
    tls: bool,
    smtp_host: String,
    smtp_port: u16,
    smtp_tls: bool,
    smtp_plain: bool,
    /// 留空表示不修改密码/授权码
    #[serde(default)]
    password: Option<String>,
}

/// 编辑账号：显示名、账号级签名、IMAP/SMTP 服务器配置，以及可选的密码/授权码更新。
#[tauri::command]
fn update_account(
    state: State<'_, Mutex<AppState>>,
    input: UpdateAccountInput,
) -> Result<AccountInfo, String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let mut row = st
        .store
        .account(input.id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "账号不存在".to_string())?;
    let email = input.email.trim();
    if !email.contains('@') || email.len() < 3 {
        return Err("邮箱地址格式不正确".into());
    }
    let imap_host = input.imap_host.trim();
    let smtp_host = input.smtp_host.trim();
    if imap_host.is_empty() {
        return Err("IMAP 服务器不能为空".into());
    }
    if smtp_host.is_empty() {
        return Err("SMTP 服务器不能为空".into());
    }
    if input.imap_port == 0 || input.smtp_port == 0 {
        return Err("端口必须大于 0".into());
    }
    if input.signature.chars().count() > 2000 {
        return Err("账号签名不能超过 2000 个字符".into());
    }
    row.email = email.to_string();
    row.display_name = input.display_name.trim().to_string();
    row.signature = input.signature.trim().to_string();
    row.imap_host = imap_host.to_string();
    row.imap_port = input.imap_port;
    row.imap_tls = input.tls;
    row.smtp_host = smtp_host.to_string();
    row.smtp_port = input.smtp_port;
    row.smtp_tls = input.smtp_tls;
    row.smtp_plain = input.smtp_plain && !input.smtp_tls;
    st.store
        .update_account_profile(&row)
        .map_err(|e| e.to_string())?;
    if let Some(pw) = input.password.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
        let mut sec = st
            .store
            .get_secret(input.id)
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        sec.password = Some(pw.to_string());
        st.store
            .set_secret(input.id, &sec)
            .map_err(|e| e.to_string())?;
    }
    log_line("INFO", &format!("账号资料已更新: id={}", input.id));
    account_info(&st, &row)
}

#[tauri::command]
async fn add_account(
    state: State<'_, Mutex<AppState>>,
    email: String,
    password: String,
    display_name: Option<String>,
    imap_host: Option<String>,
    imap_port: Option<u16>,
    tls: Option<bool>,
    smtp_host: Option<String>,
    smtp_port: Option<u16>,
) -> Result<AccountInfo, String> {
    let email = email.trim().to_string();
    if email.is_empty() || !email.contains('@') {
        return Err("请填写有效的邮箱地址".into());
    }
    if password.is_empty() {
        return Err("请填写密码或授权码".into());
    }
    let detected = detect_impl(&email);
    let host = imap_host
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| detected.imap_host.clone());
    let port = imap_port.unwrap_or(detected.imap_port);
    let use_tls = tls.unwrap_or(detected.tls);
    let smtp_h = smtp_host
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| detected.smtp_host.clone());
    let smtp_p = smtp_port.unwrap_or(detected.smtp_port);

    let e2 = email.clone();
    let h2 = host.clone();
    let p2 = password.clone();
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        sync_inbox_imap(
            &h2,
            port,
            use_tls,
            ImapAuth::Password {
                user: &e2,
                pass: &p2,
            },
            None,
            &[],
        )
    })
    .await
    .map_err(|e| format!("连接任务异常: {e}"))??;

    let display_name = display_name
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| email.split('@').next().unwrap_or(&email).to_string());

    let mut st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let row = AccountRow {
        email: email.clone(),
        display_name,
        provider: detected.provider.clone(),
        imap_host: host,
        imap_port: port,
        imap_tls: use_tls,
        smtp_host: smtp_h,
        smtp_port: smtp_p,
        smtp_tls: true,
        smtp_plain: false,
        auth_kind: "password".into(),
        oauth_token_endpoint: String::new(),
        oauth_client_id: String::new(),
        oauth_scope: String::new(),
        demo: false,
        ..Default::default()
    };
    let id = st.store.insert_account(&row).map_err(|e| e.to_string())?;
    st.store
        .set_secret(
            id,
            &Secret {
                password: Some(password),
                ..Default::default()
            },
        )
        .map_err(|e| e.to_string())?;
    apply_folder_sync(&st.store, id, FOLDER_INBOX, outcome)?;
    st.active = Some(id);
    let saved = st
        .store
        .account(id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "账号保存失败".to_string())?;
    account_info(&st, &saved)
}

// ---------------------------------------------------------------------------
// Tauri 命令：对话列表 / 详情 / 附件 / 状态
// ---------------------------------------------------------------------------

#[tauri::command]
fn list_threads(
    state: State<'_, Mutex<AppState>>,
    folder: Option<String>,
) -> Result<Vec<ThreadSummary>, String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let Some(account_id) = st.active else {
        return Ok(vec![]);
    };
    let folder = folder
        .filter(|f| !f.trim().is_empty())
        .unwrap_or_else(|| FOLDER_INBOX.to_string());
    thread_summaries(&st, account_id, &folder)
}

#[tauri::command]
fn get_thread(
    app: AppHandle,
    state: State<'_, Mutex<AppState>>,
    id: i64,
) -> Result<ThreadDetail, String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    // 打开即标记该对话已读，并排队回写服务器
    st.store
        .mark_thread_read(id, true)
        .map_err(|e| e.to_string())?;
    let _ = enqueue_thread_op(&st.store, id, "seen", "1");
    let account_id = st
        .store
        .thread(id)
        .ok()
        .flatten()
        .map(|t| t.account_id);
    let out = thread_detail(&st, id)?;
    drop(st);
    if let Some(aid) = account_id {
        kick_outbox_flush(app, aid);
    }
    Ok(out)
}

#[tauri::command]
fn get_attachment(
    state: State<'_, Mutex<AppState>>,
    thread_id: i64,
    message_index: i64,
    attachment_index: usize,
) -> Result<AttachmentPayload, String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let sms = st
        .store
        .thread_messages(thread_id)
        .map_err(|e| e.to_string())?;
    // 优先按对话查找；找不到（传统视图里消息可能没有 thread_id）则直接按消息 id 查
    let fallback = if sms.iter().any(|m| m.id == message_index) {
        None
    } else {
        st.store
            .message(message_index)
            .map_err(|e| e.to_string())?
    };
    let sm = match sms.iter().find(|m| m.id == message_index) {
        Some(m) => m,
        None => fallback
            .as_ref()
            .ok_or_else(|| "消息不存在".to_string())?,
    };
    let att = sm
        .attachments
        .get(attachment_index)
        .ok_or_else(|| "附件不存在".to_string())?;
    let bytes = st
        .store
        .attachment_bytes(att.id)
        .map_err(|e| e.to_string())?;
    Ok(AttachmentPayload {
        filename: att.filename.clone(),
        content_type: att.content_type.clone(),
        base64: base64::engine::general_purpose::STANDARD.encode(bytes),
    })
}

/// 附件「另存为」：弹出系统原生保存对话框，写入用户选择的位置。
/// 返回 `Ok(Some(path))` 已保存；`Ok(None)` 用户取消；`Err(..)` 失败。
#[tauri::command]
async fn save_attachment(
    state: State<'_, Mutex<AppState>>,
    message_id: i64,
    attachment_index: usize,
) -> Result<Option<String>, String> {
    let (default_name, bytes) = {
        let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
        let sm = st
            .store
            .message(message_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "消息不存在".to_string())?;
        let att = sm
            .attachments
            .get(attachment_index)
            .ok_or_else(|| "附件不存在".to_string())?;
        let bytes = st
            .store
            .attachment_bytes(att.id)
            .map_err(|e| e.to_string())?;
        let name = att
            .filename
            .clone()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| format!("attachment-{}", attachment_index + 1));
        // 只取文件名部分，避免对话框预填带路径分隔符的名字
        let name = name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("attachment")
            .to_string();
        (name, bytes)
    };
    let picked = tauri::async_runtime::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_title("保存附件")
            .set_file_name(&default_name)
            .save_file()
    })
    .await
    .map_err(|e| format!("打开保存对话框失败: {e}"))?;
    let Some(path) = picked else {
        return Ok(None);
    };
    std::fs::write(&path, &bytes)
        .map_err(|e| format!("写入附件失败（{}）: {e}", path.display()))?;
    log_line(
        "INFO",
        &format!("附件已保存: {}（{} 字节）", path.display(), bytes.len()),
    );
    Ok(Some(path.display().to_string()))
}

#[tauri::command]
fn toggle_thread_star(
    app: AppHandle,
    state: State<'_, Mutex<AppState>>,
    id: i64,
) -> Result<bool, String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let starred = st.store.toggle_thread_star(id).map_err(|e| e.to_string())?;
    let _ = enqueue_thread_op(&st.store, id, "starred", if starred { "1" } else { "0" });
    let account_id = st.store.thread(id).ok().flatten().map(|t| t.account_id);
    drop(st);
    if let Some(aid) = account_id {
        kick_outbox_flush(app, aid);
    }
    Ok(starred)
}

#[tauri::command]
fn set_thread_read(
    app: AppHandle,
    state: State<'_, Mutex<AppState>>,
    id: i64,
    read: bool,
) -> Result<(), String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    st.store
        .mark_thread_read(id, read)
        .map_err(|e| e.to_string())?;
    let _ = enqueue_thread_op(&st.store, id, "seen", if read { "1" } else { "0" });
    let account_id = st.store.thread(id).ok().flatten().map(|t| t.account_id);
    drop(st);
    if let Some(aid) = account_id {
        kick_outbox_flush(app, aid);
    }
    Ok(())
}

#[tauri::command]
fn archive_thread(
    app: AppHandle,
    state: State<'_, Mutex<AppState>>,
    id: i64,
) -> Result<(), String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let _ = enqueue_thread_op(&st.store, id, "archive", "");
    st.store
        .archive_thread(id)
        .map_err(|e| e.to_string())?;
    let account_id = st.store.thread(id).ok().flatten().map(|t| t.account_id);
    drop(st);
    if let Some(aid) = account_id {
        kick_outbox_flush(app, aid);
    }
    Ok(())
}

#[tauri::command]
fn trash_thread(
    app: AppHandle,
    state: State<'_, Mutex<AppState>>,
    id: i64,
) -> Result<(), String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let _ = enqueue_thread_op(&st.store, id, "trash", "");
    st.store.trash_thread(id).map_err(|e| e.to_string())?;
    let account_id = st.store.thread(id).ok().flatten().map(|t| t.account_id);
    drop(st);
    if let Some(aid) = account_id {
        kick_outbox_flush(app, aid);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Tauri 命令：撰写与发送
// ---------------------------------------------------------------------------

#[tauri::command]
fn compose_prepare(
    state: State<'_, Mutex<AppState>>,
    kind: String,
    message_index: Option<i64>,
) -> Result<ComposePrefill, String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let account = st.active_account().ok_or_else(|| "当前没有激活的账号".to_string())?;
    let kind_enum = mail_send::ComposeKind::parse(&kind)
        .ok_or_else(|| format!("未知的撰写类型: {kind}"))?;
    let orig = match message_index {
        Some(i) => Some(
            st.store
                .message(i)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "原消息不存在".to_string())?,
        ),
        None => None,
    };
    match kind_enum {
        mail_send::ComposeKind::New => Ok(ComposePrefill {
            kind: "new".into(),
            to: vec![],
            cc: vec![],
            subject: String::new(),
            quoted_text: String::new(),
            in_reply_to: None,
            references: vec![],
            original_from: String::new(),
            original_date: None,
            original_body: String::new(),
            attachments: vec![],
        }),
        mail_send::ComposeKind::Reply | mail_send::ComposeKind::ReplyAll => {
            let o = orig.ok_or_else(|| "缺少被回复的原消息".to_string())?;
            let (to, cc) = mail_send::reply_recipients(kind_enum, &o.msg, &account.email);
            let (irt, refs) = mail_send::reply_thread_headers(&o.msg);
            let from = o
                .msg
                .from
                .first()
                .map(fmt_addr)
                .unwrap_or_default();
            Ok(ComposePrefill {
                kind: if matches!(kind_enum, mail_send::ComposeKind::ReplyAll) {
                    "replyAll".into()
                } else {
                    "reply".into()
                },
                to,
                cc,
                subject: mail_send::reply_subject(o.msg.subject.as_deref()),
                quoted_text: mail_send::quote_for_reply(&o.msg),
                in_reply_to: irt,
                references: refs,
                original_from: from,
                original_date: o.msg.date.clone(),
                original_body: o.msg.body_text.clone().or(o.msg.body_html.clone()).unwrap_or_default(),
                attachments: vec![],
            })
        }
        mail_send::ComposeKind::Forward => {
            let o = orig.ok_or_else(|| "缺少被转发的原消息".to_string())?;
            let from = o.msg.from.first().map(fmt_addr).unwrap_or_default();
            // 转发带上原邮件的非内嵌附件（前端以附件 chip 展示，可删可加）
            let mut fwd_atts: Vec<ComposeAttachmentView> = Vec::new();
            for (idx, a) in o.attachments.iter().enumerate() {
                if a.is_inline && a.filename.is_none() {
                    continue;
                }
                if let Ok(bytes) = st.store.attachment_bytes(a.id) {
                    fwd_atts.push(ComposeAttachmentView {
                        filename: a
                            .filename
                            .clone()
                            .unwrap_or_else(|| format!("附件{}", idx + 1)),
                        content_type: a.content_type.clone(),
                        base64: base64::engine::general_purpose::STANDARD.encode(bytes),
                    });
                }
            }
            Ok(ComposePrefill {
                kind: "forward".into(),
                to: vec![],
                cc: vec![],
                subject: mail_send::forward_subject(o.msg.subject.as_deref()),
                quoted_text: mail_send::quote_for_forward(&o.msg),
                in_reply_to: None,
                references: vec![],
                original_from: from,
                original_date: o.msg.date.clone(),
                original_body: o.msg.body_text.clone().or(o.msg.body_html.clone()).unwrap_or_default(),
                attachments: fwd_atts,
            })
        }
    }
}

#[tauri::command]
async fn send_message(
    state: State<'_, Mutex<AppState>>,
    input: SendInput,
) -> Result<SendResult, String> {
    let draft_id = input.draft_id;
    let prep = {
        let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
        prepare_send(&st, &input)?
    };
    let account_id = prep.account_id;
    let sent = tauri::async_runtime::spawn_blocking(move || -> Result<SentMail, String> {
        let built = mail_send::build_message(&prep.draft)?;
        mail_send::send_built(&prep.smtp, &built)?;
        Ok(SentMail {
            raw: built.raw,
            message_id: built.message_id,
            to: built.to,
            cc: built.cc,
            subject: built.subject,
        })
    })
    .await
    .map_err(|e| format!("发送任务异常: {e}"));
    let sent = match sent {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            log_line("ERROR", &format!("send_message: {e}"));
            return Err(e);
        }
        Err(e) => {
            log_line("ERROR", &format!("send_message: {e}"));
            return Err(e);
        }
    };

    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let (saved_id, thread_id) = save_sent_to_store(&st.store, account_id, &sent.raw)?;
    if let Some(did) = draft_id {
        let _ = st.store.delete_draft(did);
    }
    Ok(SendResult {
        account_id,
        saved_id,
        thread_id,
        message_id: sent.message_id,
        to: sent.to,
        cc: sent.cc,
        subject: sent.subject,
    })
}

// ---------------------------------------------------------------------------
// Tauri 命令：OAuth2
// ---------------------------------------------------------------------------

#[tauri::command]
fn oauth_start(
    state: State<'_, Mutex<AppState>>,
    auth_endpoint: String,
    token_endpoint: String,
    client_id: String,
    client_secret: Option<String>,
    scopes: String,
    extra_params: Option<String>,
) -> Result<OAuthStartResult, String> {
    let auth_ep = auth_endpoint.trim().to_string();
    let token_ep = token_endpoint.trim().to_string();
    let cid = client_id.trim().to_string();
    if auth_ep.is_empty() || token_ep.is_empty() {
        return Err("请填写授权端点与 Token 端点".into());
    }
    if cid.is_empty() {
        return Err("请填写 OAuth2 Client ID".into());
    }
    if !(auth_ep.starts_with("http://") || auth_ep.starts_with("https://"))
        || !(token_ep.starts_with("http://") || token_ep.starts_with("https://"))
    {
        return Err("OAuth2 端点需以 http:// 或 https:// 开头".into());
    }

    let listener = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|e| format!("启动本地回调端口失败: {e}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("设置回调监听失败: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| e.to_string())?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");

    let flow_state = oauth2::generate_state();
    let verifier = oauth2::generate_code_verifier();
    let challenge = oauth2::pkce_challenge(&verifier);
    let cfg = oauth2::OAuthConfig {
        auth_endpoint: auth_ep,
        token_endpoint: token_ep,
        client_id: cid,
        client_secret: client_secret.filter(|s| !s.trim().is_empty()),
        scopes: scopes.split_whitespace().map(str::to_string).collect(),
        extra_auth_params: parse_extra_params(extra_params.as_deref().unwrap_or("")),
    };
    let auth_url = oauth2::build_auth_url(&cfg, &redirect_uri, &flow_state, &challenge);

    {
        let mut st = state.lock().map_err(|_| "状态锁异常".to_string())?;
        let now = now_unix();
        st.oauth.retain(|_, f| now - f.created_at < 900);
        st.oauth.insert(
            flow_state.clone(),
            OAuthFlow {
                cfg,
                redirect_uri: redirect_uri.clone(),
                code_verifier: verifier,
                state: flow_state.clone(),
                listener,
                code: None,
                error: None,
                created_at: now,
            },
        );
    }

    // 打开系统默认浏览器（失败不影响：前端仍可手动打开 authUrl）
    open_browser(&auth_url);

    Ok(OAuthStartResult {
        state: flow_state,
        auth_url,
        redirect_uri,
    })
}

#[tauri::command]
fn oauth_poll(
    state: State<'_, Mutex<AppState>>,
    flow_state: String,
) -> Result<OAuthPollResult, String> {
    let mut st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let Some(flow) = st.oauth.get_mut(&flow_state) else {
        return Ok(OAuthPollResult {
            status: "error".into(),
            error: Some("授权会话不存在或已过期".into()),
        });
    };
    Ok(poll_flow(flow))
}

#[tauri::command]
async fn oauth_complete(
    state: State<'_, Mutex<AppState>>,
    flow_state: String,
) -> Result<TokenSetView, String> {
    let (cfg, redirect_uri, verifier, code) = {
        let mut st = state.lock().map_err(|_| "状态锁异常".to_string())?;
        let Some(flow) = st.oauth.remove(&flow_state) else {
            return Err("授权会话不存在或已过期".into());
        };
        let code = flow
            .code
            .ok_or_else(|| "授权尚未完成（未收到回调）".to_string())?;
        (flow.cfg, flow.redirect_uri, flow.code_verifier, code)
    };
    let ts = tauri::async_runtime::spawn_blocking(move || {
        oauth2::exchange_code(&cfg, &redirect_uri, &code, &verifier)
    })
    .await
    .map_err(|e| format!("令牌交换任务异常: {e}"))??;
    Ok(TokenSetView {
        access_token: ts.access_token,
        refresh_token: ts.refresh_token,
        expires_in: ts.expires_in,
        token_type: ts.token_type,
        scope: ts.scope,
        expires_at: ts.expires_at,
    })
}

#[tauri::command]
async fn add_account_oauth(
    state: State<'_, Mutex<AppState>>,
    email: String,
    display_name: Option<String>,
    tokens: OAuthTokensInput,
    imap_host: Option<String>,
    imap_port: Option<u16>,
    tls: Option<bool>,
) -> Result<AccountInfo, String> {
    let email = email.trim().to_string();
    if email.is_empty() || !email.contains('@') {
        return Err("请填写有效的邮箱地址".into());
    }
    if tokens.access_token.trim().is_empty() {
        return Err("缺少 access_token".into());
    }
    let detected = detect_impl(&email);
    let host = imap_host
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| detected.imap_host.clone());
    let port = imap_port.unwrap_or(detected.imap_port);
    let use_tls = tls.unwrap_or(detected.tls);

    let e2 = email.clone();
    let h2 = host.clone();
    let token = tokens.access_token.clone();
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        sync_inbox_imap(
            &h2,
            port,
            use_tls,
            ImapAuth::XOAuth2 {
                user: &e2,
                token: &token,
            },
            None,
            &[],
        )
    })
    .await
    .map_err(|e| format!("连接任务异常: {e}"))??;

    let display_name = display_name
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| email.split('@').next().unwrap_or(&email).to_string());

    let mut st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let row = AccountRow {
        email: email.clone(),
        display_name,
        provider: detected.provider.clone(),
        imap_host: host,
        imap_port: port,
        imap_tls: use_tls,
        smtp_host: detected.smtp_host.clone(),
        smtp_port: detected.smtp_port,
        smtp_tls: true,
        smtp_plain: false,
        auth_kind: "oauth2".into(),
        oauth_token_endpoint: tokens.token_endpoint.trim().to_string(),
        oauth_client_id: tokens.client_id.trim().to_string(),
        oauth_scope: detected.oauth_scopes.clone(),
        demo: false,
        ..Default::default()
    };
    let id = st.store.insert_account(&row).map_err(|e| e.to_string())?;
    st.store
        .set_secret(
            id,
            &Secret {
                password: None,
                refresh_token: tokens.refresh_token.clone(),
                access_token: Some(tokens.access_token.clone()),
                access_token_expires_at: tokens.expires_at,
                client_secret: tokens.client_secret.clone(),
            },
        )
        .map_err(|e| e.to_string())?;
    apply_folder_sync(&st.store, id, FOLDER_INBOX, outcome)?;
    st.active = Some(id);
    let saved = st
        .store
        .account(id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "账号保存失败".to_string())?;
    account_info(&st, &saved)
}

/// 手动/按需刷新 OAuth2 账号的 access_token（写入加密存储）。
#[tauri::command]
fn refresh_oauth_token(
    state: State<'_, Mutex<AppState>>,
    account_id: Option<i64>,
) -> Result<(), String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let id = account_id
        .or(st.active)
        .ok_or_else(|| "当前没有激活的账号".to_string())?;
    let account = st
        .store
        .account(id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "账号不存在".to_string())?;
    if account.auth_kind != "oauth2" {
        return Err("该账号不是 OAuth2 账号".into());
    }
    let secret = st.store.get_secret(id).map_err(|e| e.to_string())?;
    let fresh = refresh_secret_for(&account, secret)?;
    st.store
        .set_secret(id, &fresh)
        .map_err(|e| e.to_string())?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Tauri 命令：S3（搜索 / 传统视图 / 设置 / 草稿 / 同步）
// ---------------------------------------------------------------------------

#[tauri::command]
fn search_messages(
    state: State<'_, Mutex<AppState>>,
    query: String,
    limit: Option<usize>,
) -> Result<Vec<storage::SearchHit>, String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    do_search(&st, &query, limit)
}

#[tauri::command]
fn list_messages(
    state: State<'_, Mutex<AppState>>,
    folder: Option<String>,
) -> Result<Vec<MessageSummary>, String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let folder = folder
        .filter(|f| !f.trim().is_empty())
        .unwrap_or_else(|| FOLDER_INBOX.to_string());
    do_list_messages(&st, &folder)
}

#[tauri::command]
fn get_message(
    app: AppHandle,
    state: State<'_, Mutex<AppState>>,
    id: i64,
) -> Result<MessageDetail, String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let _ = enqueue_message_op(&st.store, id, "seen", "1");
    let out = do_get_message(&st, id)?;
    let account_id = st
        .store
        .message(id)
        .ok()
        .flatten()
        .filter(|m| m.folder == FOLDER_INBOX)
        .and_then(|_| st.store.message_account(id).ok().flatten());
    drop(st);
    if let Some(aid) = account_id {
        kick_outbox_flush(app, aid);
    }
    Ok(out)
}

#[tauri::command]
fn toggle_message_star(
    app: AppHandle,
    state: State<'_, Mutex<AppState>>,
    id: i64,
) -> Result<bool, String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let starred = st.store.toggle_message_star(id).map_err(|e| e.to_string())?;
    let _ = enqueue_message_op(&st.store, id, "starred", if starred { "1" } else { "0" });
    let account_id = st.store.message_account(id).ok().flatten();
    drop(st);
    if let Some(aid) = account_id {
        kick_outbox_flush(app, aid);
    }
    Ok(starred)
}

#[tauri::command]
fn set_message_read(
    app: AppHandle,
    state: State<'_, Mutex<AppState>>,
    id: i64,
    read: bool,
) -> Result<(), String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    st.store
        .set_message_read(id, read)
        .map_err(|e| e.to_string())?;
    let _ = enqueue_message_op(&st.store, id, "seen", if read { "1" } else { "0" });
    let account_id = st.store.message_account(id).ok().flatten();
    drop(st);
    if let Some(aid) = account_id {
        kick_outbox_flush(app, aid);
    }
    Ok(())
}

#[tauri::command]
fn trash_message(
    app: AppHandle,
    state: State<'_, Mutex<AppState>>,
    id: i64,
) -> Result<(), String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let _ = enqueue_message_op(&st.store, id, "trash", "");
    st.store.trash_message(id).map_err(|e| e.to_string())?;
    let account_id = st.store.message_account(id).ok().flatten();
    drop(st);
    if let Some(aid) = account_id {
        kick_outbox_flush(app, aid);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 数据备份 / 打开数据目录
// ---------------------------------------------------------------------------

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
struct BackupResult {
    path: String,
    size_bytes: u64,
    /// 复制的附件/草稿附件文件数
    files: usize,
}

fn dir_stats(dir: &std::path::Path) -> (u64, usize) {
    let mut size = 0u64;
    let mut files = 0usize;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                let (s, f) = dir_stats(&p);
                size += s;
                files += f;
            } else if let Ok(m) = e.metadata() {
                size += m.len();
                files += 1;
            }
        }
    }
    (size, files)
}

/// 选择目录并生成一致性备份（数据库快照 + 附件/草稿附件；不含可重新下载的翻译模型与日志）。
#[tauri::command]
async fn backup_data(app: AppHandle) -> Result<Option<BackupResult>, String> {
    let picked = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title("选择备份保存位置")
            .pick_folder()
    })
    .await
    .map_err(|e| format!("打开目录选择框失败: {e}"))?;
    let Some(dest_parent) = picked else {
        return Ok(None);
    };
    let app2 = app.clone();
    let res = tauri::async_runtime::spawn_blocking(move || -> Result<BackupResult, String> {
        let state = app2.state::<Mutex<AppState>>();
        let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
        let folder = st.store.backup_to(&dest_parent).map_err(|e| e.to_string())?;
        let (size_bytes, files) = dir_stats(&folder);
        log_line(
            "INFO",
            &format!("数据备份完成: {}（{} 字节，{} 个附件文件）", folder.display(), size_bytes, files),
        );
        Ok(BackupResult {
            path: folder.display().to_string(),
            size_bytes,
            files,
        })
    })
    .await
    .map_err(|e| format!("备份任务异常: {e}"))??;
    Ok(Some(res))
}

/// 用系统文件管理器打开数据目录。
#[tauri::command]
fn open_data_dir(app: AppHandle) -> Result<String, String> {
    let dir = {
        let state = app.state::<Mutex<AppState>>();
        let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
        st.store.root().display().to_string()
    };
    let target = dir.clone();
    std::thread::spawn(move || open_browser(&target));
    Ok(dir)
}

// ---------------------------------------------------------------------------
// 本地离线翻译（英 → 简体中文）
// ---------------------------------------------------------------------------

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
struct TranslationStatusView {
    model_installed: bool,
    model_dir: String,
    model_size_bytes: u64,
    download_size_bytes: u64,
    runtime_available: bool,
    runtime_version: String,
    runtime_path: String,
    runtime_error: Option<String>,
    model_id: String,
    target_lang: String,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
struct TranslationResult {
    message_id: i64,
    target_lang: String,
    source_lang: String,
    translated_text: String,
    skipped: bool,
    cached: bool,
    note: Option<String>,
}

fn runtime_dll_path() -> PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    translate::default_dll_path(&exe_dir)
}

fn translation_status_view(st: &AppState) -> TranslationStatusView {
    let dir = translate::model_dir(st.store.root());
    let dll = runtime_dll_path();
    let rt = translate::runtime_info(&dll);
    TranslationStatusView {
        model_installed: translate::model_installed(&dir),
        model_dir: dir.display().to_string(),
        model_size_bytes: translate::model_size_bytes(&dir),
        download_size_bytes: translate::MODEL_DOWNLOAD_BYTES,
        runtime_available: rt.available,
        runtime_version: rt.version,
        runtime_path: rt.path,
        runtime_error: rt.error,
        model_id: translate::MODEL_ID.to_string(),
        target_lang: translate::TARGET_LANG_ZH.to_string(),
    }
}

#[tauri::command]
fn translation_status(state: State<'_, Mutex<AppState>>) -> Result<TranslationStatusView, String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    Ok(translation_status_view(&st))
}

/// 下载并校验离线翻译模型（约 176MB，仅首次需要联网；之后翻译全程离线）。
#[tauri::command]
async fn download_translation_model(
    state: State<'_, Mutex<AppState>>,
) -> Result<TranslationStatusView, String> {
    let dir = {
        let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
        translate::model_dir(st.store.root())
    };
    let dir_for_task = dir.clone();
    let res = tauri::async_runtime::spawn_blocking(move || translate::install_model(&dir_for_task))
        .await
        .map_err(|e| format!("模型下载任务异常: {e}"))?;
    match res {
        Ok(()) => {
            log_line("INFO", "离线翻译模型已安装并通过校验（opus-mt-en-zh-q8-v1）");
        }
        Err(e) => {
            log_line("ERROR", &format!("download_translation_model: {e}"));
            return Err(e);
        }
    }
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    Ok(translation_status_view(&st))
}

#[tauri::command]
fn delete_translation_model(
    state: State<'_, Mutex<AppState>>,
) -> Result<TranslationStatusView, String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let dir = translate::model_dir(st.store.root());
    translate::remove_model(&dir)?;
    log_line("INFO", "离线翻译模型已删除");
    Ok(translation_status_view(&st))
}

#[tauri::command]
fn clear_translation_cache(state: State<'_, Mutex<AppState>>) -> Result<usize, String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let n = st.store.clear_translations().map_err(|e| e.to_string())?;
    log_line("INFO", &format!("已清除本地译文缓存 {n} 条"));
    Ok(n)
}

/// 翻译一封邮件（仅“新内容”，即剥离引用/签名后的正文）为简体中文。
/// 全程使用本地离线模型；结果按（消息 + 模型 + 原文哈希）缓存在本地 SQLite。
#[tauri::command]
async fn translate_message(
    state: State<'_, Mutex<AppState>>,
    message_id: i64,
) -> Result<TranslationResult, String> {
    let target = translate::TARGET_LANG_ZH.to_string();
    let (model_dir, source, source_hash) = {
        let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
        let all = st.store.all_settings().map_err(|e| e.to_string())?;
        if all.get("translate_enabled").map(|v| v.as_str()) != Some("1") {
            return Err("翻译功能未启用，请先到 设置 → 翻译 打开开关".into());
        }
        let sm = st
            .store
            .message(message_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "邮件不存在".to_string())?;
        let raw = plain_body(&sm.msg);
        let stripped = quoting::strip_quotes(&raw);
        let source = if stripped.new_content.trim().is_empty() {
            raw.trim().to_string()
        } else {
            stripped.new_content.trim().to_string()
        };
        if source.is_empty() {
            return Err("这封邮件没有可翻译的正文".into());
        }
        let lang = translate::detect_lang(&source);
        if lang == translate::Lang::Zh {
            return Ok(TranslationResult {
                message_id,
                target_lang: target,
                source_lang: "zh".into(),
                translated_text: String::new(),
                skipped: true,
                cached: false,
                note: Some("正文已是中文，无需翻译".into()),
            });
        }
        if !translate::needs_translation(&source) {
            return Ok(TranslationResult {
                message_id,
                target_lang: target,
                source_lang: "other".into(),
                translated_text: String::new(),
                skipped: true,
                cached: false,
                note: Some("未检测到需要翻译的英文内容".into()),
            });
        }
        let source_hash = translate::cache_key(&source);
        if let Some(hit) = st
            .store
            .get_translation(message_id, &target, translate::MODEL_ID, &source_hash)
            .map_err(|e| e.to_string())?
        {
            return Ok(TranslationResult {
                message_id,
                target_lang: target,
                source_lang: "en".into(),
                translated_text: hit,
                skipped: false,
                cached: true,
                note: None,
            });
        }
        let model_dir = translate::model_dir(st.store.root());
        (model_dir, source, source_hash)
    };

    let dll = runtime_dll_path();
    let source_for_task = source.clone();
    let dir_for_task = model_dir.clone();
    let out = tauri::async_runtime::spawn_blocking(move || {
        translate::translate_en_zh(&dir_for_task, &dll, &source_for_task)
    })
    .await
    .map_err(|e| format!("翻译任务异常: {e}"))?;
    let translated = match out {
        Ok(t) => t,
        Err(e) => {
            log_line("ERROR", &format!("translate_message({message_id}): {e}"));
            return Err(e);
        }
    };
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    st.store
        .save_translation(message_id, &target, translate::MODEL_ID, &source_hash, &translated)
        .map_err(|e| e.to_string())?;
    log_line(
        "INFO",
        &format!(
            "translate_message({message_id}): 本地离线翻译完成（{} 字符原文 → {} 字符译文）",
            source.chars().count(),
            translated.chars().count()
        ),
    );
    Ok(TranslationResult {
        message_id,
        target_lang: target,
        source_lang: "en".into(),
        translated_text: translated,
        skipped: false,
        cached: false,
        note: None,
    })
}

#[tauri::command]
fn get_settings(state: State<'_, Mutex<AppState>>) -> Result<SettingsView, String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    settings_view(&st)
}

#[tauri::command]
fn update_settings(
    state: State<'_, Mutex<AppState>>,
    patch: SettingsUpdate,
) -> Result<SettingsView, String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    apply_settings_update(&st, &patch)
}

#[tauri::command]
fn save_draft(state: State<'_, Mutex<AppState>>, input: DraftInput) -> Result<DraftView, String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    do_save_draft(&st, &input)
}

#[tauri::command]
fn list_drafts(state: State<'_, Mutex<AppState>>) -> Result<Vec<DraftSummary>, String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    do_list_drafts(&st)
}

#[tauri::command]
fn get_draft(state: State<'_, Mutex<AppState>>, id: i64) -> Result<DraftView, String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    let row = st
        .store
        .draft(id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "草稿不存在".to_string())?;
    draft_to_view(&st.store, &row)
}

#[tauri::command]
fn delete_draft(state: State<'_, Mutex<AppState>>, id: i64) -> Result<(), String> {
    let st = state.lock().map_err(|_| "状态锁异常".to_string())?;
    st.store.delete_draft(id).map_err(|e| e.to_string())
}

/// 手动同步收件箱：先回写本地待同步操作，再按 UIDVALIDITY + last_uid 水位做真增量同步。
/// 只拉取新 UID 的邮件，并移除远端已删除的本地消息；首次同步（无水位）按日期取最新 30 封建立基线。
#[tauri::command]
async fn sync_account(
    app: AppHandle,
    account_id: Option<i64>,
) -> Result<SyncResult, String> {
    let app2 = app.clone();
    tauri::async_runtime::spawn_blocking(move || perform_sync_blocking(&app2, account_id))
        .await
        .map_err(|e| format!("同步任务异常: {e}"))?
}

// ---------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------

fn main() {
    let app = tauri::Builder::default()
        .on_window_event(|window, event| match event {
            tauri::WindowEvent::CloseRequested { .. } => {
                log_line("INFO", &format!("窗口关闭请求: {}", window.label()))
            }
            tauri::WindowEvent::Destroyed => {
                log_line("INFO", &format!("窗口已销毁: {}", window.label()))
            }
            _ => {}
        })
        .setup(|app| {
            let data_dir = std::env::var("MAIL_DESKTOP_DATA_DIR")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .or_else(|| app.path().app_data_dir().ok())
                .unwrap_or_else(|| PathBuf::from("mail-desktop-data"));
            let store = Store::open(&data_dir)
                .map_err(|e| format!("打开本地数据库失败（{}）: {e}", data_dir.display()))?;
            init_logging(&data_dir);
            app.manage(Mutex::new(AppState::new(store)));

            // 手动创建主窗口（tauri.conf.json 里窗口 `create:false`），以便接管新窗口请求：
            // 邮件正文里的链接是 `target=_blank`，Tauri 默认会拒绝新窗口 → 点了没反应。
            // 这里把允许方案的外链交给系统默认浏览器打开（不在应用内弹 WebView 窗口）。
            let win_cfg = app
                .config()
                .app
                .windows
                .first()
                .cloned()
                .ok_or_else(|| "tauri.conf.json 缺少主窗口配置".to_string())?;
            let main_win = tauri::WebviewWindowBuilder::from_config(app.handle(), &win_cfg)
                .map_err(|e| format!("读取主窗口配置失败: {e}"))?
                .on_new_window(|url, _features| {
                    let target = url.as_str();
                    if is_openable_external(target) {
                        log_line("INFO", &format!("外链交给系统浏览器打开: {target}"));
                        // 放到后台线程打开：不在 WebView2 的新窗口回调线程里同步调用 ShellExecuteW
                        let t = target.to_string();
                        std::thread::spawn(move || open_browser(&t));
                    } else {
                        log_line("WARN", &format!("拒绝打开非常规链接: {target}"));
                    }
                    tauri::webview::NewWindowResponse::Deny
                })
                .build()
                .map_err(|e| format!("创建主窗口失败: {e}"))?;
            log_line("INFO", "主窗口已创建");

            // 后台实时同步线程（IMAP IDLE；服务器不支持时退化为 60 秒轮询）
            start_realtime_watcher(app.handle());

            // 系统托盘：打开主窗口 / 立即同步 / 退出
            let show_item = MenuItem::with_id(app, "show", "打开主窗口", true, None::<&str>)?;
            let sync_item = MenuItem::with_id(app, "sync", "立即同步", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
            let tray_menu = Menu::with_items(app, &[&show_item, &sync_item, &quit_item])?;
            let tray_icon = tauri::image::Image::new_owned(include_bytes!("../icons/tray-32.rgba").to_vec(), 32, 32);
            TrayIconBuilder::with_id("main-tray")
                .icon(tray_icon)
                .tooltip("对话式邮箱 MailThread")
                .menu(&tray_menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "show" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.unminimize();
                            let _ = w.set_focus();
                        }
                    }
                    "sync" => {
                        let h = app.clone();
                        tauri::async_runtime::spawn_blocking(move || {
                            match perform_sync_blocking(&h, None) {
                                Ok(r) => log_line("INFO", &format!("托盘同步: {}", r.message)),
                                Err(e) => log_line("WARN", &format!("托盘同步失败: {e}")),
                            }
                        });
                    }
                    "quit" => {
                        log_line("INFO", "托盘菜单退出");
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.unminimize();
                            let _ = w.set_focus();
                        }
                    }
                })
                .build(app)?;
            let _ = &main_win;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            detect_provider,
            list_accounts,
            switch_account,
            delete_account,
            add_account,
            list_threads,
            get_thread,
            get_attachment,
            save_attachment,
            update_account,
            toggle_thread_star,
            set_thread_read,
            archive_thread,
            trash_thread,
            load_older_inbox,
            compose_prepare,
            send_message,
            oauth_start,
            oauth_poll,
            oauth_complete,
            add_account_oauth,
            refresh_oauth_token,
            // S3
            search_messages,
            list_messages,
            get_message,
            toggle_message_star,
            set_message_read,
            trash_message,
            get_settings,
            update_settings,
            save_draft,
            list_drafts,
            get_draft,
            delete_draft,
            sync_account,
            backup_data,
            open_data_dir,
            // 本地离线翻译
            translation_status,
            download_translation_model,
            delete_translation_model,
            clear_translation_cache,
            translate_message
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");
    app.run(|_app_handle, event| match event {
        tauri::RunEvent::ExitRequested { code, .. } => {
            log_line("INFO", &format!("退出请求 (code={code:?})"))
        }
        tauri::RunEvent::Exit => log_line("INFO", "应用退出 (RunEvent::Exit)"),
        _ => {}
    });
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};

    fn demo_state() -> (AppState, i64) {
        let store = Store::open_in_memory().unwrap();
        let id = import_demo(&store).unwrap();
        let mut st = AppState::new(store);
        st.active = Some(id);
        (st, id)
    }

    #[test]
    fn detects_common_providers_with_oauth_endpoints() {
        let g = detect_impl("a@gmail.com");
        assert_eq!(g.provider, "Gmail");
        assert_eq!(g.imap_host, "imap.gmail.com");
        assert!(g.oauth_supported);
        assert!(g.oauth_auth_endpoint.contains("accounts.google.com"));
        assert!(g.oauth_token_endpoint.contains("oauth2.googleapis.com"));

        let o = detect_impl("a@outlook.com");
        assert_eq!(o.imap_host, "outlook.office365.com");
        assert!(o.oauth_supported);
        assert_eq!(o.smtp_port, 587);

        let q = detect_impl("a@163.com");
        assert_eq!(q.provider, "网易 163");
        assert!(!q.oauth_supported);
        assert_eq!((q.imap_host.as_str(), q.imap_port), ("imap.163.com", 993));

        let c = detect_impl("user@unknown-domain.test");
        assert_eq!(c.provider, "自定义");
        assert_eq!(c.imap_host, "imap.unknown-domain.test");
        assert!(!c.oauth_supported);
    }

    #[test]
    fn demo_import_is_idempotent_and_threads_have_unread_counts() {
        let (st, id) = demo_state();
        assert_eq!(import_demo(&st.store).unwrap(), id, "重复导入应幂等");
        let (mc, tc) = st.store.counts(id).unwrap();
        assert_eq!((mc, tc), (11, 4));

        let inbox = thread_summaries(&st, id, FOLDER_INBOX).unwrap();
        assert_eq!(inbox.len(), 4);
        assert_eq!(inbox.iter().map(|t| t.unread_count).sum::<usize>(), 11);
        let q1 = inbox
            .iter()
            .find(|t| t.subject == "Q1 Budget review")
            .unwrap();
        assert_eq!(q1.message_count, 6);
        assert_eq!(q1.participants.len(), 3);
        assert!(!q1.snippet.is_empty());

        // 其他文件夹初始为空
        assert!(thread_summaries(&st, id, FOLDER_SENT).unwrap().is_empty());
        assert!(thread_summaries(&st, id, FOLDER_ARCHIVE).unwrap().is_empty());
        assert!(thread_summaries(&st, id, FOLDER_TRASH).unwrap().is_empty());

        // 打开（标已读）→ 未读归零；星标
        st.store.mark_thread_read(q1.id, true).unwrap();
        let inbox2 = thread_summaries(&st, id, FOLDER_INBOX).unwrap();
        assert_eq!(
            inbox2.iter().find(|t| t.id == q1.id).unwrap().unread_count,
            0
        );
        assert!(st.store.toggle_thread_star(q1.id).unwrap());
        let inbox3 = thread_summaries(&st, id, FOLDER_INBOX).unwrap();
        assert!(inbox3.iter().find(|t| t.id == q1.id).unwrap().starred);

        // 标回未读
        st.store.mark_thread_read(q1.id, false).unwrap();
        assert_eq!(
            thread_summaries(&st, id, FOLDER_INBOX)
                .unwrap()
                .iter()
                .find(|t| t.id == q1.id)
                .unwrap()
                .unread_count,
            6
        );
    }

    #[test]
    fn thread_detail_strips_quotes_marks_me_and_attachments() {
        let (st, id) = demo_state();
        let q1 = st
            .store
            .threads(id)
            .unwrap()
            .into_iter()
            .find(|t| t.subject == "Q1 Budget review")
            .unwrap();
        let d = thread_detail(&st, q1.id).unwrap();
        assert_eq!(d.messages.len(), 6);
        assert_eq!(d.messages.iter().filter(|m| m.is_me).count(), 2);
        let with_att: Vec<_> = d
            .messages
            .iter()
            .filter(|m| !m.attachments.is_empty())
            .collect();
        assert_eq!(with_att.len(), 2);
        assert!(with_att
            .iter()
            .any(|m| m.attachments[0].filename.as_deref() == Some("budget-draft-v2.pdf")));

        // 引用被剥离、被剥离内容保留
        let bob = d
            .messages
            .iter()
            .find(|m| m.message_id.as_deref() == Some("demo-budget-2@example.com"))
            .unwrap();
        assert!(bob.body_new.contains("marketing numbers"));
        assert!(!bob.body_new.contains("wrote:"));
        assert!(bob.has_quoted);
        assert!(bob.body_quoted.contains("wrote:"));

        // 附件字节可读（通过 attachment 表 → 本地文件）
        let att_msg = with_att[0];
        let payload = {
            let sms = st.store.thread_messages(d.id).unwrap();
            let sm = sms.iter().find(|m| m.id as usize == att_msg.index).unwrap();
            let att = &sm.attachments[0];
            st.store.attachment_bytes(att.id).unwrap()
        };
        assert!(!payload.is_empty());
    }

    #[test]
    fn thread_detail_includes_sanitized_html_for_html_messages() {
        let (st, id) = demo_state();
        let news = st
            .store
            .threads(id)
            .unwrap()
            .into_iter()
            .find(|t| t.subject.contains("新闻简报"))
            .unwrap();
        let d = thread_detail(&st, news.id).unwrap();
        assert_eq!(d.messages.len(), 1);
        let m = &d.messages[0];
        let blocked = m.html_blocked.as_ref().expect("HTML 邮件应带清洗后的文档（阻止远程图）");
        let remote = m.html_remote.as_ref().expect("HTML 邮件应带允许远程图版本");
        assert!(blocked.contains("本周要闻"), "{blocked}");
        assert!(blocked.contains("default-src 'none'"));
        assert!(blocked.contains("style-src 'unsafe-inline'"));
        assert!(remote.contains("img-src data: https: http:"));
        assert!(m.body_new.contains("本周要闻"), "去引用纯文本回退应可用: {}", m.body_new);
        assert!(m.body_new.contains("HTML 邮件"));
    }

    #[test]
    fn archive_and_trash_remove_thread_from_inbox_list() {
        let (st, id) = demo_state();
        let q1 = st
            .store
            .threads(id)
            .unwrap()
            .into_iter()
            .find(|t| t.subject == "Q1 Budget review")
            .unwrap();
        let moved = st.store.archive_thread(q1.id).unwrap();
        assert!(moved >= 1);
        let inbox = thread_summaries(&st, id, FOLDER_INBOX).unwrap();
        assert!(!inbox.iter().any(|t| t.id == q1.id), "归档后不在收件箱");
        let archived = thread_summaries(&st, id, FOLDER_ARCHIVE).unwrap();
        assert!(archived.iter().any(|t| t.id == q1.id));

        st.store.trash_thread(q1.id).unwrap();
        let inbox2 = thread_summaries(&st, id, FOLDER_INBOX).unwrap();
        assert_eq!(inbox2.len(), 3);
        let trash = thread_summaries(&st, id, FOLDER_TRASH).unwrap();
        assert!(trash.iter().any(|t| t.id == q1.id));
    }

    /// 极简 mock SMTP（接收并应答），返回端口。
    fn spawn_mock_smtp() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let mut w = stream.try_clone().unwrap();
            let mut r = BufReader::new(stream);
            let _ = w.write_all(b"220 mock.smtp.local ESMTP ready\r\n");
            let mut line = String::new();
            let mut in_data = false;
            loop {
                line.clear();
                if matches!(r.read_line(&mut line), Ok(0) | Err(_)) {
                    break;
                }
                if in_data {
                    if line == ".\r\n" || line == ".\n" {
                        in_data = false;
                        let _ = w.write_all(b"250 2.0.0 OK\r\n");
                    }
                    continue;
                }
                let up = line.to_uppercase();
                if up.starts_with("EHLO") {
                    let _ = w.write_all(
                        b"250-mock.smtp.local\r\n250-SIZE 10485760\r\n250-AUTH PLAIN LOGIN XOAUTH2\r\n250 8BITMIME\r\n",
                    );
                } else if up.starts_with("HELO") {
                    let _ = w.write_all(b"250 mock.smtp.local\r\n");
                } else if up.starts_with("AUTH ") {
                    let _ = w.write_all(b"235 2.7.0 Authentication successful\r\n");
                } else if up.starts_with("MAIL FROM") || up.starts_with("RCPT TO") {
                    let _ = w.write_all(b"250 2.1.0 OK\r\n");
                } else if up.starts_with("DATA") {
                    in_data = true;
                    let _ = w.write_all(b"354 go ahead\r\n");
                } else if up.starts_with("QUIT") {
                    let _ = w.write_all(b"221 Bye\r\n");
                    break;
                } else {
                    let _ = w.write_all(b"250 OK\r\n");
                }
            }
        });
        port
    }

    #[test]
    fn reply_all_sends_via_smtp_and_lands_in_same_thread() {
        let (st, id) = demo_state();
        let q1 = st
            .store
            .threads(id)
            .unwrap()
            .into_iter()
            .find(|t| t.subject == "Q1 Budget review")
            .unwrap();
        let msgs_before = st.store.thread_messages(q1.id).unwrap();
        // 找一条对方发来的消息作为回复目标
        let orig = msgs_before
            .iter()
            .rev()
            .find(|m| {
                !m.msg
                    .from
                    .iter()
                    .any(|a| a.address.eq_ignore_ascii_case("alice@example.com"))
            })
            .unwrap();
        let orig_id = orig.id;

        // compose_prepare 预填（回复全部）
        let prefill = {
            let account = st.active_account().unwrap();
            let kind = mail_send::ComposeKind::ReplyAll;
            let (to, cc) = mail_send::reply_recipients(kind, &orig.msg, &account.email);
            let (irt, refs) = mail_send::reply_thread_headers(&orig.msg);
            (to, cc, irt, refs)
        };
        assert!(!prefill.0.is_empty());
        assert!(prefill.2.is_some());

        let input = SendInput {
            account_id: None,
            kind: "replyAll".into(),
            to: vec![],
            cc: vec![],
            bcc: vec![],
            subject: String::new(),
            body: "Thanks, approved.".into(),
            reply_to: Some(orig_id),
            attachments: vec![AttachmentInput {
                filename: "approval.txt".into(),
                content_type: "text/plain".into(),
                base64: base64::engine::general_purpose::STANDARD.encode(b"approved"),
            }],
            draft_id: None,
        };
        let prep = prepare_send(&st, &input).unwrap();
        assert_eq!(prep.draft.subject, "Re: Q1 Budget review");
        assert!(!prep.draft.to.is_empty(), "空 to 时自动按 ReplyAll 计算收件人");
        assert!(prep.draft.quoted_text.is_some());
        assert!(prep.draft.in_reply_to.is_some());
        assert_eq!(prep.draft.attachments.len(), 1);
        assert_eq!(prep.smtp.tls, mail_send::TlsMode::None, "demo 账号 SMTP 走本地明文");

        // 发给本地 mock SMTP
        let port = spawn_mock_smtp();
        let mut cfg = prep.smtp.clone();
        cfg.host = "127.0.0.1".into();
        cfg.port = port;
        let built = mail_send::build_message(&prep.draft).unwrap();
        mail_send::send_built(&cfg, &built).unwrap();

        // 保存已发送并归并 → 应回到原对话
        let (saved_id, tid) = save_sent_to_store(&st.store, id, &built.raw).unwrap();
        assert_eq!(tid, Some(q1.id), "回复应归并进原对话");
        let msgs_after = st.store.thread_messages(q1.id).unwrap();
        assert_eq!(msgs_after.len(), msgs_before.len() + 1);
        let sent = msgs_after.iter().find(|m| m.id == saved_id).unwrap();
        assert_eq!(sent.folder, FOLDER_SENT);
        assert!(sent.is_read, "已发送消息默认已读");
        assert_eq!(
            sent.attachments[0].filename.as_deref(),
            Some("approval.txt")
        );
        let t_after = st.store.thread(q1.id).unwrap().unwrap();
        assert!(t_after.folders.contains(&FOLDER_SENT.to_string()));
        assert_eq!(t_after.total_count, msgs_before.len() + 1);
        // 已发送文件夹列表里也能看到该对话
        let sent_list = thread_summaries(&st, id, FOLDER_SENT).unwrap();
        assert!(sent_list.iter().any(|t| t.id == q1.id));
    }

    #[test]
    fn oauth_callback_extracts_code_and_rejects_bad_state() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let mut flow = OAuthFlow {
            cfg: oauth2::OAuthConfig::new(
                "http://127.0.0.1/auth",
                "http://127.0.0.1/token",
                "cid",
                &[],
            ),
            redirect_uri: format!("http://127.0.0.1:{port}/callback"),
            code_verifier: "v".into(),
            state: "st-1".into(),
            listener,
            code: None,
            error: None,
            created_at: 0,
        };
        let h = std::thread::spawn(move || {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            // 第一次：state 错误 → 应被拒绝
            let _ = s.write_all(
                b"GET /callback?code=evil&state=WRONG HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            );
            let mut buf = [0u8; 256];
            let _ = s.read(&mut buf);
            drop(s);

            let mut s2 = TcpStream::connect(("127.0.0.1", port)).unwrap();
            // 第二次：正确 state → 得到 code
            let _ = s2.write_all(
                b"GET /callback?code=abc123&state=st-1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            );
            let _ = s2.read(&mut buf);
        });
        let mut status = String::new();
        let mut saw_error = false;
        for _ in 0..80 {
            let r = poll_flow(&mut flow);
            status = r.status.clone();
            if status == "error" {
                saw_error = true;
                flow.error = None; // 清掉第一次的错误，继续等第二次回调
                continue;
            }
            if status == "ready" {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        h.join().unwrap();
        assert!(saw_error, "state 不匹配应报错拒绝");
        assert_eq!(status, "ready");
        assert_eq!(flow.code.as_deref(), Some("abc123"));
    }

    #[test]
    fn url_query_helpers() {
        let q = parse_query("code=a%2Bb&state=st%3D1&empty=");
        assert_eq!(q.get("code").map(String::as_str), Some("a+b"));
        assert_eq!(q.get("state").map(String::as_str), Some("st=1"));
        assert_eq!(q.get("empty").map(String::as_str), Some(""));
        let extra = parse_extra_params("access_type=offline&prompt=consent");
        assert_eq!(
            extra,
            vec![
                ("access_type".to_string(), "offline".to_string()),
                ("prompt".to_string(), "consent".to_string())
            ]
        );
        assert_eq!(guess_content_type("a.PDF"), "application/pdf");
        assert_eq!(guess_content_type("noext"), "application/octet-stream");
    }

    #[test]
    fn smtp_config_covers_demo_password_and_oauth2() {
        // demo 账号：明文 + 无认证
        let demo = demo_account_row();
        let cfg = smtp_config_for(&demo, None).unwrap();
        assert_eq!(cfg.tls, mail_send::TlsMode::None);
        assert!(matches!(cfg.auth, mail_send::SmtpAuth::None));

        // 密码账号：465 → Wrapper；587 → StartTls
        let mut acc = AccountRow {
            email: "u@example.com".into(),
            smtp_host: "smtp.example.com".into(),
            smtp_port: 465,
            smtp_tls: true,
            auth_kind: "password".into(),
            ..Default::default()
        };
        let pw = Secret {
            password: Some("p".into()),
            ..Default::default()
        };
        let cfg = smtp_config_for(&acc, Some(&pw)).unwrap();
        assert_eq!(cfg.tls, mail_send::TlsMode::Wrapper);
        assert!(matches!(&cfg.auth, mail_send::SmtpAuth::Password { user, pass } if user == "u@example.com" && pass == "p"));
        acc.smtp_port = 587;
        let cfg = smtp_config_for(&acc, Some(&pw)).unwrap();
        assert_eq!(cfg.tls, mail_send::TlsMode::StartTls);
        assert!(smtp_config_for(&acc, None).is_err(), "缺少凭据应报错");

        // OAuth2 账号：XOAuth2（access_token 作为 bearer）
        let oau = AccountRow {
            email: "o@example.com".into(),
            smtp_host: "smtp.example.com".into(),
            smtp_port: 587,
            smtp_tls: true,
            auth_kind: "oauth2".into(),
            ..Default::default()
        };
        let tok = Secret {
            access_token: Some("tok-1".into()),
            ..Default::default()
        };
        let cfg = smtp_config_for(&oau, Some(&tok)).unwrap();
        assert!(matches!(&cfg.auth, mail_send::SmtpAuth::XOAuth2 { user, access_token } if user == "o@example.com" && access_token == "tok-1"));
        assert!(smtp_config_for(&oau, Some(&Secret::default())).is_err());

        // 空 SMTP 主机 → 明确报错
        let nohost = AccountRow {
            email: "x@example.com".into(),
            ..Default::default()
        };
        assert!(smtp_config_for(&nohost, None).unwrap_err().contains("未配置 SMTP"));
    }

    // -----------------------------------------------------------------------
    // S3：设置 / 草稿 / 搜索 / 传统视图 / 安全 HTML
    // -----------------------------------------------------------------------

    #[test]
    fn settings_defaults_update_and_validation() {
        let (st, _id) = demo_state();
        let v = settings_view(&st).unwrap();
        assert_eq!(v.theme, "light");
        assert_eq!(v.remote_images, "block");
        assert_eq!(v.sync_interval_min, 15);
        assert_eq!(v.signature, "");
        assert_eq!(v.license, "MIT");
        assert!(!v.translate_enabled, "翻译按钮默认关闭");
        assert_eq!(v.translate_target_lang, "zh");
        assert!(!v.version.is_empty());
        assert!(v.data_dir.len() > 0 && v.db_path.ends_with("mail.db"));
        assert!(v.log_path.ends_with("app.log"));

        let v = apply_settings_update(
            &st,
            &SettingsUpdate {
                theme: Some("dark".into()),
                remote_images: Some("allow".into()),
                sync_interval_min: Some(30),
                signature: Some("张三\n销售部".into()),
                remote_allow_senders: Some(vec!["Boss@Example.com".into(), "@trusted.org".into(), "Boss@example.com".into()]),
                translate_enabled: Some(true),
                translate_target_lang: Some("zh".into()),
                html_night_soften: Some(true),
            },
        )
        .unwrap();
        assert_eq!(v.theme, "dark");
        assert_eq!(v.remote_images, "allow");
        assert_eq!(v.sync_interval_min, 30);
        assert_eq!(v.signature, "张三\n销售部");
        assert_eq!(
            v.remote_allow_senders,
            vec!["boss@example.com".to_string(), "@trusted.org".to_string()],
            "白名单应规范化小写并去重"
        );
        assert!(v.translate_enabled, "翻译开关应保存为开启");
        assert_eq!(v.translate_target_lang, "zh");
        assert!(v.html_night_soften, "夜间柔化开关应保存为开启");

        // 部分更新保留其它键
        let v = apply_settings_update(
            &st,
            &SettingsUpdate {
                theme: None,
                remote_images: None,
                sync_interval_min: Some(0),
                signature: None,
                remote_allow_senders: None,
                translate_enabled: None,
                translate_target_lang: None,
                html_night_soften: None,
            },
        )
        .unwrap();
        assert_eq!(v.theme, "dark");
        assert_eq!(v.remote_images, "allow");
        assert_eq!(v.sync_interval_min, 0);
        assert!(v.translate_enabled, "部分更新不应重置翻译开关");
        assert!(v.html_night_soften, "部分更新不应重置夜间柔化开关");

        // 非法值拒绝
        let bad = |p: SettingsUpdate| apply_settings_update(&st, &p).unwrap_err();
        assert!(bad(SettingsUpdate { theme: Some("blue".into()), ..Default::default() }).contains("light / dark"));
        assert!(bad(SettingsUpdate { remote_images: Some("always".into()), ..Default::default() }).contains("block / allow"));
        assert!(bad(SettingsUpdate { sync_interval_min: Some(9999), ..Default::default() }).contains("1440"));
        let long = "x".repeat(2001);
        assert!(bad(SettingsUpdate { signature: Some(long), ..Default::default() }).contains("2000"));
        assert!(bad(SettingsUpdate {
            remote_allow_senders: Some(vec!["not-an-email".into()]),
            ..Default::default()
        })
        .contains("白名单条目无效"));
        assert!(bad(SettingsUpdate {
            remote_allow_senders: Some(vec!["a@b.com@c.com".into()]),
            ..Default::default()
        })
        .contains("白名单条目无效"));
        assert!(bad(SettingsUpdate {
            translate_target_lang: Some("en".into()),
            ..Default::default()
        })
        .contains("简体中文"));

        // 离线翻译状态：全新测试库未安装模型（运行时不强求）
        let ts = translation_status_view(&st);
        assert!(!ts.model_installed);
        assert_eq!(ts.model_id, translate::MODEL_ID);
        assert!(ts.download_size_bytes > 100 * 1024 * 1024);
        assert!(ts.model_dir.contains("models"));
    }

    #[test]
    fn drafts_save_list_get_delete_and_send_cleanup() {
        let (st, id) = demo_state();
        let q1 = st
            .store
            .threads(id)
            .unwrap()
            .into_iter()
            .find(|t| t.subject == "Q1 Budget review")
            .unwrap();
        let orig = st.store.thread_messages(q1.id).unwrap()[0].id;

        // 新建草稿（含附件）
        let input = DraftInput {
            id: None,
            kind: "reply".into(),
            reply_to: Some(orig),
            to: vec!["bob@acme.io".into()],
            cc: vec![],
            bcc: vec![],
            subject: "Re: Q1 Budget review".into(),
            body: "草稿正文：先写一半".into(),
            attachments: vec![AttachmentInput {
                filename: "note.txt".into(),
                content_type: String::new(),
                base64: base64::engine::general_purpose::STANDARD.encode(b"draft-att"),
            }],
        };
        let d = do_save_draft(&st, &input).unwrap();
        assert!(d.id > 0);
        assert_eq!(d.kind, "reply");
        assert_eq!(d.reply_to, Some(orig));
        assert_eq!(d.attachments.len(), 1);
        assert_eq!(d.attachments[0].filename, "note.txt");
        assert_eq!(d.attachments[0].content_type, "text/plain", "缺省类型按扩展名补");
        assert_eq!(
            d.attachments[0].base64,
            base64::engine::general_purpose::STANDARD.encode(b"draft-att"),
            "附件字节从文件读回后应保持原内容"
        );
        // 草稿附件落在文件目录，元数据在 draft_attachment 表
        let metas = st.store.draft_attachments(d.id).unwrap();
        assert_eq!(metas.len(), 1);
        assert_eq!(metas[0].filename, "note.txt");
        assert!(metas[0].local_path.starts_with("draft-attachments/"));
        let draft_file = st.store.root().join(&metas[0].local_path);
        assert_eq!(std::fs::read(&draft_file).unwrap(), b"draft-att");

        let list = do_list_drafts(&st).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, d.id);
        assert_eq!(list[0].attachment_count, 1);
        assert!(list[0].snippet.contains("草稿正文"));

        // 续写更新同一草稿
        let mut edit = input;
        edit.id = Some(d.id);
        edit.body = "草稿正文：已写完".into();
        edit.attachments.clear();
        let d2 = do_save_draft(&st, &edit).unwrap();
        assert_eq!(d2.id, d.id);
        assert_eq!(d2.body, "草稿正文：已写完");
        assert!(d2.attachments.is_empty());
        assert!(!draft_file.exists(), "移除附件后旧文件应清理");
        assert_eq!(do_list_drafts(&st).unwrap().len(), 1);

        // 通过 get_draft 再读一次（草稿附件已清空）
        let row = st.store.draft(d.id).unwrap().unwrap();
        let view = draft_to_view(&st.store, &row).unwrap();
        assert!(view.attachments.is_empty());

        // 校验错误
        let mut bad = edit.clone();
        bad.id = Some(999_999);
        assert!(do_save_draft(&st, &bad).unwrap_err().contains("草稿不存在"));
        let mut bad = edit.clone();
        bad.kind = "weird".into();
        assert!(do_save_draft(&st, &bad).unwrap_err().contains("未知的草稿类型"));
        let mut bad = edit.clone();
        bad.reply_to = Some(999_999);
        assert!(do_save_draft(&st, &bad).unwrap_err().contains("原消息不存在"));
        let mut bad = edit.clone();
        bad.attachments = vec![AttachmentInput {
            filename: "x.bin".into(),
            content_type: String::new(),
            base64: "!!!not-base64!!!".into(),
        }];
        assert!(do_save_draft(&st, &bad).unwrap_err().contains("base64"));

        // 发送（走 mock SMTP）后草稿自动删除
        let port = spawn_mock_smtp();
        let mut prep = prepare_send(
            &st,
            &SendInput {
                account_id: None,
                kind: "reply".into(),
                to: vec!["bob@acme.io".into()],
                cc: vec![],
                bcc: vec![],
                subject: "Re: Q1 Budget review".into(),
                body: "从草稿发出的正文".into(),
                reply_to: Some(orig),
                attachments: vec![],
                draft_id: Some(d.id),
            },
        )
        .unwrap();
        prep.smtp.host = "127.0.0.1".into();
        prep.smtp.port = port;
        let built = mail_send::build_message(&prep.draft).unwrap();
        mail_send::send_built(&prep.smtp, &built).unwrap();
        let (_, tid) = save_sent_to_store(&st.store, id, &built.raw).unwrap();
        assert_eq!(tid, Some(q1.id));
        st.store.delete_draft(d.id).unwrap();
        assert!(st.store.draft(d.id).unwrap().is_none());
        assert!(do_list_drafts(&st).unwrap().is_empty());
    }

    #[test]
    fn search_and_traditional_views_use_same_data() {
        let (st, id) = demo_state();
        // 搜索：演示数据 "budget"（FTS5）命中 Q1 对话里的邮件
        let hits = do_search(&st, "budget", Some(20)).unwrap();
        assert!(!hits.is_empty(), "演示数据应能搜到 budget");
        assert!(hits.iter().any(|h| h.thread_id == Some(
            st.store.threads(id).unwrap().into_iter().find(|t| t.subject == "Q1 Budget review").unwrap().id
        )));
        assert!(do_search(&st, "   ", None).unwrap().is_empty());

        // 传统视图列表：收件箱 11 封按时间降序
        let inbox = do_list_messages(&st, FOLDER_INBOX).unwrap();
        assert_eq!(inbox.len(), 11);
        let times: Vec<i64> = inbox.iter().map(|m| m.date_timestamp.unwrap_or(0)).collect();
        let mut sorted = times.clone();
        sorted.sort_by(|a, b| b.cmp(a));
        assert_eq!(times, sorted, "传统列表应按时间倒序");
        assert!(inbox.iter().any(|m| m.has_attachments));

        // 选一封打开：返回完整详情 + 清洗后的 HTML 文档；并自动标已读
        let target = inbox.iter().find(|m| m.has_attachments).unwrap();
        let detail = do_get_message(&st, target.id).unwrap();
        assert_eq!(detail.id, target.id);
        assert!(detail.is_read);
        assert!(detail.html_blocked.is_some());
        assert!(detail.html_remote.is_some());
        assert!(detail.html_blocked.as_ref().unwrap().contains("default-src 'none'"));
        let sm = st.store.message(target.id).unwrap().unwrap();
        assert!(sm.is_read, "打开后应标为已读");

        // 单消息星标/未读/删除
        assert!(st.store.toggle_message_star(target.id).unwrap());
        assert!(st.store.message(target.id).unwrap().unwrap().is_starred);
        st.store.set_message_read(target.id, false).unwrap();
        assert!(!st.store.message(target.id).unwrap().unwrap().is_read);
        st.store.trash_message(target.id).unwrap();
        let inbox2 = do_list_messages(&st, FOLDER_INBOX).unwrap();
        assert_eq!(inbox2.len(), 10);
        let trash = do_list_messages(&st, FOLDER_TRASH).unwrap();
        assert_eq!(trash.len(), 1);
        assert_eq!(trash[0].id, target.id);

        // 与对话视图共享同一份数据：垃圾箱里的消息仍属于原对话，对话消息总数不变
        let t = st.store.thread(target.thread_id.unwrap()).unwrap().unwrap();
        assert_eq!(t.total_count, 6);
        assert!(t.folders.contains(&FOLDER_TRASH.to_string()));
    }

    #[test]
    fn html_documents_sanitize_script_and_block_remote_images() {
        let html = r#"<style>.c{color:#123456;background:url(https://tracker.example/bg.png)}</style><p class="c" style="font-size:13px;background:url(https://tracker.example/bg.png)">Hello <b>world</b></p><script>window.__pwned = true; alert(1)</script><img src="https://tracker.example/pixel.gif" alt="pixel"><a href="javascript:alert(2)">bad link</a><a href="https://example.com">good link</a>"#;
        let (blocked_doc, remote_doc) = html_documents(Some(html));
        let b = blocked_doc.unwrap();
        let r = remote_doc.unwrap();
        assert!(b.contains("Hello <b>world</b>"));
        // 仅保留文档末尾注入的固定高度上报脚本（按 CSP 哈希放行）；邮件里的脚本已被剥离
        assert_eq!(b.matches("<script>").count(), 1, "{b}");
        assert!(b.contains(sanitize::FRAME_SCRIPT));
        assert!(!b.contains("__pwned"));
        assert!(!b.contains("javascript:"));
        assert!(!b.contains("tracker.example"));
        assert!(b.contains("remote-img-blocked"));
        assert!(b.contains("good link"));
        assert!(b.contains("rel=\"noopener noreferrer nofollow\""));
        assert!(b.contains("default-src 'none'"));
        assert!(b.contains("img-src data:;"));
        // 邮件 CSS：安全声明保留，远程背景在默认阻止模式下移除
        assert!(b.contains("<style>.c{color:#123456}</style>"), "{b}");
        assert!(b.contains("class=\"c\""), "{b}");
        assert!(b.contains("style=\"font-size:13px\""), "{b}");
        // 允许远程图片版本：仅当用户显式切换时使用
        assert!(r.contains("tracker.example/pixel.gif"));
        assert!(r.contains("referrerpolicy=\"no-referrer\""));
        assert!(r.contains("img-src data: https: http:"));
        assert!(!r.contains("__pwned"));
        assert_eq!(r.matches("<script>").count(), 1, "{r}");
        assert!(!r.contains("script-src 'none'"));
        // 允许远程图片时仍只放行固定脚本哈希
        assert!(r.contains(&format!("script-src '{}'", sanitize::frame_script_sha256())));
        // 允许远程图片时 CSS 背景图保留
        assert!(r.contains(".c{color:#123456;background:url(https://tracker.example/bg.png)}"), "{r}");
        assert!(html_documents(None).0.is_none());
        assert!(html_documents(Some("   ")).0.is_none());
    }

    #[test]
    fn plain_body_falls_back_to_html_text() {
        let m = mime::Message {
            subject: Some("HTML only".into()),
            body_html: Some("<p>你好，<b>张三</b>：</p><p>请查收附件。</p>".into()),
            ..Default::default()
        };
        let t = plain_body(&m);
        assert!(t.contains("你好，张三："));
        assert!(t.contains("请查收附件。"));
        assert!(!t.contains("<p>"));
    }


    #[test]
    fn imap_since_date_formats_and_civil_conversion() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_809), (2026, 12, 22));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        let d = imap_date_days_ago(120);
        // 形如 24-Aug-2026：日无前导 0，英文月份缩写
        let parts: Vec<&str> = d.split('-').collect();
        assert_eq!(parts.len(), 3, "日期格式应为 d-Mon-yyyy: {d}");
        assert!(!parts[0].starts_with('0'));
        assert!(!parts[0].is_empty());
        assert!(parts[0].parse::<u32>().is_ok());
        assert!(
            ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
                .contains(&parts[1]),
            "月份缩写无效: {d}"
        );
        assert_eq!(parts[2].len(), 4);
    }

    #[test]
    fn header_only_message_parses_date_for_sorting() {
        let raw = b"Date: Tue, 22 Dec 2026 12:38:20 +0000\r\nSubject: hi\r\nMessage-ID: <h1@x>\r\n\r\n";
        let m = mime_core::parse(raw).unwrap();
        assert_eq!(m.date_timestamp, Some(1_797_943_100));
        assert_eq!(m.subject.as_deref(), Some("hi"));
    }


    #[test]
    fn external_links_only_allow_browser_mailto_tel() {
        assert!(is_openable_external("https://example.com/a?b=1&c=2"));
        assert!(is_openable_external("HTTP://EXAMPLE.COM"));
        assert!(is_openable_external("mailto:someone@example.com"));
        assert!(is_openable_external("tel:+8613800000000"));
        assert!(!is_openable_external("javascript:alert(1)"));
        assert!(!is_openable_external("JavaScript:alert(1)"));
        assert!(!is_openable_external("file:///C:/Windows/System32/calc.exe"));
        assert!(!is_openable_external("cmd:/c calc"));
        assert!(!is_openable_external("data:text/html,<script>1</script>"));
        assert!(!is_openable_external("about:blank"));
        assert!(!is_openable_external("https://example.com/\u{0000}"));
        assert!(!is_openable_external(""));
    }

    // -----------------------------------------------------------------------
    // 真增量同步（进程内 mock IMAP：SELECT UIDVALIDITY/UIDNEXT + UID SEARCH + UID FETCH）
    // -----------------------------------------------------------------------

    #[derive(Clone)]
    struct MockImapMsg {
        uid: u32,
        seen: bool,
        raw: Vec<u8>,
    }

    struct MockImap {
        uid_validity: u32,
        msgs: Vec<MockImapMsg>,
    }

    type SharedMockImap = std::sync::Arc<std::sync::Mutex<MockImap>>;

    /// 极简 IMAP sequence-set 解析（支持 `a:b`、`*`、逗号列表）。
    fn parse_uid_set(set: &str, max_uid: u32) -> std::collections::HashSet<u32> {
        let mut out = std::collections::HashSet::new();
        if max_uid == 0 {
            return out;
        }
        let at = |s: &str| -> u32 {
            if s == "*" {
                max_uid
            } else {
                s.parse::<u32>().unwrap_or(0)
            }
        };
        for part in set.split(',') {
            if let Some((a, b)) = part.split_once(':') {
                let (x, y) = (at(a), at(b));
                let (lo, hi) = if x <= y { (x, y) } else { (y, x) };
                for u in lo..=hi {
                    if u >= 1 {
                        out.insert(u);
                    }
                }
            } else {
                let u = at(part);
                if u >= 1 {
                    out.insert(u);
                }
            }
        }
        out
    }

    /// 启动本地 mock IMAP 服务器；返回端口与可修改的状态（增删邮件 / 改 UIDVALIDITY）。
    fn spawn_mock_imap(uid_validity: u32, msgs: Vec<MockImapMsg>) -> (u16, SharedMockImap) {
        use std::io::Write as _;
        use std::sync::{Arc, Mutex as StdMutex};
        let state: SharedMockImap = Arc::new(StdMutex::new(MockImap {
            uid_validity,
            msgs,
        }));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let st = state.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut stream) = conn else { break };
                let st = st.clone();
                std::thread::spawn(move || {
                    let _ = stream.write_all(b"* OK [CAPABILITY IMAP4rev1] mock ready\r\n");
                    let Ok(rs) = stream.try_clone() else { return };
                    let mut reader = BufReader::new(rs);
                    loop {
                        let mut line = String::new();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => return,
                            Ok(_) => {}
                        }
                        let text = line.trim_end_matches(['\r', '\n']);
                        let mut parts = text.splitn(3, ' ');
                        let tag = parts.next().unwrap_or("").to_string();
                        let cmd = parts.next().unwrap_or("").to_ascii_uppercase();
                        let rest = parts.next().unwrap_or("");
                        let resp: Vec<u8> = match cmd.as_str() {
                            "CAPABILITY" => format!(
                                "* CAPABILITY IMAP4rev1\r\n{tag} OK CAPABILITY completed\r\n"
                            )
                            .into_bytes(),
                            "LOGIN" | "NOOP" => format!("{tag} OK {cmd} completed\r\n").into_bytes(),
                            "LOGOUT" => format!(
                                "* BYE mock logging out\r\n{tag} OK LOGOUT completed\r\n"
                            )
                            .into_bytes(),
                            "SELECT" | "EXAMINE" => {
                                let g = st.lock().unwrap();
                                let n = g.msgs.len();
                                let next =
                                    g.msgs.iter().map(|m| m.uid).max().unwrap_or(0) + 1;
                                format!(
                                    "* {n} EXISTS\r\n* 0 RECENT\r\n* OK [UIDVALIDITY {uv}] UIDs valid\r\n* OK [UIDNEXT {next}] Predicted next UID\r\n{tag} OK [READ-WRITE] SELECT completed\r\n",
                                    uv = g.uid_validity
                                )
                                .into_bytes()
                            }
                            "UID" => {
                                let (sub, args) = rest.split_once(' ').unwrap_or((rest, ""));
                                match sub.to_ascii_uppercase().as_str() {
                                    "SEARCH" => {
                                        let g = st.lock().unwrap();
                                        let mut uids: Vec<u32> =
                                            g.msgs.iter().map(|m| m.uid).collect();
                                        uids.sort_unstable();
                                        let list = uids
                                            .iter()
                                            .map(|u| u.to_string())
                                            .collect::<Vec<_>>()
                                            .join(" ");
                                        let head = if list.is_empty() {
                                            "* SEARCH\r\n".to_string()
                                        } else {
                                            format!("* SEARCH {list}\r\n")
                                        };
                                        format!("{head}{tag} OK SEARCH completed\r\n")
                                            .into_bytes()
                                    }
                                    "FETCH" => {
                                        let (set, items) =
                                            args.split_once(' ').unwrap_or((args, ""));
                                        let g = st.lock().unwrap();
                                        let mut sorted: Vec<&MockImapMsg> =
                                            g.msgs.iter().collect();
                                        sorted.sort_by_key(|m| m.uid);
                                        let header_only = items.contains("HEADER");
                                        let max_uid =
                                            sorted.last().map(|m| m.uid).unwrap_or(0);
                                        let want = parse_uid_set(set, max_uid);
                                        let mut out: Vec<u8> = Vec::new();
                                        for (i, m) in sorted.iter().enumerate() {
                                            if !want.contains(&m.uid) {
                                                continue;
                                            }
                                            let data: &[u8] = if header_only {
                                                match m
                                                    .raw
                                                    .windows(4)
                                                    .position(|w| w == b"\r\n\r\n")
                                                {
                                                    Some(pos) => &m.raw[..pos + 4],
                                                    None => &m.raw[..],
                                                }
                                            } else {
                                                &m.raw[..]
                                            };
                                            let flags = if m.seen { "\\Seen" } else { "" };
                                            let section = if header_only {
                                                "BODY[HEADER]"
                                            } else {
                                                "BODY[]"
                                            };
                                            out.extend_from_slice(
                                                format!(
                                                    "* {} FETCH (UID {} FLAGS ({flags}) {section} {{{}}}\r\n",
                                                    i + 1,
                                                    m.uid,
                                                    data.len()
                                                )
                                                .as_bytes(),
                                            );
                                            out.extend_from_slice(data);
                                            out.extend_from_slice(b")\r\n");
                                        }
                                        out.extend_from_slice(
                                            format!("{tag} OK FETCH completed\r\n").as_bytes(),
                                        );
                                        out
                                    }
                                    _ => format!("{tag} OK OK\r\n").into_bytes(),
                                }
                            }
                            _ => format!("{tag} OK OK\r\n").into_bytes(),
                        };
                        let logout = cmd == "LOGOUT";
                        let _ = stream.write_all(&resp);
                        let _ = stream.flush();
                        if logout {
                            return;
                        }
                    }
                });
            }
        });
        (port, state)
    }

    fn raw_mail(mid: &str, subject: &str, date: &str) -> Vec<u8> {
        format!(
            "From: Bob <bob@example.com>\r\nTo: Alice <alice@example.com>\r\nSubject: {subject}\r\nDate: {date}\r\nMessage-ID: <{mid}>\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nBody of {subject}\r\n"
        )
        .into_bytes()
    }

    fn sync_once(
        port: u16,
        prev: Option<&storage::FolderSyncState>,
        local_uids: &[(i64, u32)],
    ) -> InboxSyncOutcome {
        sync_inbox_imap(
            "127.0.0.1",
            port,
            false,
            ImapAuth::Password {
                user: "alice@example.com",
                pass: "pw",
            },
            prev,
            local_uids,
        )
        .unwrap()
    }

    #[test]
    fn incremental_sync_fetches_only_new_uids_and_reconciles_remote_deletes() {
        let msgs = vec![
            MockImapMsg {
                uid: 5,
                seen: false,
                raw: raw_mail("inc-a@x", "Alpha", "Mon, 21 Dec 2026 09:00:00 +0800"),
            },
            MockImapMsg {
                uid: 6,
                seen: true,
                raw: raw_mail("inc-b@x", "Beta", "Mon, 21 Dec 2026 10:00:00 +0800"),
            },
            MockImapMsg {
                uid: 7,
                seen: false,
                raw: raw_mail("inc-c@x", "Gamma", "Mon, 21 Dec 2026 11:00:00 +0800"),
            },
        ];
        let (port, state) = spawn_mock_imap(42, msgs);

        // 1) 首次同步（无水位）：基线取全部 3 封，水位 = UIDNEXT - 1 = 7
        let out = sync_once(port, None, &[]);
        assert!(out.baseline && !out.reset);
        assert_eq!(out.uid_validity, Some(42));
        assert_eq!(out.uid_next, Some(8));
        assert_eq!(out.last_uid, 7);
        assert_eq!(out.failed, 0);
        assert_eq!(
            out.mails.iter().map(|m| m.uid).collect::<Vec<_>>(),
            vec![5, 6, 7],
            "基线按 Date 升序返回全部邮件"
        );
        assert!(out.mails.iter().find(|m| m.uid == 6).unwrap().seen);

        let store = Store::open_in_memory().unwrap();
        let acc = store
            .insert_account(&storage::AccountRow {
                email: "alice@example.com".into(),
                ..Default::default()
            })
            .unwrap();
        let applied = apply_folder_sync(&store, acc, FOLDER_INBOX, out).unwrap();
        assert_eq!((applied.inserted, applied.updated, applied.removed), (3, 0, 0));
        let state_row = store.folder_sync(acc, FOLDER_INBOX).unwrap().unwrap();
        assert_eq!(state_row.uid_validity, Some(42));
        assert_eq!(state_row.last_uid, 7);
        assert_eq!(state_row.uid_next, Some(8));
        assert!(state_row.last_sync_at > 0);

        let uids = store.folder_message_uids(acc, FOLDER_INBOX).unwrap();
        assert_eq!(uids.len(), 3);
        let id_of = |want: u32| uids.iter().find(|(_, u)| *u == want).unwrap().0;
        assert!(store.message(id_of(6)).unwrap().unwrap().is_read, "服务器 \\Seen → 新消息已读");
        assert!(!store.message(id_of(5)).unwrap().unwrap().is_read);
        assert_eq!(store.message(id_of(5)).unwrap().unwrap().uid, Some(5));

        // 2) 远端：删除 UID 6（Beta），新增 UID 8（Delta，服务器已读）
        {
            let mut g = state.lock().unwrap();
            g.msgs.retain(|m| m.uid != 6);
            g.msgs.push(MockImapMsg {
                uid: 8,
                seen: true,
                raw: raw_mail("inc-d@x", "Delta", "Tue, 22 Dec 2026 09:00:00 +0800"),
            });
        }
        let out2 = sync_once(
            port,
            store.folder_sync(acc, FOLDER_INBOX).unwrap().as_ref(),
            &store.folder_message_uids(acc, FOLDER_INBOX).unwrap(),
        );
        assert!(!out2.baseline && !out2.reset);
        assert_eq!(
            out2.mails.iter().map(|m| m.uid).collect::<Vec<_>>(),
            vec![8],
            "只拉取大于水位的 UID 8，不重复下载 5/7"
        );
        assert!(out2.mails[0].seen);
        assert_eq!(out2.removed_ids, vec![id_of(6)], "UID 6 不在服务器现存集合 → 本地移除");
        assert_eq!(out2.last_uid, 8, "水位推进到 UIDNEXT-1 = 8");
        assert_eq!(out2.uid_next, Some(9));

        let applied2 = apply_folder_sync(&store, acc, FOLDER_INBOX, out2).unwrap();
        assert_eq!((applied2.inserted, applied2.updated, applied2.removed), (1, 0, 1));
        assert!(store.message(id_of(6)).unwrap().is_none(), "远端删除的本地副本已清除");
        assert!(store.message(id_of(5)).unwrap().is_some());
        assert!(store.message(id_of(7)).unwrap().is_some());
        assert!(store.search(acc, "Beta", 10).unwrap().is_empty(), "FTS 同步清理");
        let new_ids: Vec<i64> = store
            .folder_message_uids(acc, FOLDER_INBOX)
            .unwrap()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(new_ids.len(), 3);
        let delta_id = *new_ids.iter().max().unwrap();
        assert!(store.message(delta_id).unwrap().unwrap().is_read);
        assert_eq!(store.folder_sync(acc, FOLDER_INBOX).unwrap().unwrap().last_uid, 8);

        // 3) 无变化：不发任何正文 FETCH、不删任何消息
        let out3 = sync_once(
            port,
            store.folder_sync(acc, FOLDER_INBOX).unwrap().as_ref(),
            &store.folder_message_uids(acc, FOLDER_INBOX).unwrap(),
        );
        assert!(!out3.baseline && !out3.reset);
        assert!(out3.mails.is_empty());
        assert!(out3.removed_ids.is_empty());
        assert_eq!(out3.last_uid, 8);
    }

    #[test]
    fn uidvalidity_change_resets_local_inbox_and_rebuilds_baseline() {
        let msgs = vec![
            MockImapMsg {
                uid: 10,
                seen: false,
                raw: raw_mail("uv-old-1@x", "Before reset one", "Mon, 21 Dec 2026 09:00:00 +0800"),
            },
            MockImapMsg {
                uid: 11,
                seen: true,
                raw: raw_mail("uv-old-2@x", "Before reset two", "Mon, 21 Dec 2026 10:00:00 +0800"),
            },
        ];
        let (port, state) = spawn_mock_imap(100, msgs);
        let store = Store::open_in_memory().unwrap();
        let acc = store
            .insert_account(&storage::AccountRow {
                email: "alice@example.com".into(),
                ..Default::default()
            })
            .unwrap();
        let out = sync_once(port, None, &[]);
        assert!(out.baseline && !out.reset);
        assert_eq!(out.last_uid, 11, "UIDNEXT 12 → 水位 11");
        apply_folder_sync(&store, acc, FOLDER_INBOX, out).unwrap();
        let old_ids: Vec<i64> = store
            .folder_messages(acc, FOLDER_INBOX)
            .unwrap()
            .iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(old_ids.len(), 2);
        // 本地改状态（星标 / 未读）模拟离线期间的变化
        store.toggle_message_star(old_ids[0]).unwrap();
        store.set_message_read(old_ids[1], false).unwrap();

        // 服务器重建邮箱：UIDVALIDITY 100 → 200，UID 重新从 1 开始
        {
            let mut g = state.lock().unwrap();
            g.uid_validity = 200;
            g.msgs = vec![
                MockImapMsg {
                    uid: 1,
                    seen: false,
                    raw: raw_mail("uv-new-1@x", "After reset one", "Mon, 21 Dec 2026 09:00:00 +0800"),
                },
                MockImapMsg {
                    uid: 2,
                    seen: true,
                    raw: raw_mail("uv-new-2@x", "After reset two", "Mon, 21 Dec 2026 10:00:00 +0800"),
                },
            ];
            // 再加一封“新到”的 UID 3：基线按 Date 取最新，应包含它
            g.msgs.push(MockImapMsg {
                uid: 3,
                seen: false,
                raw: raw_mail("uv-new-3@x", "After reset three", "Tue, 22 Dec 2026 08:00:00 +0800"),
            });
        }
        let out2 = sync_once(
            port,
            store.folder_sync(acc, FOLDER_INBOX).unwrap().as_ref(),
            &store.folder_message_uids(acc, FOLDER_INBOX).unwrap(),
        );
        assert!(out2.reset && out2.baseline, "UIDVALIDITY 变化 → 重置并按基线重建");
        assert_eq!(out2.uid_validity, Some(200));
        assert_eq!(out2.last_uid, 3);
        assert!(out2.removed_ids.is_empty());
        assert_eq!(out2.mails.len(), 3);

        let applied = apply_folder_sync(&store, acc, FOLDER_INBOX, out2).unwrap();
        assert!(applied.reset);
        assert_eq!(applied.removed, 2, "清空旧 INBOX 的两封");
        assert_eq!(applied.inserted, 3);
        let now_msgs = store.folder_messages(acc, FOLDER_INBOX).unwrap();
        assert_eq!(now_msgs.len(), 3);
        assert!(now_msgs.iter().all(|m| !old_ids.contains(&m.id)), "旧消息行已清除重建");
        assert!(store.message(old_ids[0]).unwrap().is_none());
        assert!(store.search(acc, "Before reset", 10).unwrap().is_empty());
        assert_eq!(store.search(acc, "After reset", 10).unwrap().len(), 3);
        let st = store.folder_sync(acc, FOLDER_INBOX).unwrap().unwrap();
        assert_eq!(st.uid_validity, Some(200));
        assert_eq!(st.last_uid, 3);
        assert_eq!(st.uid_next, Some(4));
        // 新消息的已读状态重新按服务器 \Seen 判定（旧本地星标/未读不残留）
        let by_uid = |want: u32| {
            store
                .folder_message_uids(acc, FOLDER_INBOX)
                .unwrap()
                .into_iter()
                .find(|(_, u)| *u == want)
                .unwrap()
                .0
        };
        assert!(!store.message(by_uid(1)).unwrap().unwrap().is_read);
        assert!(store.message(by_uid(2)).unwrap().unwrap().is_read);
        assert!(!store.message(by_uid(1)).unwrap().unwrap().is_starred);
    }

    #[test]
    fn incremental_sync_caps_batch_and_resumes_from_watermark() {
        let (port, state) = spawn_mock_imap(
            7,
            vec![MockImapMsg {
                uid: 1,
                seen: false,
                raw: raw_mail("cap-1@x", "Seed", "Mon, 21 Dec 2026 09:00:00 +0800"),
            }],
        );
        // 基线建立水位 1
        let base = sync_once(port, None, &[]);
        assert!(base.baseline);
        assert_eq!(base.last_uid, 1);

        // 一次性新增 505 封（UID 2..=506）
        {
            let mut g = state.lock().unwrap();
            for uid in 2..=506u32 {
                g.msgs.push(MockImapMsg {
                    uid,
                    seen: false,
                    raw: raw_mail(
                        &format!("cap-{uid}@x"),
                        &format!("Bulk {uid}"),
                        "Tue, 22 Dec 2026 09:00:00 +0800",
                    ),
                });
            }
        }
        let prev = storage::FolderSyncState {
            uid_validity: Some(7),
            last_uid: 1,
            uid_next: Some(2),
            last_sync_at: 1,
        };
        let out = sync_once(port, Some(&prev), &[]);
        assert!(!out.baseline && !out.reset);
        assert_eq!(out.mails.len(), SYNC_NEW_BATCH_LIMIT, "单次最多处理 500 封");
        assert_eq!(out.mails.first().unwrap().uid, 2);
        assert_eq!(out.mails.last().unwrap().uid, 501);
        assert_eq!(out.last_uid, 501, "还有剩余新 UID：水位只推进到本批最后");
        assert!(out.removed_ids.is_empty(), "水位之外的未处理 UID 不应被误删");

        // 下一次从 501 继续，取完剩余 5 封
        let prev2 = storage::FolderSyncState {
            uid_validity: Some(7),
            last_uid: out.last_uid,
            uid_next: out.uid_next,
            last_sync_at: 1,
        };
        let out2 = sync_once(port, Some(&prev2), &[]);
        assert_eq!(
            out2.mails.iter().map(|m| m.uid).collect::<Vec<_>>(),
            vec![502, 503, 504, 505, 506]
        );
        assert_eq!(out2.last_uid, 506);
        assert_eq!(out2.uid_next, Some(507));
    }


    #[test]
    fn search_query_parser_handles_filters_phrases_and_bad_dates() {
        let f = parse_search_query(r#"from:Bob@Vendor.test subject:"Quarterly invoice" has:attachment is:unread before:2026-12-31 after:2026-01-01 budget"#);
        assert_eq!(f.from.as_deref(), Some("bob@vendor.test"));
        assert_eq!(f.subject.as_deref(), Some("Quarterly invoice"));
        assert!(f.has_attachment);
        assert_eq!(f.unread, Some(true));
        assert_eq!(f.starred, None);
        assert_eq!(f.before, Some(parse_ymd_utc("2026-12-31").unwrap()));
        assert_eq!(f.after, Some(parse_ymd_utc("2026-01-01").unwrap()));
        assert_eq!(f.text, "budget");

        // 普通文本（含 URL 冒号）保持为自由文本；无效日期不吞词
        let g = parse_search_query("hello https://example.com before:not-a-date is:weird");
        assert_eq!(g.text, "hello https://example.com before:not-a-date is:weird");
        assert!(g.before.is_none() && g.unread.is_none());

        // 日期转换与 civil_from_days 互为逆运算
        for days in [0i64, 1, 19_000, 20_000, 20_800] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
        assert_eq!(parse_ymd_utc("2026-12-25"), Some(days_from_civil(2026, 12, 25) * 86_400));
        assert!(parse_ymd_utc("2026-13-01").is_none());
        assert!(parse_ymd_utc("bad").is_none());
    }

    #[test]
    fn do_search_applies_structured_filters() {
        let (st, _id) = demo_state();
        // 演示语料里至少有一封带附件的邮件
        let hits = do_search(&st, "has:attachment", Some(50)).unwrap();
        assert!(!hits.is_empty(), "演示语料应有带附件邮件");
        let all = do_search(&st, "is:unread", Some(200)).unwrap();
        assert!(all.iter().all(|h| !h.is_read));
        let starred = do_search(&st, "is:starred", Some(50)).unwrap();
        assert!(starred.iter().all(|h| h.is_starred));
        // 自由文本仍走 FTS 兼容路径
        let plain = do_search(&st, "会议", Some(20)).unwrap();
        let structured_txt = do_search(&st, "会议 is:read", Some(20)).unwrap();
        assert!(structured_txt.iter().all(|h| h.is_read));
        assert!(plain.len() >= structured_txt.len());
    }

    #[test]
    fn inline_cid_images_resolve_to_data_urls_in_html_documents() {
        let store = Store::open_in_memory().unwrap();
        let acc = store
            .insert_account(&storage::AccountRow {
                email: "alice@example.com".into(),
                ..Default::default()
            })
            .unwrap();
        let png = vec![0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4];
        let mut msg = mime::Message {
            message_id: Some("cid-1@x".into()),
            subject: Some("Newsletter".into()),
            from: vec![mime::EmailAddress {
                name: Some("Shop".into()),
                address: "shop@example.com".into(),
            }],
            date_timestamp: Some(1_700_000_000),
            body_html: Some(
                r#"<p>Hello</p><img src="cid:LOGO@example.com" alt="logo"><img src="cid:missing@example.com" alt="missing"><img src="https://tracker.test/p.gif" alt="pixel">"#
                    .into(),
            ),
            ..Default::default()
        };
        msg.attachments.push(mime::Attachment {
            filename: Some("logo.png".into()),
            content_type: "image/png".into(),
            size: png.len(),
            content_id: Some("<logo@example.com>".into()),
            is_inline: true,
            data: png.clone(),
        });
        // 非图片类型的 cid 附件不应被映射
        msg.attachments.push(mime::Attachment {
            filename: Some("evil.svg".into()),
            content_type: "image/svg+xml".into(),
            size: 5,
            content_id: Some("vector@example.com".into()),
            is_inline: true,
            data: b"<svg>".to_vec(),
        });
        let id = store
            .upsert_messages(acc, FOLDER_INBOX, &[msg])
            .unwrap()[0];
        let sm = store.message(id).unwrap().unwrap();
        let map = build_cid_map(&store, &sm.attachments);
        assert!(map.contains_key("logo@example.com"));
        assert!(!map.contains_key("vector@example.com"), "SVG 等不安全类型不映射");
        let (blocked, remote) = html_documents_with_cid(sm.msg.body_html.as_deref(), &map);
        let b = blocked.unwrap();
        assert!(b.contains("data:image/png;base64,"), "cid 应替换为 data URL");
        assert!(!b.contains("cid:logo"), "已解析的 cid 不应残留");
        assert!(b.contains("内嵌图片"), "缺失的 cid 仍显示占位");
        assert!(!b.contains("tracker.test"), "远程图片默认仍被阻止");
        let r = remote.unwrap();
        assert!(r.contains("data:image/png;base64,"));
        assert!(r.contains("tracker.test"));
    }

    // 极简写回 mock：支持 LIST 特殊文件夹、UID STORE、UID MOVE、UID EXPUNGE
    struct OutboxMockState {
        seen: bool,
        flagged: bool,
        moved: Vec<String>,
        commands: Vec<String>,
    }

    fn spawn_outbox_mock() -> (u16, std::sync::Arc<std::sync::Mutex<OutboxMockState>>) {
        use std::io::Write as _;
        use std::sync::{Arc, Mutex as StdMutex};
        let state = Arc::new(StdMutex::new(OutboxMockState {
            seen: false,
            flagged: false,
            moved: Vec::new(),
            commands: Vec::new(),
        }));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let st = state.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut stream) = conn else { break };
                let st = st.clone();
                std::thread::spawn(move || {
                    let _ = stream.write_all(b"* OK mock outbox ready\r\n");
                    let Ok(rs) = stream.try_clone() else { return };
                    let mut reader = BufReader::new(rs);
                    loop {
                        let mut line = String::new();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => return,
                            Ok(_) => {}
                        }
                        let text = line.trim_end_matches(['\r', '\n']).to_string();
                        let mut parts = text.splitn(3, ' ');
                        let tag = parts.next().unwrap_or("").to_string();
                        let cmd = parts.next().unwrap_or("").to_ascii_uppercase();
                        let rest = parts.next().unwrap_or("").to_string();
                        st.lock().unwrap().commands.push(text.clone());
                        let resp: String = match cmd.as_str() {
                            "CAPABILITY" => format!(
                                "* CAPABILITY IMAP4rev1 MOVE UIDPLUS IDLE\r\n{tag} OK CAPABILITY completed\r\n"
                            ),
                            "LOGIN" | "NOOP" | "EXPUNGE" => {
                                format!("{tag} OK {cmd} completed\r\n")
                            }
                            "LIST" => format!(
                                "* LIST (\\HasNoChildren \\Archive) \"/\" \"Archive\"\r\n* LIST (\\HasNoChildren \\Trash) \"/\" \"Trash\"\r\n{tag} OK LIST completed\r\n"
                            ),
                            "SELECT" | "EXAMINE" => format!(
                                "* 1 EXISTS\r\n* 0 RECENT\r\n* OK [UIDVALIDITY 1] ok\r\n* OK [UIDNEXT 2] ok\r\n{tag} OK [READ-WRITE] SELECT completed\r\n"
                            ),
                            "UID" => {
                                let (sub, args) = rest.split_once(' ').unwrap_or((rest.as_str(), ""));
                                match sub.to_ascii_uppercase().as_str() {
                                    "STORE" => {
                                        let mut g = st.lock().unwrap();
                                        let query = args.split_once(' ').map(|x| x.1).unwrap_or("");
                                        let add = query.starts_with('+');
                                        if query.contains("\\Seen") {
                                            g.seen = add;
                                        }
                                        if query.contains("\\Flagged") {
                                            g.flagged = add;
                                        }
                                        format!("{tag} OK STORE completed\r\n")
                                    }
                                    "MOVE" => {
                                        let target = args.split_once(' ').map(|x| x.1).unwrap_or("").to_string();
                                        st.lock().unwrap().moved.push(target);
                                        format!("{tag} OK MOVE completed\r\n")
                                    }
                                    "EXPUNGE" => format!("{tag} OK EXPUNGE completed\r\n"),
                                    _ => format!("{tag} OK completed\r\n"),
                                }
                            }
                            _ => format!("{tag} OK completed\r\n"),
                        };
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                        if cmd == "LOGOUT" {
                            return;
                        }
                    }
                });
            }
        });
        (port, state)
    }

    #[test]
    fn outbox_flush_applies_flags_and_moves_on_server() {
        let (port, state) = spawn_outbox_mock();
        let cred = ImapCred::Password {
            user: "alice@example.com".into(),
            pass: "pw".into(),
        };
        let ops = vec![
            storage::OutboxItem {
                id: 1,
                account_id: 1,
                message_id: 11,
                op: "seen".into(),
                value: "1".into(),
                uid: Some(7),
                folder: FOLDER_INBOX.into(),
                message_id_header: None,
                attempts: 0,
                last_error: None,
            },
            storage::OutboxItem {
                id: 2,
                account_id: 1,
                message_id: 12,
                op: "starred".into(),
                value: "1".into(),
                uid: Some(8),
                folder: FOLDER_INBOX.into(),
                message_id_header: None,
                attempts: 0,
                last_error: None,
            },
            storage::OutboxItem {
                id: 3,
                account_id: 1,
                message_id: 13,
                op: "archive".into(),
                value: String::new(),
                uid: Some(9),
                folder: FOLDER_INBOX.into(),
                message_id_header: None,
                attempts: 0,
                last_error: None,
            },
            storage::OutboxItem {
                id: 4,
                account_id: 1,
                message_id: 14,
                op: "trash".into(),
                value: String::new(),
                uid: Some(10),
                folder: FOLDER_INBOX.into(),
                message_id_header: None,
                attempts: 0,
                last_error: None,
            },
            // 已移出收件箱的过时操作：直接视为成功（无需回写）
            storage::OutboxItem {
                id: 5,
                account_id: 1,
                message_id: 15,
                op: "seen".into(),
                value: "1".into(),
                uid: Some(11),
                folder: FOLDER_ARCHIVE.into(),
                message_id_header: None,
                attempts: 0,
                last_error: None,
            },
        ];
        let results = flush_outbox_imap("127.0.0.1", port, false, &cred, &ops).unwrap();
        assert_eq!(results.len(), 5);
        assert!(results.iter().all(|(_, r)| r.is_ok()), "{results:?}");
        let g = state.lock().unwrap();
        assert!(g.seen, "UID STORE +FLAGS \\Seen 应执行");
        assert!(g.flagged, "UID STORE +FLAGS \\Flagged 应执行");
        assert_eq!(g.moved, vec!["\"Archive\"".to_string(), "\"Trash\"".to_string()]);
        assert!(g.commands.iter().any(|c| c.contains("UID STORE 7 +FLAGS.SILENT (\\Seen)")));
        assert!(g.commands.iter().any(|c| c.contains("UID MOVE 9 \"Archive\"")));
        assert!(g.commands.iter().any(|c| c.contains("UID MOVE 10 \"Trash\"")));
        assert!(!g.commands.iter().any(|c| c.contains("UID MOVE 11")), "过时操作不应触网");
    }

    #[test]
    fn server_flags_backfill_respects_pending_outbox() {
        let store = Store::open_in_memory().unwrap();
        let acc = store
            .insert_account(&storage::AccountRow {
                email: "alice@example.com".into(),
                ..Default::default()
            })
            .unwrap();
        let mk = |mid: &str, subject: &str, uid: u32, seen: bool| storage::FetchedMessage {
            msg: mime::Message {
                message_id: Some(mid.into()),
                subject: Some(subject.into()),
                from: vec![mime::EmailAddress { name: None, address: "bob@example.com".into() }],
                date_timestamp: Some(1_700_000_000 + uid as i64),
                body_text: Some("hi".into()),
                ..Default::default()
            },
            uid: Some(uid),
            seen: Some(seen),
        };
        let rep = store
            .upsert_fetched(acc, FOLDER_INBOX, &[mk("sf-1@x", "A", 10, false), mk("sf-2@x", "B", 11, false)])
            .unwrap();
        assert_eq!(rep.inserted, 2);
        let uids = store.folder_message_uids(acc, FOLDER_INBOX).unwrap();
        let id_of = |want: u32| uids.iter().find(|(_, u)| *u == want).unwrap().0;
        let (id10, id11) = (id_of(10), id_of(11));
        // 本地对 UID 11 有尚未回写的「未读→已读」修改；服务器此时仍为未读
        store.enqueue_outbox(acc, id11, "seen", "1").unwrap();
        let outcome = InboxSyncOutcome {
            uid_validity: Some(1),
            last_uid: 12,
            uid_next: Some(13),
            baseline: false,
            reset: false,
            mails: Vec::new(),
            removed_ids: Vec::new(),
            failed: 0,
            server_flags: [
                (10u32, (true, true)),
                (11u32, (false, true)),
            ]
            .into_iter()
            .collect(),
        };
        apply_folder_sync(&store, acc, FOLDER_INBOX, outcome).unwrap();
        let m10 = store.message(id10).unwrap().unwrap();
        assert!(m10.is_read && m10.is_starred, "无本地待回写时应套用服务器 \\Seen/\\Flagged");
        let m11 = store.message(id11).unwrap().unwrap();
        assert!(!m11.is_read, "有 pending seen 操作时不被服务器旧值覆盖");
        assert!(m11.is_starred, "starred 无 pending 时仍可回填服务器值");
    }
}

